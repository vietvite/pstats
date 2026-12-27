//! The apps that use the most of each stat, and their processes. Read only while a detail view is open.
use std::collections::{HashMap, HashSet, VecDeque};
use std::process::{Command, Stdio};
use std::time::Instant;

use crate::format::{memory, rate};
use crate::history::WINDOW;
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
    pub grows: bool,
    /// Turns a number, per second if it `grows`, into text.
    show: fn(f64) -> String,
}

pub static CPU: ProcessList = ProcessList {
    title: "Top 10 apps",
    columns: &["Now"],
    read: || ps(|_, _, cpu| Some([cpu, 0])),
    grows: true,
    show: |ns| format!("{:.1}%", ns / 1e7 / std::thread::available_parallelism().map_or(1, |n| n.get()) as f64),
};

pub static MEMORY: ProcessList = ProcessList {
    title: "Top 10 apps",
    columns: &["Memory"],
    read: || ps(|pid, resident, _| Some([sys::usage(pid).map_or(resident, |u| u.memory), 0])),
    grows: false,
    show: memory,
};

pub static DISK: ProcessList = ProcessList {
    title: "Top 10 apps",
    columns: &["Read", "Write"],
    read: || ps(|pid, _, _| sys::usage(pid).map(|u| [u.disk_read, u.disk_write])),
    grows: true,
    show: |bytes| rate(Some(bytes as u64)),
};

pub static NETWORK: ProcessList = ProcessList {
    title: "Top 10 apps",
    columns: &["↑ Up", "↓ Down"],
    read: || nettop(&run("/usr/bin/nettop", &["-P", "-L", "1", "-n", "-x", "-t", "external", "-J", "bytes_in,bytes_out"])),
    grows: true,
    show: |bytes| rate(Some(bytes as u64)),
};

pub static GPU: ProcessList = ProcessList {
    title: "Top 10 apps",
    columns: &["Now"],
    read: || sys::gpu_times().into_iter().filter_map(|(id, owner, ns)| {
        let (pid, name) = owner.strip_prefix("pid ")?.split_once(", ")?;
        Some((id, Count { pid: pid.parse().ok()?, name: name.into(), used: [ns, 0] }))
    }).collect(),
    grows: true,
    show: |ns| format!("{:.1}%", (ns / 1e7).min(100.0)),
};

pub static POWER: ProcessList = ProcessList {
    title: "Top 10 apps by CPU power",
    columns: &["Now"],
    read: || ps(|pid, _, _| sys::usage(pid).map(|u| [u.energy_nj, 0])),
    grows: true,
    show: |nj| format!("{:.2} W", nj / 1e9),
};

/// An app, or a part of macOS, with everything it runs.
#[derive(Clone, Debug, PartialEq)]
pub struct App {
    pub owner: Owner,
    pub usage: Usage,
    /// It used something since the view opened, so it stays listed while it runs.
    pub listed: bool,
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
    /// Over the last minute, compared with the first in the same list, from 0 to 1.
    pub share: f64,
    /// Right now, one for each column, or None when idle.
    pub now: Option<Vec<String>>,
    /// The average over the last minute, for numbers that jump around.
    pub minute: Option<String>,
}

impl Usage {
    /// Everything it says, for VoiceOver and the terminal.
    pub fn spoken(&self) -> String {
        let now = self.now.as_ref().map_or("Idle".into(), |v| v.join("  "));
        self.minute.as_ref().map_or(now.clone(), |m| format!("{now}  1 min {m}"))
    }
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
    apps.iter().filter(|a| a.listed).take(TOP)
}

/// Puts what `shown` lists first and in the same order, so that nothing moves under the pointer.
pub fn hold_order(apps: &mut [App], shown: &[App]) {
    let places: HashMap<_, _> = busiest(shown).enumerate().map(|(i, a)| (&a.owner.name, (i, a))).collect();
    apps.sort_by_key(|a| places.get(&a.owner.name).map_or(usize::MAX, |p| p.0));
    for a in apps {
        if let Some((_, old)) = places.get(&a.owner.name) {
            let places: HashMap<_, _> = old.processes.iter().enumerate().map(|(i, p)| (p.pid, i)).collect();
            a.processes.sort_by_key(|p| places.get(&p.pid).copied().unwrap_or(usize::MAX));
        }
    }
}

