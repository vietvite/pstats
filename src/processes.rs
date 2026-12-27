//! The apps that use the most of each stat, and their processes. Read only while a detail view is open.
use std::collections::HashMap;
use std::process::{Command, Stdio};
use std::time::Instant;

use crate::format::{memory, rate};
use crate::owner::{self, Kind, Owner};
use crate::sys;

pub const TOP: usize = 10;

/// How to rank processes for one kind of use. Adding a kind takes one of these.
pub struct ProcessList {
    pub title: &'static str,
    /// One or two columns of numbers.
    pub columns: &'static [&'static str],
    /// Reads every process, by process id or by connection for the GPU.
    read: fn() -> Counts,
    /// The numbers are totals since each process started, so two readings give the rate.
    grows: bool,
    /// Turns a number, per second if it `grows`, into text.
    show: fn(f64) -> String,
}

pub static CPU: ProcessList = ProcessList {
    title: "Top 10 apps by CPU",
    columns: &["CPU"],
    read: || ps(|_, _, cpu| Some([cpu, 0])),
    grows: true,
    show: |ns| format!("{:.1}%", ns / 1e7 / std::thread::available_parallelism().map_or(1, |n| n.get()) as f64),
};

pub static MEMORY: ProcessList = ProcessList {
    title: "Top 10 apps by memory",
    columns: &["Memory"],
    read: || ps(|pid, resident, _| Some([sys::usage(pid).map_or(resident, |u| u.memory), 0])),
    grows: false,
    show: memory,
};

pub static DISK: ProcessList = ProcessList {
    title: "Top 10 apps by disk use",
    columns: &["Read", "Write"],
    read: || ps(|pid, _, _| sys::usage(pid).map(|u| [u.disk_read, u.disk_write])),
    grows: true,
    show: |bytes| rate(Some(bytes as u64)),
};

pub static NETWORK: ProcessList = ProcessList {
    title: "Top 10 apps by network",
    columns: &["↑ Up", "↓ Down"],
    read: || nettop(&run("/usr/bin/nettop", &["-P", "-L", "1", "-n", "-x", "-t", "external", "-J", "bytes_in,bytes_out"])),
    grows: true,
    show: |bytes| rate(Some(bytes as u64)),
};

pub static GPU: ProcessList = ProcessList {
    title: "Top 10 apps by GPU",
    columns: &["GPU"],
    read: || sys::gpu_times().into_iter().filter_map(|(id, owner, ns)| {
        let (pid, name) = owner.strip_prefix("pid ")?.split_once(", ")?;
        Some((id, Count { pid: pid.parse().ok()?, name: name.into(), used: [ns, 0] }))
    }).collect(),
    grows: true,
    show: |ns| format!("{:.1}%", (ns / 1e7).min(100.0)),
};

pub static POWER: ProcessList = ProcessList {
    title: "Top 10 apps by CPU power",
    columns: &["Power"],
    read: || ps(|pid, _, _| sys::usage(pid).map(|u| [u.energy_nj, 0])),
    grows: true,
    show: |nj| format!("{:.2} W", nj / 1e9),
};

