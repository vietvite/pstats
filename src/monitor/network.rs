use macmon::Metrics;

use super::*;
use crate::format::*;
use crate::processes::NETWORK;

pub struct Network;

const CHART: Chart = Chart::Pair(
    ("↑", |m| m.net_out.unwrap_or(0) as f64),
    ("↓", |m| m.net_in.unwrap_or(0) as f64),
);

/// Upload first, download below it, everywhere.
fn values(m: &Metrics) -> [String; 2] {
    [format!("↑ {}", rate(m.net_out)), format!("↓ {}", rate(m.net_in))]
}

impl Monitor for Network {
    fn id(&self) -> &'static str { "net" }
    fn name(&self) -> &'static str { "Network" }
    fn processes(&self) -> &'static ProcessList { &NETWORK }

    fn items(&self) -> &'static [Item] {
        &[Item { id: "net", name: "Up and down", widest: "↓ 888M" }]
    }

    fn chip(&self, _: &str, m: &Metrics) -> Chip {
        Chip::pair(format!("↑ {}", short(m.net_out)), format!("↓ {}", short(m.net_in)))
    }

    fn row(&self, m: &Metrics) -> Row {
        Row { values: values(m).into(), note: None, visual: Visual::Chart(CHART) }
    }

    fn detail(&self, m: &Metrics) -> Detail {
        Detail { value: values(m).join("  "), facts: vec![], meter: None, chart: Some(CHART), cores: vec![] }
    }
}