#[derive(Clone)]
struct Count {
    pid: i32,
    name: String,
    /// One number for each column.
    used: [u64; 2],
}

type Counts = HashMap<u64, Count>;

/// Every process at one moment.
struct Snapshot {
    at: Instant,
    counts: Counts,
}

/// What was used between two snapshots. Leaves out whatever used nothing.
struct Interval {
    end: Instant,
    secs: f64,
    /// By app, so that what a process used still counts after it ends.
    owners: HashMap<String, f64>,
    processes: HashMap<i32, f64>,
}

/// Follows every app from the moment its list opens.
pub struct Tracker {
    list: &'static ProcessList,
    last: Option<Snapshot>,
    /// The last minute.
    intervals: VecDeque<Interval>,
    /// When each app last used something.
    active: HashMap<String, Instant>,
}

/// The network and GPU lists leave out apps with nothing open, though they still run.
fn keep_running(counts: &mut Counts, last: &Counts, running: impl Fn(i32) -> bool) {
    for (id, c) in last {
        if !counts.contains_key(id) && running(c.pid) {
            counts.insert(*id, c.clone());
        }
    }
}

fn total(v: &[f64; 2]) -> f64 {
    v[0] + v[1]
}

impl Tracker {
    pub fn new(list: &'static ProcessList) -> Self {
        Self { list, last: None, intervals: VecDeque::new(), active: HashMap::new() }
    }

    /// Reads every process again and returns every running app, the busiest over the last minute
    /// first, or None when it takes one more reading to tell.
    pub fn update(&mut self) -> Option<Vec<App>> {
        let mut counts = (self.list.read)();
        if let Some(last) = &self.last {
            keep_running(&mut counts, &last.counts, |pid| sys::program(pid).is_some());
        }
        self.add(Snapshot { at: Instant::now(), counts }, owner::find)
    }

    fn add(&mut self, now: Snapshot, find: impl Fn(i32, &str) -> (Owner, String)) -> Option<Vec<App>> {
        type Row = (i32, String, [f64; 2]);
        let before = self.last.take();
        let secs = match &before {
            _ if !self.list.grows => 1.0,
            Some(b) => now.at.saturating_duration_since(b.at).as_secs_f64().max(0.001),
            None => {
                self.last = Some(now);
                return None;
            }
        };
        let mut used: HashMap<i32, (&str, [f64; 2])> = HashMap::new();
        for (id, c) in &now.counts {
            let start = if self.list.grows {
                // A process that just started has no rate yet, nor has a new one with an old id.
                let old = before.as_ref().and_then(|b| b.counts.get(id)).filter(|o| o.pid == c.pid && o.name == c.name);
                old.map_or(c.used, |o| o.used)
            } else {
                [0, 0]
            };
            let sum = &mut used.entry(c.pid).or_insert((&c.name, [0.0; 2])).1;
            for i in 0..2 {
                sum[i] += c.used[i].saturating_sub(start[i]) as f64;
            }
        }

        let mut owners: HashMap<String, (Owner, [f64; 2], Vec<Row>)> = HashMap::new();
        for (pid, (name, v)) in used {
            let (owner, program) = find(pid, name);
            let (_, sum, rows) = owners.entry(owner.name.clone()).or_insert((owner, [0.0; 2], vec![]));
            *sum = [sum[0] + v[0], sum[1] + v[1]];
            rows.push((pid, program, v));
        }
        self.remember(now.at, secs, &owners);

        let mut apps: Vec<_> = owners.into_values().map(|(owner, sum, rows)| {
            let lately = self.average(|i| i.owners.get(&owner.name));
            let mut rows: Vec<_> = rows.into_iter().map(|(pid, name, v)| {
                (pid, name, v, self.average(|i| i.processes.get(&pid)))
            }).collect();
            rows.sort_by(|a, b| b.3.total_cmp(&a.3).then(a.0.cmp(&b.0)));
            (owner, sum, lately, rows)
        }).collect();
        // Apps that were idle all minute follow in the order they stopped.
        apps.sort_by(|(a, _, x, _), (b, _, y, _)| {
            y.total_cmp(x).then_with(|| self.active.get(&b.name).cmp(&self.active.get(&a.name))).then_with(|| a.name.cmp(&b.name))
        });
        let most = apps.first().map_or(0.0, |a| a.2);
        let apps = apps.into_iter().map(|(owner, sum, lately, rows)| {
            let top = rows.first().map_or(0.0, |r| r.3);
            App {
                listed: self.active.contains_key(&owner.name),
                usage: self.usage(sum, secs, lately, most),
                processes: rows.into_iter().map(|(pid, name, v, lately)| Process { pid, name, usage: self.usage(v, secs, lately, top) }).collect(),
                owner,
            }
        }).collect();
        self.last = Some(now);
        Some(apps)
    }

