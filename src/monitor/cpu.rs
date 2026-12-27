use macmon::Metrics;

use super::*;
use crate::format::*;
use crate::processes::CPU;

pub struct Cpu;

fn usage(m: &Metrics) -> f64 {
    m.cpu_active_ratio.into()
}

impl Monitor for Cpu {
    fn id(&self) -> &'static str { "cpu" }
    fn name(&self) -> &'static str { "CPU" }
    fn processes(&self) -> &'static ProcessList { &CPU }

    fn items(&self) -> &'static [Item] {
        &[Item { id: "cpu", name: "Usage", widest: "100%" }, Item { id: "cpu_temp", name: "Temperature", widest: "100°" }]
    }

    fn chip(&self, item: &str, m: &Metrics) -> Chip {
        let t = m.temp.cpu_temp_avg;
        match item {
            "cpu_temp" => Chip::new("CPU", degrees(t)).warn_if(is_hot(t)),
            _ => Chip::new("CPU", percent(usage(m))),
        }
    }

    fn row(&self, m: &Metrics) -> Row {
        let t = m.temp.cpu_temp_avg;
        Row {
            values: vec![percent(usage(m))],
            note: Some(Fact::new("Temperature", celsius(t)).warn_if(is_hot(t))),
            visual: Visual::Chart(Chart::Percent(usage)),
        }
    }

    fn detail(&self, m: &Metrics) -> Detail {
        let t = m.temp.cpu_temp_avg;
        Detail {
            value: percent(usage(m)),
            facts: vec![
                Fact::new("Temperature", celsius(t)).warn_if(is_hot(t)),
                Fact::new("Power", format!("{:.1} W", m.cpu_power)),
            ],
            meter: None,
            chart: Some(Chart::Percent(usage)),
            cores: m.cpu_tiers.iter().map(|tier| {
                let kind = match tier.label.as_str() { "E" => "efficiency", "P" => "performance", other => other };
                Cores {
                    name: format!("{} {kind} cores", tier.cores.len()),
                    loads: tier.cores.iter().map(|c| f64::from(c.active_ratio).clamp(0.0, 1.0)).collect(),
                }
            }).collect(),
        }
    }
}
