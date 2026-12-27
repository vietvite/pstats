use macmon::Metrics;

use super::*;
use crate::format::*;
use crate::processes::DISK;

pub struct Disk;

/// Used and total bytes.
fn space(m: &Metrics) -> Option<(u64, u64)> {
    let total = m.disk_total.filter(|&t| t > 0)?;
    Some((total.saturating_sub(m.disk_free?), total))
}

fn free(m: &Metrics) -> String {
    m.disk_free.map_or(MISSING.into(), |f| format!("{} free", size(f)))
}

/// Less than a twentieth is left.
fn is_full(m: &Metrics) -> bool {
    matches!((m.disk_free, m.disk_total), (Some(f), Some(t)) if f < t / 20)
}

fn used_part(m: &Metrics) -> Part {
    let (used, total) = space(m).unwrap_or((0, 1));
    Part::new(format!("Used {}", size(used)), used as f64 / total as f64, Tint::Main.warn_if(is_full(m)))
}

impl Monitor for Disk {
    fn id(&self) -> &'static str { "disk" }
    fn name(&self) -> &'static str { "Disk" }
    fn processes(&self) -> &'static ProcessList { &DISK }

    fn items(&self) -> &'static [Item] {
        &[Item { id: "disk", name: "Free space", widest: "888G" }, Item { id: "disk_io", name: "Read and write", widest: "W 888M" }]
    }

    fn chip(&self, item: &str, m: &Metrics) -> Chip {
        match item {
            "disk_io" => Chip::pair(format!("R {}", short(m.disk_read)), format!("W {}", short(m.disk_write))),
            _ => Chip::new("DISK", short(m.disk_free)).warn_if(is_full(m)),
        }
    }

    fn row(&self, m: &Metrics) -> Row {
        Row {
            values: vec![free(m)],
            note: space(m).map(|(used, total)| Fact::new("Used", format!("{} of {} used", size(used), size(total)))),
            visual: Visual::Meter(Meter {
                parts: vec![used_part(m)],
                ends: [format!("Read {}", rate(m.disk_read)), format!("Write {}", rate(m.disk_write))],
            }),
        }
    }

    fn detail(&self, m: &Metrics) -> Detail {
        Detail {
            value: free(m),
            facts: vec![Fact::new("Read", rate(m.disk_read)), Fact::new("Write", rate(m.disk_write))],
            meter: Some(Meter {
                parts: vec![used_part(m), Part::new(format!("Free {}", size(m.disk_free.unwrap_or(0))), 0.0, Tint::Empty)],
                ends: Default::default(),
            }),
            chart: Some(Chart::Pair(
                ("Read", |m| m.disk_read.unwrap_or(0) as f64),
                ("Write", |m| m.disk_write.unwrap_or(0) as f64),
            )),
            cores: vec![],
        }
    }
}