    fn remember<T>(&mut self, end: Instant, secs: f64, owners: &HashMap<String, (Owner, [f64; 2], Vec<(i32, T, [f64; 2])>)>) {
        if !self.list.grows {
            self.intervals.clear();
        }
        let active = |v: &[f64; 2]| Some(total(v)).filter(|&t| t > 0.0);
        let interval = Interval {
            end,
            secs,
            owners: owners.iter().filter_map(|(name, (_, v, _))| Some((name.clone(), active(v)?))).collect(),
            processes: owners.values().flat_map(|o| &o.2).filter_map(|(pid, _, v)| Some((*pid, active(v)?))).collect(),
        };
        self.active.retain(|name, _| owners.contains_key(name));
        self.active.extend(interval.owners.keys().map(|name| (name.clone(), end)));
        // An id can come back for another process.
        let running: HashSet<i32> = owners.values().flat_map(|o| &o.2).map(|r| r.0).collect();
        self.intervals.iter_mut().for_each(|i| i.processes.retain(|pid, _| running.contains(pid)));
        self.intervals.push_back(interval);
        self.intervals.retain(|i| end.saturating_duration_since(i.end) < WINDOW);
    }

    /// Per second, over the last minute.
    fn average<'a>(&'a self, used: impl Fn(&'a Interval) -> Option<&'a f64>) -> f64 {
        let (used, secs) = self.intervals.iter().fold((0.0, 0.0), |(u, s), i| (u + used(i).unwrap_or(&0.0), s + i.secs));
        used / secs
    }

