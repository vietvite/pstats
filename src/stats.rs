//! Which stats exist, how a sample becomes text, and the saved settings. No UI code here.
use macmon::Metrics;
use serde::{Deserialize, Serialize};

pub const MAX_ITEMS: usize = 10;
pub const INTERVALS: [u64; 3] = [1, 2, 5];

pub struct Stat {
    pub id: &'static str,
    pub name: &'static str,
    pub short: &'static str,
    /// Fixed top of the graph; `None` scales to the largest value on screen.
    pub max: Option<f64>,
}

const fn stat(id: &'static str, name: &'static str, short: &'static str, max: Option<f64>) -> Stat {
    Stat { id, name, short, max }
}

pub const COUNT: usize = 13;
/// The first three get the large tiles in the panel.
pub const STATS: [Stat; COUNT] = [
    stat("cpu", "CPU", "CPU", Some(100.0)),
    stat("gpu", "GPU", "GPU", Some(100.0)),
    stat("mem", "Memory", "MEM", Some(100.0)),
    stat("cpu_temp", "CPU temperature", "CPU°", Some(110.0)),
    stat("gpu_temp", "GPU temperature", "GPU°", Some(110.0)),
    stat("fan", "Fan speed", "FAN", None),
    stat("power", "Power", "PWR", None),
    stat("net_down", "Network down", "DOWN", None),
    stat("net_up", "Network up", "UP", None),
    stat("battery", "Battery", "BAT", Some(100.0)),
    stat("disk", "Disk space", "SSD", Some(100.0)),
    stat("disk_io", "Disk activity", "DISK", None),
    stat("swap", "Swap", "SWAP", None),
];

#[derive(Clone, Debug, PartialEq)]
pub struct Reading {
    pub mini: String,
    pub value: String,
    pub note: String,
    pub level: Option<f64>,
    pub high: bool,
}

impl Default for Reading {
    fn default() -> Self {
        Self { mini: "–".into(), value: "Not available".into(), note: String::new(), level: None, high: false }
    }
}

fn reading(level: f64, mini: String, value: String, high: bool) -> Reading {
    Reading { mini, value, note: String::new(), level: Some(level), high }
}

fn percent(p: f64, note: String) -> Reading {
    let text = format!("{p:.0}%");
    Reading { note, ..reading(p, text.clone(), text, p >= 90.0) }
}

fn temperature(t: Option<f32>) -> Reading {
    let Some(t) = t.map(f64::from) else { return Reading::default() };
    let high = t >= 90.0;
    reading(t, format!("{t:.0}°"), format!("{t:.0} °C{}", if high { ", high" } else { "" }), high)
}

/// Decimal units, as macOS shows them: ("2.4", "M") for 2,400,000.
fn scaled(bytes: u64) -> (String, &'static str) {
    let b = bytes as f64;
    let (v, unit) = match b {
        b if b < 999_500.0 => return (format!("{:.0}", b / 1e3), "K"),
        b if b < 999_500_000.0 => (b / 1e6, "M"),
        b => (b / 1e9, "G"),
    };
    (if v < 9.95 { format!("{v:.1}") } else { format!("{v:.0}") }, unit)
}

fn rate(bytes: Option<u64>) -> Reading {
    let Some(b) = bytes else { return Reading::default() };
    let (v, unit) = scaled(b);
    reading(b as f64, format!("{v}{unit}"), format!("{v} {unit}B/s"), false)
}

fn gib(bytes: u64) -> f64 {
    bytes as f64 / (1u64 << 30) as f64
}

