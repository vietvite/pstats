//! Which stats exist, how a sample reads as text, and the saved settings. No UI code here.
use macmon::Metrics;
use serde::{Deserialize, Serialize};

pub const MAX_ITEMS: usize = 10;
pub const INTERVALS: [u64; 3] = [1, 2, 5];

/// Each group is one card in the panel and one row in Settings.
pub const GROUPS: [(&str, &str); 7] = [
    ("cpu", "CPU"),
    ("gpu", "GPU"),
    ("mem", "Memory"),
    ("net", "Network"),
    ("disk", "Disk"),
    ("fan", "Fans"),
    ("power", "Battery and power"),
];

/// A stat that can sit in the menu bar.
pub struct Stat {
    pub id: &'static str,
    pub name: &'static str,
    /// Index into `GROUPS`.
    pub group: usize,
    /// The widest text it shows, so the menu bar never shifts as numbers change.
    pub widest: &'static str,
}

const fn stat(id: &'static str, name: &'static str, group: usize, widest: &'static str) -> Stat {
    Stat { id, name, group, widest }
}

pub const STATS: [Stat; 12] = [
    stat("cpu", "Usage", 0, "100%"),
    stat("cpu_temp", "Temperature", 0, "100°"),
    stat("gpu", "Usage", 1, "100%"),
    stat("gpu_temp", "Temperature", 1, "100°"),
    stat("mem", "Usage", 2, "100%"),
    stat("swap", "Swap", 2, "88.8G"),
    stat("net", "Down and up", 3, "↓ 888M"),
    stat("disk", "Free space", 4, "888G"),
    stat("disk_io", "Read and write", 4, "W 888M"),
    stat("fan", "Speed", 5, "8.8K"),
    stat("battery", "Battery", 6, "100%"),
    stat("power", "Watts", 6, "188W"),
];

pub fn stat_index(id: &str) -> Option<usize> {
    STATS.iter().position(|s| s.id == id)
}

/// Two short lines of text for the menu bar.
#[derive(Clone, Debug, PartialEq)]
pub struct Chip {
    pub top: String,
    pub low: String,
    /// Both lines are values, as for down and up, rather than a label over a value.
    pub pair: bool,
    pub warn: bool,
}

/// Decimal units, as macOS shows them: ("2.4", "M") for 2,400,000.
pub fn scaled(bytes: u64) -> (String, &'static str) {
    let b = bytes as f64;
    let (v, unit) = match b {
        b if b < 999_500.0 => return (format!("{:.0}", b / 1e3), "K"),
        b if b < 999_500_000.0 => (b / 1e6, "M"),
        b if b < 999_500_000_000.0 => (b / 1e9, "G"),
        b => (b / 1e12, "T"),
    };
    (if v < 9.95 { format!("{v:.1}") } else { format!("{v:.0}") }, unit)
}

fn short(bytes: Option<u64>) -> String {
    bytes.map_or("–".into(), |b| { let (v, u) = scaled(b); v + u })
}

/// "88 GB"
pub fn size(bytes: u64) -> String {
    let (v, u) = scaled(bytes);
    format!("{v} {u}B")
}

/// "2.4 MB/s"
pub fn rate(bytes: Option<u64>) -> String {
    bytes.map_or("–".into(), |b| size(b) + "/s")
}

pub fn gib(bytes: u64) -> f64 {
    bytes as f64 / (1u64 << 30) as f64
}

pub fn memory_percent(m: &Metrics) -> f64 {
    m.memory.ram_usage as f64 / m.memory.ram_total.max(1) as f64 * 100.0
}

/// The fastest fan and, when known, its share of full speed.
pub fn fan(m: &Metrics) -> Option<(u32, Option<f64>)> {
    let f = m.fans.iter().max_by_key(|f| f.rpm)?;
    Some((f.rpm, f.max_rpm.filter(|&x| x > 0).map(|x| (f.rpm as f64 / x as f64).min(1.0))))
}

pub fn watts(m: &Metrics) -> Option<f32> {
    (m.sys_power > 0.0).then_some(m.sys_power)
}

fn hot(t: Option<f32>) -> bool {
    t.is_some_and(|t| t >= 95.0)
}

/// Whether a stat needs attention. Busy is normal, so high CPU or GPU use never counts.
pub fn warn(id: &str, m: &Metrics) -> bool {
    match id {
        "cpu_temp" => hot(m.temp.cpu_temp_avg),
        "gpu_temp" => hot(m.temp.gpu_temp_avg),
        "mem" => m.memory.pressure_level.is_some_and(|p| p > 0),
        "disk" => matches!((m.disk_free, m.disk_total), (Some(f), Some(t)) if f < t / 20),
        "battery" => m.battery_plugged == Some(false) && m.battery_percent.is_some_and(|p| p <= 15),
        _ => false,
    }
}