    fn usage(&self, v: [f64; 2], secs: f64, lately: f64, most: f64) -> Usage {
        let columns = &v[..self.list.columns.len()];
        Usage {
            share: if most > 0.0 { lately / most } else { 0.0 },
            now: (total(&v) > 0.0).then(|| columns.iter().map(|n| (self.list.show)(n / secs)).collect()),
            minute: self.list.grows.then(|| (self.list.show)(lately)),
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

    type Rows<'a> = &'a [(u64, i32, &'a str, [u64; 2])];

    fn shot(at: Instant, rows: Rows) -> Snapshot {
        Snapshot { at, counts: rows.iter().map(|&(id, pid, name, used)| (id, Count { pid, name: name.into(), used })).collect() }
    }

    /// Stands in for asking macOS.
    fn alone(_: i32, name: &str) -> (Owner, String) {
        (Owner { name: name.into(), kind: Kind::Other }, name.into())
    }

    fn names(apps: &[App]) -> Vec<&str> {
        busiest(apps).map(|a| a.owner.name.as_str()).collect()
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
        let (start, mut t) = (Instant::now(), Tracker::new(&DISK));
        let first = shot(start, &[(1, -1, "old", [9_000_000, 0]), (2, -2, "busy", [0, 0]), (3, -3, "gone", [5, 5]), (5, -5, "reused", [0, 0])]);
        assert_eq!(t.add(first, alone), None);
        let apps = t.add(shot(start + Duration::from_secs(2), &[
            (1, -1, "old", [11_000_000, 0]), (2, -2, "busy", [2_000_000, 6_000_000]), (4, -4, "new", [99_000_000, 0]), (5, -5, "other", [99_000_000, 0])]), alone).unwrap();
        let rows: Vec<_> = busiest(&apps).map(|a| (a.owner.name.as_str(), a.usage.share, a.usage.spoken())).collect();
        assert_eq!(rows, [("busy", 1.0, "1.0 MB/s  3.0 MB/s  1 min 4.0 MB/s".into()), ("old", 0.25, "1.0 MB/s  0 KB/s  1 min 1.0 MB/s".into())]);
    }

    #[test]
    fn adds_up_connections_and_processes() {
        let (start, mut t) = (Instant::now(), Tracker::new(&GPU));
        let safari = |_: i32, name: &str| (Owner { name: "Safari".into(), kind: Kind::App("/Safari.app".into()) }, name.to_string());
        t.add(shot(start, &[(1, -7, "a", [0, 0]), (2, -7, "a", [0, 0]), (3, -8, "b", [0, 0])]), safari);
        let apps = t.add(shot(start + Duration::from_secs(1),
            &[(1, -7, "a", [100_000_000, 0]), (2, -7, "a", [150_000_000, 0]), (3, -8, "b", [50_000_000, 0])]), safari).unwrap();
        assert_eq!((apps.len(), apps[0].usage.spoken(), apps[0].about()), (1, "30.0%  1 min 30.0%".into(), "2 processes".into()));
        let own: Vec<_> = apps[0].processes.iter().map(|p| (p.pid, p.usage.share, p.usage.spoken())).collect();
        assert_eq!(own, [(-7, 1.0, "25.0%  1 min 25.0%".into()), (-8, 0.2, "5.0%  1 min 5.0%".into())]);
    }

    #[test]
    fn a_running_app_stays_when_it_pauses() {
        let (start, mut t) = (Instant::now(), Tracker::new(&GPU));
        let mut at = |secs: u64, rows: Rows| t.add(shot(start + Duration::from_secs(secs), rows), alone);
        at(0, &[(1, -1, "a", [0, 0]), (2, -2, "b", [0, 0]), (3, -3, "never", [7, 0])]);
        at(2, &[(1, -1, "a", [400_000_000, 0]), (2, -2, "b", [200_000_000, 0]), (3, -3, "never", [7, 0])]);
        let paused = at(4, &[(1, -1, "a", [400_000_000, 0]), (2, -2, "b", [300_000_000, 0]), (3, -3, "never", [7, 0])]).unwrap();
        assert_eq!(names(&paused), ["a", "b"], "one busy moment does not change the order");
        assert_eq!((paused[0].usage.now.clone(), paused[0].usage.spoken()), (None, "Idle  1 min 10.0%".into()));
        let later = at(90, &[(1, -1, "a", [400_000_000, 0]), (2, -2, "b", [300_000_000, 0]), (3, -3, "never", [7, 0])]).unwrap();
        assert_eq!(names(&later), ["b", "a"], "idle for a minute, still running");
        assert_eq!(later[0].usage.minute.as_deref(), Some("0.0%"));
        assert_eq!(names(&at(92, &[(2, -2, "b", [300_000_000, 0])]).unwrap()), ["b"], "and gone once it quits");
    }

    #[test]
    fn keeps_a_running_app_with_nothing_open() {
        let last = shot(Instant::now(), &[(1, -1, "open", [5, 0]), (2, -2, "paused", [6, 0]), (3, -3, "quit", [7, 0])]).counts;
        let mut now = shot(Instant::now(), &[(1, -1, "open", [9, 0])]).counts;
        keep_running(&mut now, &last, |pid| pid != -3);
        assert_eq!((now.len(), now[&1].used, now[&2].used), (2, [9, 0], [6, 0]));
    }

    #[test]
    fn holds_the_order_under_the_pointer() {
        let read = |rows: Rows| Tracker::new(&MEMORY).add(shot(Instant::now(), rows), alone).unwrap();
        let shown = read(&[(1, -1, "a", [30, 0]), (2, -2, "b", [20, 0]), (3, -3, "c", [10, 0])]);
        let mut new = read(&[(1, -1, "a", [5, 0]), (3, -3, "c", [90, 0]), (4, -4, "d", [70, 0])]);
        assert_eq!(names(&new), ["c", "d", "a"]);
        hold_order(&mut new, &shown);
        assert_eq!(names(&new), ["a", "c", "d"]);
    }

    #[test]
    fn lists_ten() {
        let all: Vec<_> = (1..30).map(|i| format!("m{i}")).collect();
        let many: Vec<_> = (1..30).map(|i| (i, -(i as i32), all[i as usize - 1].as_str(), [i << 20, 0])).collect();
        let apps = Tracker::new(&MEMORY).add(shot(Instant::now(), &many), alone).unwrap();
        assert_eq!((busiest(&apps).count(), apps[0].usage.spoken()), (TOP, "29 MB".into()));
    }
}
