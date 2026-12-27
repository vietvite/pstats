//! What every app used in the last minute. It records all the time, so every reading also drops
//! what is over a minute old and what belongs to processes that ended. Nothing goes to disk.
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::time::{Duration, Instant};

use super::{App, Counts, Process, ProcessList, SLOTS, Source, Usage};
use crate::history::WINDOW;
use crate::owner::{self, Program};
use crate::sys;

/// Between readings that nobody is looking at. The counters add up in between, so averages stay
/// right.
const RESTING: Duration = Duration::from_secs(10);

/// One log for each source, so that nothing is read or kept twice.
pub struct Store {
    logs: [Log; Source::ALL.len()],
}

impl Store {
    pub fn new() -> Self {
        Self { logs: Source::ALL.map(Log::new) }
    }

    /// Reads whatever is due, more often for the `open` list, and returns when to come back.
    pub fn update(&mut self, open: Option<&ProcessList>, pace: Duration) -> Instant {
        let next = self.logs.iter_mut().map(|log| {
            let pace = if open.is_some_and(|l| l.source == log.source) { pace } else { RESTING };
            if let Some(at) = log.tried_at.filter(|at| at.elapsed() < pace) {
                return at + pace;
            }
            let counts = log.source.read();
            let at = Instant::now();
            log.tried_at = Some(at);
            // Without a reading, the next one covers the time since the last good one.
            if let Some(counts) = counts {
                log.add(at, counts, owner::find, |pid, p| p.path.is_some() && sys::program(pid) == p.path);
            }
            at + pace
        });
        next.min().unwrap_or_else(|| Instant::now() + RESTING)
    }

    /// Every running app, the busiest over the last minute first, or None when it takes one more
    /// reading to tell.
    pub fn apps(&self, list: &ProcessList) -> Option<Vec<App>> {
        self.logs[list.source as usize].apps(list)
    }
}

type Used = [f64; SLOTS];

/// What was used between two readings. Leaves out whatever used nothing.
struct Interval {
    end: Instant,
    secs: f64,
    /// Kept next to the processes, so that what a process used still counts after it ends.
    apps: HashMap<Rc<str>, Used>,
    processes: HashMap<i32, Used>,
}

struct Running {
    /// The name in the source, which tells when an id came back for another process.
    name: String,
    program: Program,
    app: Rc<str>,
}

struct Log {
    source: Source,
    /// The last try, even if it failed.
    tried_at: Option<Instant>,
    read_at: Option<Instant>,
    /// The latest reading.
    counts: Counts,
    /// Also those that the latest reading left out, as the network and GPU lists do with apps
    /// that have nothing open.
    running: HashMap<i32, Running>,
    /// When each running app last used something.
    active: HashMap<Rc<str>, [Option<Instant>; SLOTS]>,
    /// The last minute.
    intervals: VecDeque<Interval>,
}

impl Log {
    fn new(source: Source) -> Self {
        Self { source, tried_at: None, read_at: None, counts: Counts::new(), running: HashMap::new(), active: HashMap::new(), intervals: VecDeque::new() }
    }