pub fn chip(id: &str, m: &Metrics) -> Chip {
    let degrees = |t: Option<f32>| t.map_or("–".into(), |t| format!("{t:.0}°"));
    let percent = |r: f64| format!("{r:.0}%");
    let (top, low) = match id {
        "cpu" => ("CPU".into(), percent(m.cpu_active_ratio as f64 * 100.0)),
        "cpu_temp" => ("CPU".into(), degrees(m.temp.cpu_temp_avg)),
        "gpu" => ("GPU".into(), percent(m.gpu_active_ratio as f64 * 100.0)),
        "gpu_temp" => ("GPU".into(), degrees(m.temp.gpu_temp_avg)),
        "mem" => ("MEM".into(), percent(memory_percent(m))),
        "swap" => ("SWAP".into(), format!("{:.1}G", gib(m.memory.swap_usage))),
        "net" => (format!("↓ {}", short(m.net_in)), format!("↑ {}", short(m.net_out))),
        "disk" => ("FREE".into(), short(m.disk_free)),
        "disk_io" => (format!("R {}", short(m.disk_read)), format!("W {}", short(m.disk_write))),
        "fan" => ("FAN".into(), match fan(m) {
            None => "–".into(),
            Some((0, _)) => "Off".into(),
            Some((rpm, _)) => format!("{:.1}K", rpm as f64 / 1e3),
        }),
        "battery" => ("BAT".into(), m.battery_percent.map_or("–".into(), |p| format!("{p}%"))),
        _ => ("PWR".into(), watts(m).map_or("–".into(), |w| format!("{w:.0}W"))),
    };
    Chip { top, low, pair: matches!(id, "net" | "disk_io"), warn: warn(id, m) }
}

/// One sentence on how the Mac is doing, and whether something needs attention.
pub fn verdict(m: &Metrics, config: &Config) -> (String, bool) {
    let problems: Vec<&str> = [
        ("mem", "memory is running short"),
        ("cpu_temp", "the CPU is hot"),
        ("gpu_temp", "the GPU is hot"),
        ("disk", "the disk is almost full"),
        ("battery", "the battery is low"),
    ]
    .into_iter()
    .filter(|(id, _)| warn(id, m) && stat_index(id).is_some_and(|i| config.group_on(STATS[i].group)))
    .map(|(_, text)| text)
    .collect();
    let text = match problems[..] {
        [] => return ("Everything looks fine".into(), false),
        [a] => a.into(),
        [a, b] => format!("{a}, and {b}"),
        _ => format!("{} things need attention", problems.len()),
    };
    (text[..1].to_uppercase() + &text[1..], true)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Groups hidden everywhere.
    pub off: Vec<String>,
    /// Stats picked for the menu bar, left to right.
    pub menu_bar: Vec<String>,
    pub interval: u64,
}

impl Default for Config {
    fn default() -> Self {
        let menu_bar = ["cpu", "cpu_temp", "gpu", "mem", "disk", "net"].map(String::from).into();
        Self { off: vec![], menu_bar, interval: 2 }
    }
}

fn flip(list: &mut Vec<String>, id: &str) {
    match list.iter().position(|x| x == id) {
        Some(i) => { list.remove(i); }
        None => list.push(id.into()),
    }
}

impl Config {
    /// Bad or hand-edited settings fall back to something usable.
    pub fn parse(json: &str) -> Self {
        let mut c: Self = serde_json::from_str(json).unwrap_or_default();
        let mut picked: Vec<String> = vec![];
        for id in c.menu_bar {
            // Version 0.1 had separate stats for down and up.
            let id = if id == "net_down" || id == "net_up" { "net".into() } else { id };
            if stat_index(&id).is_some() && !picked.contains(&id) {
                picked.push(id);
            }
        }
        c.menu_bar = picked;
        if !INTERVALS.contains(&c.interval) {
            c.interval = 2;
        }
        c
    }

    pub fn group_on(&self, group: usize) -> bool {
        !self.off.iter().any(|x| x == GROUPS[group].0)
    }

    pub fn picked(&self, stat: usize) -> bool {
        self.menu_bar.iter().any(|x| x == STATS[stat].id)
    }

    /// What the menu bar shows, left to right. A hidden group keeps its picks for later.
    pub fn shown(&self) -> Vec<usize> {
        let picked = self.menu_bar.iter().filter_map(|id| stat_index(id));
        picked.filter(|&i| self.group_on(STATS[i].group)).take(MAX_ITEMS).collect()
    }

