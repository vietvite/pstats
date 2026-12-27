//! What Pstats can show. Each stat is a `Monitor` in its own file: it turns a sample into text and
//! chart descriptions, and the UI draws those without knowing which stat they came from.
//!
//! To add a stat, write a new file here and list it in `ALL`.
mod battery;
mod cpu;
mod disk;
mod fans;
mod gpu;
mod memory;
mod network;

use macmon::Metrics;

use crate::processes::ProcessList;

/// Every monitor, in the order of the panel and Settings.
pub const ALL: [&dyn Monitor; 7] =
    [&cpu::Cpu, &memory::Memory, &disk::Disk, &network::Network, &gpu::Gpu, &fans::Fans, &battery::Battery];

pub trait Monitor: Sync {
    /// Saved in the settings file, so it must never change.
    fn id(&self) -> &'static str;
    fn name(&self) -> &'static str;
    /// What it can put in the menu bar.
    fn items(&self) -> &'static [Item];
    /// The text of one of its `items`.
    fn chip(&self, item: &str, m: &Metrics) -> Chip;
    /// Its row in the panel.
    fn row(&self, m: &Metrics) -> Row;
    /// Its own view, opened from the row.
    fn detail(&self, m: &Metrics) -> Detail;
    /// The processes listed in its own view.
    fn processes(&self) -> &'static ProcessList;
}

/// A value that can sit in the menu bar.
pub struct Item {
    /// Saved in the settings file, so it must never change.
    pub id: &'static str,
    pub name: &'static str,
    /// The widest text it shows, so the menu bar never shifts as numbers change.
    pub widest: &'static str,
}

/// Two short lines of text for the menu bar.
#[derive(Clone, Debug, PartialEq)]
pub struct Chip {
    pub top: String,
    pub low: String,
    /// Both lines are values, as for up and down, rather than a label over a value.
    pub pair: bool,
    pub warn: bool,
}

impl Chip {
    fn new(label: &str, value: String) -> Self {
        Self { top: label.into(), low: value, pair: false, warn: false }
    }

    fn pair(top: String, low: String) -> Self {
        Self { top, low, pair: true, warn: false }
    }

    fn warn_if(self, warn: bool) -> Self {
        Self { warn, ..self }
    }

    /// The value alone, for VoiceOver.
    pub fn spoken(&self) -> String {
        if self.pair { format!("{} {}", self.top, self.low) } else { self.low.clone() }
    }
}

pub struct Row {
    /// One large value, or two smaller ones under each other.
    pub values: Vec<String>,
    pub note: Option<Fact>,
    pub visual: Visual,
}

pub enum Visual {
    Chart(Chart),
    Meter(Meter),
}

pub struct Detail {
    pub value: String,
    pub facts: Vec<Fact>,
    pub meter: Option<Meter>,
    pub chart: Option<Chart>,
    pub cores: Vec<Cores>,
}

#[derive(Debug, PartialEq)]
pub struct Fact {
    pub label: &'static str,
    pub value: String,
    pub warn: bool,
}

impl Fact {
    fn new(label: &'static str, value: String) -> Self {
        Self { label, value, warn: false }
    }

    fn warn_if(self, warn: bool) -> Self {
        Self { warn, ..self }
    }
}

/// Reads one number from a sample.
pub type Read = fn(&Metrics) -> f64;

/// A line over the last minute.
pub enum Chart {
    /// From 0 to 1.
    Percent(Read),
    /// Two rates in bytes, one above and one below the middle, each with its name.
    Pair((&'static str, Read), (&'static str, Read)),
}

/// How full something is.
pub struct Meter {
    pub parts: Vec<Part>,
    /// Small text under each end. Used in the panel.
    pub ends: [String; 2],
}

pub struct Part {
    /// Used in the detail view.
    pub name: String,
    /// From 0 to 1.
    pub share: f64,
    pub tint: Tint,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tint {
    Main,
    Second,
    Third,
    Empty,
    Warn,
}

impl Tint {
    fn warn_if(self, warn: bool) -> Self {
        if warn { Self::Warn } else { self }
    }
}

impl Part {
    fn new(name: String, share: f64, tint: Tint) -> Self {
        Self { name, share, tint }
    }
}

/// How busy each core of one kind is, from 0 to 1.
pub struct Cores {
    pub name: String,
    pub loads: Vec<f64>,
}

fn is_hot(t: Option<f32>) -> bool {
    t.is_some_and(|t| t >= 95.0)
}

/// Every menu bar item with its monitor.
pub fn items() -> impl Iterator<Item = (&'static dyn Monitor, &'static Item)> {
    ALL.into_iter().flat_map(|m| m.items().iter().map(move |i| (m, i)))
}

pub fn find_item(id: &str) -> Option<(&'static dyn Monitor, &'static Item)> {
    items().find(|(_, i)| i.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn chip(id: &str, m: &Metrics) -> Chip {
        find_item(id).unwrap().0.chip(id, m)
    }

    #[test]
    fn saved_names_are_unique() {
        let monitors: HashSet<_> = ALL.iter().map(|m| m.id()).collect();
        let all: HashSet<_> = items().map(|(_, i)| i.id).collect();
        assert_eq!((monitors.len(), all.len()), (ALL.len(), items().count()));
    }

    #[test]
    fn missing_sensors_are_not_zero() {
        let m = Metrics::default();
        for id in ["cpu_temp", "gpu_temp", "disk", "fan", "battery", "power"] {
            assert_eq!(chip(id, &m).low, "–", "{id}");
        }
        assert_eq!((chip("net", &m).top, chip("net", &m).low), ("↑ –".into(), "↓ –".into()));
    }

    #[test]
    fn every_view_works_without_sensors() {
        for monitor in ALL {
            let (row, detail) = (monitor.row(&Metrics::default()), monitor.detail(&Metrics::default()));
            assert!(!row.values.is_empty() && !detail.value.is_empty(), "{}", monitor.id());
            let meters = detail.meter.into_iter().chain(match row.visual { Visual::Meter(m) => Some(m), _ => None });
            assert!(meters.flat_map(|m| m.parts).all(|p| (0.0..=1.0).contains(&p.share)), "{}", monitor.id());
            assert!((1..=2).contains(&monitor.processes().columns.len()));
        }
    }

    #[test]
    fn only_real_problems_warn() {
        let mut m = Metrics { cpu_active_ratio: 1.0, disk_free: Some(88), disk_total: Some(995), ..Default::default() };
        let warned = |m: &Metrics| -> Vec<&str> { items().map(|(_, i)| i.id).filter(|id| chip(id, m).warn).collect() };
        assert!(warned(&m).is_empty(), "a busy CPU and a 91% full disk are fine");
        m.disk_free = Some(40);
        m.temp.cpu_temp_avg = Some(98.0);
        m.memory.pressure_level = Some(1);
        (m.battery_percent, m.battery_plugged) = (Some(9), Some(true));
        assert_eq!(warned(&m), ["cpu_temp", "mem", "disk"]);
        m.battery_plugged = Some(false);
        assert!(chip("battery", &m).warn);
    }
}
