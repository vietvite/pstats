//! The apps that use the most of each stat, and their processes.
mod store;

use std::collections::HashMap;
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::mpsc::channel;
use std::time::Duration;

use crate::format::{memory, rate};
use crate::owner::{Kind, Owner};
use crate::sys;

pub use store::Store;

pub const TOP: usize = 10;

/// Where numbers come from. One reading serves every list of its source.
#[derive(Clone, Copy, PartialEq)]
enum Source {
    /// Used: CPU time in nanoseconds, bytes read, bytes written, energy in nanojoules.
    Processes,
    /// Used: bytes up, bytes down.
    Network,
    /// Used: GPU time in nanoseconds.
    Gpu,
}

/// The most numbers a source has.
const SLOTS: usize = 4;

impl Source {
    const ALL: [Self; 3] = [Self::Processes, Self::Network, Self::Gpu];

    /// None when the reading failed.
    fn read(self) -> Option<Counts> {
        let patience = Duration::from_secs(5);
        Some(match self {
            Self::Processes => run("/bin/ps", &["-Axo", "pid=,rss=,time=,ucomm="], patience)?.lines().filter_map(ps_line).map(|(pid, resident, cpu, name)| {
                // macOS tells only the memory and CPU time of other users' processes.
                let own = sys::usage(pid);
                let used = own.as_ref().map_or([cpu, 0, 0, 0], |u| [cpu, u.disk_read, u.disk_write, u.energy_nj]);
                (pid as u64, Count { pid, name, used, memory: own.map_or(resident, |u| u.memory) })
            }).collect(),
            Self::Network => nettop(&run("/usr/bin/nettop", &["-P", "-L", "1", "-n", "-x", "-t", "external", "-J", "bytes_in,bytes_out"], patience)?),
            Self::Gpu => sys::gpu_times().into_iter().filter_map(|(id, owner, ns)| {
                let (pid, name) = owner.strip_prefix("pid ")?.split_once(", ")?;
                Some((id, Count { pid: pid.parse().ok()?, name: name.into(), used: [ns, 0, 0, 0], memory: 0 }))
            }).collect(),
        })
    }
}

struct Count {
    pid: i32,
    name: String,
    /// Totals since the process started, as the source describes.
    used: [u64; SLOTS],
    memory: u64,
}

/// By process id, or by connection for the GPU.
type Counts = HashMap<u64, Count>;

/// How to rank processes for one kind of use. Adding a kind takes one of these.
pub struct ProcessList {
    pub title: &'static str,
    /// One or two columns of numbers.
    pub columns: &'static [&'static str],
    source: Source,
    /// Which of the source's numbers go in the columns.
    slots: &'static [usize],
    /// Shows a rate from the totals in `slots`, or else the memory in use right now.
    pub grows: bool,
    /// Turns a number, per second if it `grows`, into text.
    show: fn(f64) -> String,
}

pub static CPU: ProcessList = ProcessList {
    title: "Top 10 apps",
    columns: &["Now"],
    source: Source::Processes,
    slots: &[0],
    grows: true,
    show: |ns| format!("{:.1}%", ns / 1e7 / std::thread::available_parallelism().map_or(1, |n| n.get()) as f64),
};

pub static MEMORY: ProcessList = ProcessList {
    title: "Top 10 apps",
    columns: &["Memory"],
    source: Source::Processes,
    slots: &[],
    grows: false,
    show: memory,
};

pub static DISK: ProcessList = ProcessList {
    title: "Top 10 apps",
    columns: &["Read", "Write"],
    source: Source::Processes,
    slots: &[1, 2],
    grows: true,
    show: |bytes| rate(Some(bytes as u64)),
};

pub static NETWORK: ProcessList = ProcessList {
    title: "Top 10 apps",
    columns: &["↑ Up", "↓ Down"],
    source: Source::Network,
    slots: &[0, 1],
    grows: true,
    show: |bytes| rate(Some(bytes as u64)),
};

pub static GPU: ProcessList = ProcessList {
    title: "Top 10 apps",
    columns: &["Now"],
    source: Source::Gpu,
    slots: &[0],
    grows: true,
    show: |ns| format!("{:.1}%", (ns / 1e7).min(100.0)),
};

pub static POWER: ProcessList = ProcessList {
    title: "Top 10 apps by CPU power",
    columns: &["Now"],
    source: Source::Processes,
    slots: &[3],
    grows: true,
    show: |nj| format!("{:.2} W", nj / 1e9),
};

/// An app, or a part of macOS, with everything it runs.
#[derive(Clone, Debug, PartialEq)]
pub struct App {
    pub owner: Owner,
    pub usage: Usage,
    /// It used something since Pstats started, so it stays listed while it runs.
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

/// What a program prints, or None when it fails or takes longer than `patience`, so that one stuck
/// program can't stop the rest.
fn run(program: &str, args: &[&str], patience: Duration) -> Option<String> {
    // Some languages write decimals with a comma, so ask for plain output.
    let mut child = Command::new(program).args(args).env("LC_ALL", "C").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let mut out = child.stdout.take()?;
    let (done, text) = channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        done.send(out.read_to_end(&mut bytes).map(|_| bytes)).ok();
    });
    let bytes = text.recv_timeout(patience);
    // It has ended by itself, unless it is stuck.
    if bytes.is_err() {
        child.kill().ok();
    }
    child.wait().ok();
    let bytes = bytes.ok()?.ok().filter(|b| !b.is_empty())?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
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
        Some((pid as u64, Count { pid, name: name.into(), used: [up, down, 0, 0], memory: 0 }))
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_ps() {
        assert_eq!(ps_line("  631  2048  12:34.56 Window Server"), Some((631, 2_097_152, 754_560_000_000, "Window Server".into())));
        assert_eq!(ps_line("1 8 1:00:00.00 x").unwrap().2, 3_600_000_000_000);
        assert_eq!(ps_line("not a process"), None);
    }

    #[test]
    fn gives_up_on_a_stuck_program() {
        let run = |program, arg, ms| run(program, &[arg], Duration::from_millis(ms));
        assert_eq!(run("/bin/echo", "hi", 5000).as_deref(), Some("hi\n"));
        assert_eq!(run("/bin/sleep", "30", 50), None);
        assert_eq!(run("/no/such/program", "", 50), None);
    }

    #[test]
    fn reads_nettop() {
        let all = nettop(",bytes_in,bytes_out,\r\nmy.app, two.812,5120,204,\r\n");
        assert_eq!(all.len(), 1, "the heading is not a process");
        assert_eq!((all[&812].name.as_str(), all[&812].used), ("my.app, two", [204, 5120, 0, 0]));
    }
}
