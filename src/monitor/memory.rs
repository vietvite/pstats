use macmon::Metrics;

use super::*;
use crate::format::*;
use crate::processes::MEMORY;

pub struct Memory;

fn usage(m: &Metrics) -> f64 {
    share(m.memory.ram_usage, m)
}

fn share(bytes: u64, m: &Metrics) -> f64 {
    (bytes as f64 / m.memory.ram_total.max(1) as f64).min(1.0)
}

/// macOS says when memory runs short. A high percentage alone is normal.
fn is_short(m: &Metrics) -> bool {
    m.memory.pressure_level.is_some_and(|p| p > 0)
}

fn pressure(m: &Metrics) -> &'static str {
    match m.memory.pressure_level { Some(0) => "Normal", Some(_) => "High", None => MISSING }
}

fn used(m: &Metrics) -> String {
    format!("{:.1} of {:.0} GB", gib(m.memory.ram_usage as f64), gib(m.memory.ram_total as f64))
}

fn swap(m: &Metrics) -> String {
    format!("{:.1} GB", gib(m.memory.swap_usage as f64))
}

impl Monitor for Memory {
    fn id(&self) -> &'static str { "mem" }
    fn name(&self) -> &'static str { "Memory" }
    fn processes(&self) -> &'static ProcessList { &MEMORY }

    fn items(&self) -> &'static [Item] {
        &[Item { id: "mem", name: "Usage", widest: "100%" }, Item { id: "swap", name: "Swap", widest: "88.8G" }]
    }

    fn chip(&self, item: &str, m: &Metrics) -> Chip {
        match item {
            "swap" => Chip::new("SWAP", format!("{:.1}G", gib(m.memory.swap_usage as f64))),
            _ => Chip::new("MEM", percent(usage(m))).warn_if(is_short(m)),
        }
    }

    fn row(&self, m: &Metrics) -> Row {
        Row {
            values: vec![percent(usage(m))],
            note: Some(Fact::new("Used", used(m))),
            visual: Visual::Meter(Meter {
                parts: vec![Part::new("Used".into(), usage(m), Tint::Main.warn_if(is_short(m)))],
                ends: [format!("Pressure {}", pressure(m).to_lowercase()), format!("Swap {}", swap(m))],
            }),
        }
    }

    fn detail(&self, m: &Metrics) -> Detail {
        let (system, compressed) = (m.memory.ram_wired.unwrap_or(0), m.memory.ram_compressed.unwrap_or(0));
        let apps = m.memory.ram_usage.saturating_sub(system + compressed);
        let part = |name: &str, bytes: u64, tint| Part::new(format!("{name} {}", memory(bytes as f64)), share(bytes, m), tint);
        Detail {
            value: percent(usage(m)),
            facts: vec![
                Fact::new("Pressure", pressure(m).into()).warn_if(is_short(m)),
                Fact::new("Swap", swap(m)),
                Fact::new("Used", used(m)),
            ],
            meter: Some(Meter {
                parts: vec![
                    part("Apps", apps, Tint::Main),
                    part("System", system, Tint::Second),
                    part("Compressed", compressed, Tint::Third),
                ],
                ends: Default::default(),
            }),
            chart: Some(Chart::Percent(usage)),
            cores: vec![],
        }
    }
}