    fn add(&mut self, at: Instant, counts: Counts, find: impl Fn(i32, &str) -> Program, runs: impl Fn(i32, &Program) -> bool) {
        let seen: HashSet<i32> = counts.values().map(|c| c.pid).collect();
        self.running.retain(|pid, r| seen.contains(pid) || runs(*pid, &r.program));
        let mut new = HashSet::new();
        for c in counts.values() {
            if self.running.get(&c.pid).is_none_or(|r| r.name != c.name) {
                let program = find(c.pid, &c.name);
                let app = program.owner.name.as_str().into();
                self.running.insert(c.pid, Running { name: c.name.clone(), program, app });
                new.insert(c.pid);
            }
        }

        if let Some(before) = self.read_at {
            let mut processes: HashMap<i32, Used> = HashMap::new();
            for (id, c) in &counts {
                // A process that just started has no rate yet, nor has a new one with an old id.
                let Some(old) = self.counts.get(id).filter(|o| o.pid == c.pid && o.name == c.name) else { continue };
                let used = std::array::from_fn(|i| c.used[i].saturating_sub(old.used[i]) as f64);
                if used != [0.0; SLOTS] {
                    add(processes.entry(c.pid).or_default(), &used);
                }
            }
            let mut apps: HashMap<Rc<str>, Used> = HashMap::new();
            for (pid, used) in &processes {
                add(apps.entry(self.running[pid].app.clone()).or_default(), used);
            }
            for (app, used) in &apps {
                let active = self.active.entry(app.clone()).or_default();
                for i in (0..SLOTS).filter(|&i| used[i] > 0.0) {
                    active[i] = Some(at);
                }
            }
            let secs = at.saturating_duration_since(before).as_secs_f64().max(0.001);
            self.intervals.push_back(Interval { end: at, secs, apps, processes });
        }
        self.read_at = Some(at);
        self.counts = counts;

        let apps: HashSet<&str> = self.running.values().map(|r| &*r.app).collect();
        self.active.retain(|app, _| apps.contains(&**app));
        self.intervals.retain(|i| at.saturating_duration_since(i.end) < WINDOW);
        for i in &mut self.intervals {
            if i.end < at {
                i.processes.retain(|pid, _| self.running.contains_key(pid) && !new.contains(pid));
            }
        }
    }

    fn apps(&self, list: &ProcessList) -> Option<Vec<App>> {
        if self.read_at.is_none() || list.grows && self.intervals.is_empty() {
            return None;
        }
        let mut memory: HashMap<i32, f64> = HashMap::new();
        if !list.grows {
            self.counts.values().for_each(|c| *memory.entry(c.pid).or_default() += c.memory as f64);
        }
        let mut groups: HashMap<&str, Vec<(i32, &Running, Amount)>> = HashMap::new();
        for (&pid, r) in &self.running {
            let amount = if list.grows {
                self.amount(list, |i| i.processes.get(&pid))
            } else {
                Amount::now(memory.get(&pid).copied().unwrap_or(0.0))
            };
            groups.entry(&r.app).or_default().push((pid, r, amount));
        }

        let mut apps: Vec<_> = groups.into_iter().map(|(name, mut rows)| {
            rows.sort_by(|a, b| b.2.lately.total_cmp(&a.2.lately).then(a.0.cmp(&b.0)));
            let (all, last) = if list.grows {
                let last = self.active.get(name).and_then(|a| list.slots.iter().filter_map(|&s| a[s]).max());
                (self.amount(list, |i| i.apps.get(name)), last)
            } else {
                (Amount::now(rows.iter().map(|r| r.2.lately).sum()), self.read_at)
            };
            (name, all, last, rows)
        }).collect();
        // Apps that were idle all minute follow in the order they stopped.
        apps.sort_by(|a, b| b.1.lately.total_cmp(&a.1.lately).then(b.2.cmp(&a.2)).then(a.0.cmp(b.0)));
        let most = apps.first().map_or(0.0, |a| a.1.lately);
        Some(apps.into_iter().map(|(_, all, last, rows)| {
            let top = rows[0].2.lately;
            App {
                owner: rows[0].1.program.owner.clone(),
                usage: all.usage(list, most),
                listed: last.is_some(),
                processes: rows.into_iter().map(|(pid, r, a)| Process { pid, name: r.program.name.clone(), usage: a.usage(list, top) }).collect(),
            }
        }).collect())
    }

    /// Adds up the columns of a list for one app or process.
    fn amount<'a>(&'a self, list: &ProcessList, find: impl Fn(&'a Interval) -> Option<&'a Used>) -> Amount {
        let total = |i| find(i).map_or(0.0, |u| list.slots.iter().map(|&s| u[s]).sum::<f64>());
        let (used, secs) = self.intervals.iter().fold((0.0, 0.0), |(u, s), i| (u + total(i), s + i.secs));
        let last = self.intervals.back().and_then(|i| Some((find(i)?, i.secs)));
        Amount {
            now: list.slots.iter().map(|&s| last.map_or(0.0, |(u, secs)| u[s] / secs)).collect(),
            lately: used / secs,
        }
    }
}

fn add(sum: &mut Used, used: &Used) {
    sum.iter_mut().zip(used).for_each(|(s, u)| *s += u);
}

