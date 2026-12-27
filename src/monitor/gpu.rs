use macmon::Metrics;

use super::*;
use crate::format::*;
use crate::processes::GPU;

pub struct Gpu;

fn usage(m: &Metrics) -> f64 {
    m.gpu_active_ratio.into()
}

impl Monitor for Gpu {
    fn id(&self) -> &'static str { "gpu" }
    fn name(&self) -> &'static str { "GPU" }
    fn processes(&self) -> &'static ProcessList { &GPU }

    fn items(&self) -> &'static [Item] {
        &[Item { id: "gpu", name: "Usage", widest: "100%" }, Item { id: "gpu_temp", name: "Temperature", widest: "100°" }]
    }

    fn chip(&self, item: &str, m: &Metrics) -> Chip {
        let t = m.temp.gpu_temp_avg;
        match item {
            "gpu_temp" => Chip::new("GPU", degrees(t)).warn_if(is_hot(t)),
            _ => Chip::new("GPU", percent(usage(m))),
        }
    }

    fn row(&self, m: &Metrics) -> Row {
        let t = m.temp.gpu_temp_avg;
        Row {
            values: vec![percent(usage(m))],
            note: Some(Fact::new("Temperature", celsius(t)).warn_if(is_hot(t))),
            visual: Visual::Chart(Chart::Percent(usage)),
        }
    }

    fn detail(&self, m: &Metrics) -> Detail {
        let t = m.temp.gpu_temp_avg;
        Detail {
            value: percent(usage(m)),
            facts: vec![
                Fact::new("Temperature", celsius(t)).warn_if(is_hot(t)),
                Fact::new("Power", format!("{:.1} W", m.gpu_power)),
            ],
            meter: None,
            chart: Some(Chart::Percent(usage)),
            cores: vec![],
        }
    }
}