/// An app, or a part of macOS, with everything it runs.
#[derive(Clone, Debug, PartialEq)]
pub struct App {
    pub owner: Owner,
    pub usage: Usage,
    /// The busiest first.
    pub processes: Vec<Process>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Process {
    pub pid: i32,
    pub name: String,
    pub usage: Usage,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Usage {
    /// Compared with the first in the same list, from 0 to 1.
    pub share: f64,
    /// One for each column.
    pub values: Vec<String>,
}

impl App {
    /// A few words after the name.
    pub fn about(&self) -> String {
        match (&self.processes[..], &self.owner.kind) {
            ([one], Kind::MacOs) if one.name != self.owner.name => one.name.clone(),
            ([_], Kind::MacOs) => "macOS".into(),
            ([_], _) => String::new(),
            _ => self.count(),
        }
    }

    pub fn count(&self) -> String {
        match self.processes.len() { 1 => "1 process".into(), n => format!("{n} processes") }
    }
}

/// The rows of a top 10 list.
pub fn busiest(apps: &[App]) -> impl Iterator<Item = &App> {
    apps.iter().filter(|a| a.usage.share > 0.0).take(TOP)
}

struct Count {
    pid: i32,
    name: String,
    /// One number for each column.
    used: [u64; 2],
}

type Counts = HashMap<u64, Count>;

/// Every process at one moment.
pub struct Snapshot {
    list: &'static ProcessList,
    at: Instant,
    counts: Counts,
}

impl Snapshot {
    pub fn take(list: &'static ProcessList) -> Self {
        let counts = (list.read)();
        Self { list, at: Instant::now(), counts }
    }

    /// Every app, the busiest first, or None when it takes an earlier snapshot to tell.
    pub fn apps(&self, before: Option<&Self>) -> Option<Vec<App>> {
        Some(self.group(self.used(before)?, owner::find))
    }

    /// What each process used, per second if the numbers grow.
    fn used(&self, before: Option<&Self>) -> Option<HashMap<i32, (&str, [f64; 2])>> {
        let secs = match before {
            _ if !self.list.grows => 1.0,
            Some(b) => self.at.saturating_duration_since(b.at).as_secs_f64().max(0.001),
            None => return None,
        };
        let mut used: HashMap<i32, (&str, [f64; 2])> = HashMap::new();
        for (id, c) in &self.counts {
            let start = if self.list.grows {
                // A process that just started has no rate yet, nor has a new one with an old id.
                let old = before.and_then(|b| b.counts.get(id)).filter(|o| o.pid == c.pid && o.name == c.name);
                old.map_or(c.used, |o| o.used)
            } else {
                [0, 0]
            };
            let sum = &mut used.entry(c.pid).or_insert((&c.name, [0.0; 2])).1;
            for i in 0..2 {
                sum[i] += c.used[i].saturating_sub(start[i]) as f64 / secs;
            }
        }
        Some(used)
    }

    fn group(&self, used: HashMap<i32, (&str, [f64; 2])>, find: impl Fn(i32, &str) -> (Owner, String)) -> Vec<App> {
        type Row = (i32, String, [f64; 2]);
        let mut owners: HashMap<String, (Owner, [f64; 2], Vec<Row>)> = HashMap::new();
        for (pid, (name, v)) in used {
            let (owner, program) = find(pid, name);
            let (_, sum, rows) = owners.entry(owner.name.clone()).or_insert((owner, [0.0; 2], vec![]));
            *sum = [sum[0] + v[0], sum[1] + v[1]];
            rows.push((pid, program, v));
        }
        let total = |v: &[f64; 2]| v[0] + v[1];
        let mut owners: Vec<_> = owners.into_values().collect();
        owners.sort_by(|(a, x, _), (b, y, _)| total(y).total_cmp(&total(x)).then_with(|| a.name.cmp(&b.name)));
        let most = owners.first().map_or(0.0, |(_, v, _)| total(v));
        owners.into_iter().map(|(owner, sum, mut rows)| {
            rows.sort_by(|(p, _, x), (q, _, y)| total(y).total_cmp(&total(x)).then(p.cmp(q)));
            let top = rows.first().map_or(0.0, |(_, _, v)| total(v));
            let processes = rows.into_iter().map(|(pid, name, v)| Process { pid, name, usage: self.usage(v, top) }).collect();
            App { owner, usage: self.usage(sum, most), processes }
        }).collect()
    }

    fn usage(&self, v: [f64; 2], most: f64) -> Usage {
        Usage {
            share: if most > 0.0 { (v[0] + v[1]) / most } else { 0.0 },
            values: v[..self.list.columns.len()].iter().map(|&n| (self.list.show)(n)).collect(),
        }
    }
}

/// Every process from `ps`, which also sees other users' processes. `used` picks the numbers from
/// the id, the memory in bytes and the CPU time in nanoseconds, or skips the process.
fn ps(used: impl Fn(i32, u64, u64) -> Option<[u64; 2]>) -> Counts {
    let out = run("/bin/ps", &["-Axo", "pid=,rss=,time=,ucomm="]);
    out.lines().filter_map(ps_line).filter_map(|(pid, memory, cpu, name)| {
        Some((pid as u64, Count { pid, name, used: used(pid, memory, cpu)? }))
    }).collect()
}

fn run(program: &str, args: &[&str]) -> String {
    // Some languages write decimals with a comma, so ask for plain output.
    let out = Command::new(program).args(args).env("LC_ALL", "C").stdin(Stdio::null()).stderr(Stdio::null()).output();
    out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default()
}

/// Id, memory in bytes, CPU time in nanoseconds and name, from "  631 81234  12:34.56 WindowServer".
fn ps_line(line: &str) -> Option<(i32, u64, u64, String)> {
    let mut rest = line.trim();
    let mut field = || {
        let (f, tail) = rest.split_once(char::is_whitespace)?;
        rest = tail.trim_start();
        Some(f)
    };
    let (pid, rss, time) = (field()?.parse().ok()?, field()?.parse::<u64>().ok()?, field()?);
    let secs = time.split(':').try_fold(0.0, |sum, part| Some(sum * 60.0 + part.parse::<f64>().ok()?))?;
    Some((pid, rss * 1024, (secs * 1e9) as u64, rest.into()))
}

/// Lines such as "Safari.812,5120,204,": bytes in and out since each process started. Kept as up
/// and down.
fn nettop(out: &str) -> Counts {
    out.lines().filter_map(|line| {
        let mut fields = line.trim().trim_end_matches(',').rsplitn(3, ',');
        let (up, down) = (fields.next()?.parse().ok()?, fields.next()?.parse().ok()?);
        let (name, pid) = fields.next()?.rsplit_once('.')?;
        let pid: i32 = pid.parse().ok()?;
        Some((pid as u64, Count { pid, name: name.into(), used: [up, down] }))
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn shot(list: &'static ProcessList, at: Instant, rows: &[(u64, i32, &str, [u64; 2])]) -> Snapshot {
        let counts = rows.iter().map(|&(id, pid, name, used)| (id, Count { pid, name: name.into(), used })).collect();
        Snapshot { list, at, counts }
    }

    /// Stands in for asking macOS.
    fn alone(_: i32, name: &str) -> (Owner, String) {
        (Owner { name: name.into(), kind: Kind::Other }, name.into())
    }

    #[test]
    fn reads_ps() {
        assert_eq!(ps_line("  631  2048  12:34.56 Window Server"), Some((631, 2_097_152, 754_560_000_000, "Window Server".into())));
        assert_eq!(ps_line("1 8 1:00:00.00 x").unwrap().2, 3_600_000_000_000);
        assert_eq!(ps_line("not a process"), None);
    }

    #[test]
    fn reads_nettop() {
        let all = nettop(",bytes_in,bytes_out,\r\nmy.app, two.812,5120,204,\r\n");
        assert_eq!(all.len(), 1, "the heading is not a process");
        assert_eq!((all[&812].name.as_str(), all[&812].used), ("my.app, two", [204, 5120]));
    }

    #[test]
    fn ranks_by_what_was_used_in_between() {
        let start = Instant::now();
        let before = shot(&DISK, start, &[(1, -1, "old", [9_000_000, 0]), (2, -2, "busy", [0, 0]), (3, -3, "gone", [5, 5]), (5, -5, "reused", [0, 0])]);
        let after = shot(&DISK, start + Duration::from_secs(2), &[
            (1, -1, "old", [11_000_000, 0]), (2, -2, "busy", [2_000_000, 6_000_000]), (4, -4, "new", [99_000_000, 0]), (5, -5, "other", [99_000_000, 0])]);
        assert_eq!(after.apps(None), None);
        let all = after.group(after.used(Some(&before)).unwrap(), alone);
        let rows: Vec<_> = busiest(&all).map(|a| (a.owner.name.as_str(), a.usage.share, a.usage.values.join(" "))).collect();
        assert_eq!(rows, [("busy", 1.0, "1.0 MB/s 3.0 MB/s".into()), ("old", 0.25, "1.0 MB/s 0 KB/s".into())]);
        assert_eq!(all.len(), 4, "idle apps stay, for the one that is open");
    }

    #[test]
    fn adds_up_connections_and_processes() {
        let start = Instant::now();
        let before = shot(&GPU, start, &[(1, -7, "a", [0, 0]), (2, -7, "a", [0, 0]), (3, -8, "b", [0, 0])]);
        let after = shot(&GPU, start + Duration::from_secs(1),
            &[(1, -7, "a", [100_000_000, 0]), (2, -7, "a", [150_000_000, 0]), (3, -8, "b", [50_000_000, 0])]);
        let safari = |_: i32, name: &str| (Owner { name: "Safari".into(), kind: Kind::App("/Safari.app".into()) }, name.to_string());
        let all = after.group(after.used(Some(&before)).unwrap(), safari);
        assert_eq!((all.len(), all[0].usage.values[0].as_str(), all[0].about()), (1, "30.0%", "2 processes".into()));
        let own: Vec<_> = all[0].processes.iter().map(|p| (p.pid, p.usage.share, p.usage.values[0].as_str())).collect();
        assert_eq!(own, [(-7, 1.0, "25.0%"), (-8, 0.2, "5.0%")]);
    }

    #[test]
    fn lists_ten() {
        let names: Vec<_> = (1..30).map(|i| format!("m{i}")).collect();
        let many: Vec<_> = (1..30).map(|i| (i, -(i as i32), names[i as usize - 1].as_str(), [i << 20, 0])).collect();
        let shot = shot(&MEMORY, Instant::now(), &many);
        let all = shot.group(shot.used(None).unwrap(), alone);
        assert_eq!((busiest(&all).count(), all[0].usage.values[0].as_str()), (TOP, "29 MB"));
    }
}