struct Amount {
    /// One for each column.
    now: Vec<f64>,
    /// The average over the last minute.
    lately: f64,
}

impl Amount {
    /// For numbers that say how much there is, not how much was used.
    fn now(n: f64) -> Self {
        Self { now: vec![n], lately: n }
    }

    fn usage(&self, list: &ProcessList, most: f64) -> Usage {
        Usage {
            share: if most > 0.0 { self.lately / most } else { 0.0 },
            now: self.now.iter().any(|&n| n > 0.0).then(|| self.now.iter().map(|&n| (list.show)(n)).collect()),
            minute: list.grows.then(|| (list.show)(self.lately)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::*;
    use crate::owner::{Kind, Owner};

    type Rows<'a> = &'a [(u64, i32, &'a str, [u64; SLOTS])];

    fn counts(rows: Rows) -> Counts {
        rows.iter().map(|&(id, pid, name, used)| (id, Count { pid, name: name.into(), used, memory: used[0] })).collect()
    }

    /// Stands in for asking macOS.
    fn alone(_: i32, name: &str) -> Program {
        Program { path: None, name: name.into(), owner: Owner { name: name.into(), kind: Kind::Other } }
    }

    fn ended(_: i32, _: &Program) -> bool {
        false
    }

    fn names(apps: &[App]) -> Vec<&str> {
        busiest(apps).map(|a| a.owner.name.as_str()).collect()
    }

    fn mb(n: u64) -> u64 {
        n * 1_000_000
    }

    #[test]
    fn ranks_by_what_was_used_in_between() {
        let (start, mut log) = (Instant::now(), Log::new(Source::Processes));
        log.add(start, counts(&[(1, 1, "old", [0, mb(9), 0, 0]), (2, 2, "busy", [0; 4]), (3, 3, "gone", [5; 4]), (5, 5, "reused", [0; 4])]), alone, ended);
        assert_eq!(log.apps(&DISK), None);
        log.add(start + Duration::from_secs(2), counts(&[(1, 1, "old", [0, mb(11), 0, 0]), (2, 2, "busy", [0, mb(2), mb(6), 0]),
            (4, 4, "new", [0, mb(99), 0, 0]), (5, 5, "other", [0, mb(99), 0, 0])]), alone, ended);
        let apps = log.apps(&DISK).unwrap();
        let rows: Vec<_> = busiest(&apps).map(|a| (a.owner.name.as_str(), a.usage.share, a.usage.spoken())).collect();
        assert_eq!(rows, [("busy", 1.0, "1.0 MB/s  3.0 MB/s  1 min 4.0 MB/s".into()), ("old", 0.25, "1.0 MB/s  0 KB/s  1 min 1.0 MB/s".into())]);
        assert_eq!(names(&log.apps(&CPU).unwrap()), [""; 0], "the other lists of a source stay apart");
    }

    #[test]
    fn adds_up_connections_and_processes() {
        let (start, mut log) = (Instant::now(), Log::new(Source::Gpu));
        let safari = |_: i32, name: &str| Program { owner: Owner { name: "Safari".into(), kind: Kind::App("/Safari.app".into()) }, ..alone(0, name) };
        log.add(start, counts(&[(1, 7, "a", [0; 4]), (2, 7, "a", [0; 4]), (3, 8, "b", [0; 4])]), safari, ended);
        log.add(start + Duration::from_secs(1), counts(&[(1, 7, "a", [mb(100), 0, 0, 0]), (2, 7, "a", [mb(150), 0, 0, 0]), (3, 8, "b", [mb(50), 0, 0, 0])]), safari, ended);
        let apps = log.apps(&GPU).unwrap();
        assert_eq!((apps.len(), apps[0].usage.spoken(), apps[0].about()), (1, "30.0%  1 min 30.0%".into(), "2 processes".into()));
        let own: Vec<_> = apps[0].processes.iter().map(|p| (p.pid, p.usage.share, p.usage.spoken())).collect();
        assert_eq!(own, [(7, 1.0, "25.0%  1 min 25.0%".into()), (8, 0.2, "5.0%  1 min 5.0%".into())]);
        log.add(start + Duration::from_secs(2), counts(&[(3, 8, "b", [mb(50), 0, 0, 0])]), safari, ended);
        assert_eq!(log.apps(&GPU).unwrap()[0].usage.spoken(), "Idle  1 min 15.0%", "an ended helper still counts for its app");
    }

    #[test]
    fn a_running_app_stays_when_it_pauses() {
        let (start, mut log) = (Instant::now(), Log::new(Source::Gpu));
        let mut at = |secs: u64, rows: Rows, runs: fn(i32, &Program) -> bool| {
            log.add(start + Duration::from_secs(secs), counts(rows), alone, runs);
            log.apps(&GPU).unwrap_or_default()
        };
        at(0, &[(1, 1, "a", [0; 4]), (2, 2, "b", [0; 4]), (3, 3, "never", [7; 4])], ended);
        at(2, &[(1, 1, "a", [mb(400), 0, 0, 0]), (2, 2, "b", [mb(200), 0, 0, 0]), (3, 3, "never", [7; 4])], ended);
        let b: Rows = &[(2, 2, "b", [mb(300), 0, 0, 0])];
        let paused = at(4, b, |_, _| true);
        assert_eq!(names(&paused), ["a", "b"], "with nothing open it is still running");
        assert_eq!((paused[0].usage.now.clone(), paused[0].usage.spoken()), (None, "Idle  1 min 10.0%".into()));
        let later = at(90, b, |_, _| true);
        assert_eq!((names(&later), later[0].usage.minute.as_deref()), (vec!["b", "a"], Some("0.0%")), "idle for a minute");
        assert_eq!(names(&at(92, b, ended)), ["b"], "and gone once it quits");
    }

    #[test]
    fn keeps_a_minute_and_nothing_that_ended() {
        let (start, mut log) = (Instant::now(), Log::new(Source::Gpu));
        // Every second for an hour, one app stays, with a new connection each time, and another starts.
        for s in 0..3600u64 {
            let app = |s: u64| format!("app {s}");
            let (one, two) = (app(s.saturating_sub(1)), app(s));
            log.add(start + Duration::from_secs(s), counts(&[(1, 1, "stays", [mb(s), 0, 0, 0]), (10_000 + s, 1, "stays", [s, 0, 0, 0]),
                (100 + s, 100 + s as i32, &two, [mb(1), 0, 0, 0]), (99 + s, 99 + s as i32, &one, [mb(2), 0, 0, 0])]), alone, |pid, _| pid == 1);
        }
        assert_eq!((log.counts.len(), log.running.len(), log.intervals.len()), (4, 3, 60));
        assert!(log.active.len() <= 3);
        let kept: HashSet<_> = log.intervals.iter().flat_map(|i| i.processes.keys()).collect();
        assert!(kept.len() <= 3, "{kept:?}");
        assert_eq!(names(&log.apps(&GPU).unwrap())[0], "stays");
    }

    #[test]
    fn holds_the_order_under_the_pointer() {
        let read = |rows: Rows| {
            let mut log = Log::new(Source::Processes);
            log.add(Instant::now(), counts(rows), alone, ended);
            log.apps(&MEMORY).unwrap()
        };
        let shown = read(&[(1, 1, "a", [30; 4]), (2, 2, "b", [20; 4]), (3, 3, "c", [10; 4])]);
        let mut new = read(&[(1, 1, "a", [5; 4]), (3, 3, "c", [90; 4]), (4, 4, "d", [70; 4])]);
        assert_eq!(names(&new), ["c", "d", "a"]);
        hold_order(&mut new, &shown);
        assert_eq!(names(&new), ["a", "c", "d"]);
    }

    #[test]
    fn lists_ten() {
        let mut log = Log::new(Source::Processes);
        let many = (1..30).map(|i| (i, Count { pid: i as i32, name: format!("m{i}"), used: [0; 4], memory: i << 20 })).collect();
        log.add(Instant::now(), many, alone, ended);
        let apps = log.apps(&MEMORY).unwrap();
        assert_eq!((busiest(&apps).count(), apps[0].usage.spoken()), (TOP, "29 MB".into()));
    }
}