/// One reading per entry of `STATS`, in the same order.
pub fn read(m: &Metrics, cpu_cores: u32, gpu_cores: u32) -> [Reading; COUNT] {
    let mem = &m.memory;
    let fan = m.fans.iter().map(|f| f.rpm).max().map_or_else(Reading::default, |rpm| match rpm {
        0 => reading(0.0, "Off".into(), "Off".into(), false),
        _ => reading(rpm.into(), format!("{:.1}K", rpm as f64 / 1e3), format!("{rpm} rpm"), false),
    });
    let power = match m.sys_power {
        w if w > 0.0 => reading(w.into(), format!("{w:.0}W"), format!("{w:.1} W"), false),
        _ => Reading::default(),
    };
    let battery = m.battery_percent.map_or_else(Reading::default, |p| {
        let plugged = m.battery_plugged == Some(true);
        let state = match m.battery_charging {
            Some(true) => ", charging",
            _ if plugged => ", plugged in",
            _ => "",
        };
        reading(p.into(), format!("{p}%"), format!("{p}%{state}"), p <= 15 && !plugged)
    });
    let disk = match (m.disk_free, m.disk_total) {
        (Some(free), Some(total)) if total > 0 => {
            let p = total.saturating_sub(free) as f64 / total as f64 * 100.0;
            let size = match total as f64 / 1e9 {
                gb if gb >= 990.0 => format!("{:.0} TB", gb / 1e3),
                gb => format!("{gb:.0} GB"),
            };
            Reading { value: format!("{p:.0}% of {size} used"), ..percent(p, String::new()) }
        }
        _ => Reading::default(),
    };
    let io = match (m.disk_read, m.disk_write) {
        (None, None) => None,
        (r, w) => Some(r.unwrap_or(0) + w.unwrap_or(0)),
    };
    let swap = gib(mem.swap_usage);
    [
        percent(m.cpu_active_ratio as f64 * 100.0, format!("{cpu_cores} cores")),
        percent(m.gpu_active_ratio as f64 * 100.0, format!("{gpu_cores} cores")),
        percent(
            mem.ram_usage as f64 / mem.ram_total.max(1) as f64 * 100.0,
            format!("{:.1} of {:.0} GB", gib(mem.ram_usage), gib(mem.ram_total)),
        ),
        temperature(m.temp.cpu_temp_avg),
        temperature(m.temp.gpu_temp_avg),
        fan,
        power,
        rate(m.net_in),
        rate(m.net_out),
        battery,
        disk,
        rate(io),
        reading(swap, format!("{swap:.1}G"), format!("{swap:.1} GB"), false),
    ]
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub menu_bar: Vec<String>,
    pub interval: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self { menu_bar: STATS[..MAX_ITEMS].iter().map(|s| s.id.into()).collect(), interval: 2 }
    }
}

impl Config {
    /// Bad or hand-edited settings fall back to something usable.
    pub fn parse(json: &str) -> Self {
        let c: Self = serde_json::from_str(json).unwrap_or_default();
        let on: Vec<String> =
            STATS.iter().filter(|s| c.has(s.id)).take(MAX_ITEMS).map(|s| s.id.into()).collect();
        let d = Self::default();
        Self {
            // With nothing in the menu bar there would be no way to open the app.
            menu_bar: if on.is_empty() { d.menu_bar } else { on },
            interval: if INTERVALS.contains(&c.interval) { c.interval } else { d.interval },
        }
    }

    pub fn has(&self, id: &str) -> bool {
        self.menu_bar.iter().any(|x| x == id)
    }

    /// Turning the last one off, or an eleventh on, is refused.
    pub fn can_toggle(&self, id: &str) -> bool {
        if self.has(id) { self.menu_bar.len() > 1 } else { self.menu_bar.len() < MAX_ITEMS }
    }

    pub fn toggle(&mut self, id: &str) {
        if !self.can_toggle(id) {
            return;
        }
        if self.has(id) { self.menu_bar.retain(|x| x != id) } else { self.menu_bar.push(id.into()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn units_stay_short() {
        let s = |b| { let (v, u) = scaled(b); v + u };
        assert_eq!([0, 310_000, 999_499, 999_500, 2_400_000, 9_960_000, 1_200_000_000].map(s),
            ["0K", "310K", "999K", "1.0M", "2.4M", "10M", "1.2G"]);
    }

    #[test]
    fn missing_sensors_are_not_zero() {
        let r = read(&Metrics::default(), 14, 20);
        for i in [3, 4, 5, 6, 7, 9, 10, 11] {
            assert_eq!(r[i], Reading::default(), "{}", STATS[i].id);
        }
    }

    #[test]
    fn high_values_are_flagged() {
        assert!(temperature(Some(92.0)).high && !temperature(Some(61.0)).high);
        let low = Metrics { battery_percent: Some(9), battery_plugged: Some(false), ..Default::default() };
        let plugged = Metrics { battery_percent: Some(9), battery_plugged: Some(true), ..Default::default() };
        assert!(read(&low, 14, 20)[9].high && !read(&plugged, 14, 20)[9].high);
    }

    #[test]
    fn settings_keep_one_to_ten_stats() {
        let mut c = Config::parse("not json");
        assert_eq!(c, Config::default());
        c.toggle("swap");
        assert!(!c.has("swap"), "an eleventh stat must be refused");
        c.toggle("cpu");
        c.toggle("swap");
        assert!(c.has("swap") && !c.has("cpu"));
        let mut one = Config::parse(r#"{"menu_bar":["cpu","bogus"],"interval":99}"#);
        assert_eq!((one.menu_bar.len(), one.interval), (1, 2));
        one.toggle("cpu");
        assert!(one.has("cpu"), "the last stat must stay");
        assert_eq!(Config::parse(r#"{"menu_bar":[]}"#), Config::default());
    }
}