    pub fn can_toggle(&self, stat: usize) -> bool {
        self.group_on(STATS[stat].group) && (self.picked(stat) || self.shown().len() < MAX_ITEMS)
    }

    pub fn toggle(&mut self, stat: usize) {
        if self.can_toggle(stat) {
            flip(&mut self.menu_bar, STATS[stat].id);
        }
    }

    pub fn toggle_group(&mut self, group: usize) {
        flip(&mut self.off, GROUPS[group].0);
    }

    /// Moves one stat to where another one is.
    pub fn move_to(&mut self, stat: usize, target: usize) {
        let at = |i: usize| self.menu_bar.iter().position(|x| x == STATS[i].id);
        if let (Some(from), Some(to)) = (at(stat), at(target)) {
            let id = self.menu_bar.remove(from);
            self.menu_bar.insert(to, id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn i(id: &str) -> usize {
        stat_index(id).unwrap()
    }

    fn ids(c: &Config) -> Vec<&str> {
        c.shown().into_iter().map(|i| STATS[i].id).collect()
    }

    #[test]
    fn units_stay_short() {
        assert_eq!([0, 310_000, 999_499, 999_500, 2_400_000, 9_960_000, 88_000_000_000, 1_200_000_000_000].map(|b| short(Some(b))),
            ["0K", "310K", "999K", "1.0M", "2.4M", "10M", "88G", "1.2T"]);
    }

    #[test]
    fn missing_sensors_are_not_zero() {
        for id in ["cpu_temp", "gpu_temp", "disk", "fan", "battery", "power"] {
            assert_eq!(chip(id, &Metrics::default()).low, "–", "{id}");
        }
        assert_eq!(chip("net", &Metrics::default()).top, "↓ –");
    }

    #[test]
    fn only_real_problems_warn() {
        let c = Config::default();
        let mut m = Metrics { cpu_active_ratio: 1.0, disk_free: Some(88), disk_total: Some(995), ..Default::default() };
        assert_eq!(verdict(&m, &c), ("Everything looks fine".into(), false), "a busy CPU and a 91% full disk are fine");
        m.disk_free = Some(40);
        assert_eq!(verdict(&m, &c).0, "The disk is almost full");
        m.temp.cpu_temp_avg = Some(98.0);
        assert_eq!(verdict(&m, &c).0, "The CPU is hot, and the disk is almost full");
        m.memory.pressure_level = Some(1);
        assert_eq!(verdict(&m, &c), ("3 things need attention".into(), true));
        let hidden = Config { off: vec!["disk".into(), "cpu".into()], ..c };
        assert_eq!(verdict(&m, &hidden).0, "Memory is running short", "hidden groups stay quiet");
        m = Metrics { battery_percent: Some(9), battery_plugged: Some(true), ..Default::default() };
        assert!(!warn("battery", &m));
        m.battery_plugged = Some(false);
        assert!(warn("battery", &m));
    }

    #[test]
    fn hiding_a_group_removes_it_everywhere() {
        let mut c = Config::default();
        c.toggle_group(0);
        assert_eq!(ids(&c), ["gpu", "mem", "disk", "net"]);
        assert!(!c.can_toggle(i("cpu")));
        c.toggle_group(0);
        assert_eq!(ids(&c), ["cpu", "cpu_temp", "gpu", "mem", "disk", "net"], "and its picks come back");
    }

    #[test]
    fn at_most_ten_in_the_menu_bar() {
        let mut c = Config::default();
        (0..STATS.len()).filter(|&s| !Config::default().picked(s)).for_each(|s| c.toggle(s));
        assert_eq!(c.shown().len(), MAX_ITEMS);
        (0..STATS.len()).filter(|&s| c.clone().picked(s)).collect::<Vec<_>>().into_iter().for_each(|s| c.toggle(s));
        assert!(c.shown().is_empty(), "an empty menu bar shows the Pstats icon");
    }

    #[test]
    fn dragging_changes_the_order() {
        let mut c = Config::default();
        c.move_to(i("net"), i("cpu"));
        assert_eq!(ids(&c)[..2], ["net", "cpu"]);
        c.move_to(i("net"), i("cpu"));
        assert_eq!(ids(&c)[..2], ["cpu", "net"]);
    }

    #[test]
    fn old_and_broken_settings_still_load() {
        assert_eq!(Config::parse("not json"), Config::default());
        let c = Config::parse(r#"{"menu_bar":["swap","net_down","net_up","bogus"],"interval":99}"#);
        assert_eq!((ids(&c), c.interval), (vec!["swap", "net"], 2));
    }
}
