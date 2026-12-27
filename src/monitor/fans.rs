use macmon::Metrics;

use super::*;
use crate::format::*;
use crate::processes::POWER;

pub struct Fans;

/// The fastest fan's speed and top speed.
fn fastest(m: &Metrics) -> Option<(u32, Option<u32>)> {
    m.fans.iter().max_by_key(|f| f.rpm).map(|f| (f.rpm, f.max_rpm.filter(|&x| x > 0)))
}

fn speed(m: &Metrics) -> String {
    match fastest(m) {
        None => MISSING.into(),
        Some((0, _)) => "Off".into(),
        Some((rpm, _)) => format!("{} rpm", thousands(rpm)),
    }
}

fn share(m: &Metrics) -> f64 {
    match fastest(m) {
        Some((rpm, Some(max))) => (rpm as f64 / max as f64).min(1.0),
        _ => 0.0,
    }
}

impl Monitor for Fans {
    fn id(&self) -> &'static str { "fan" }
    fn name(&self) -> &'static str { "Fans" }
    fn processes(&self) -> &'static ProcessList { &POWER }

    fn items(&self) -> &'static [Item] {
        &[Item { id: "fan", name: "Speed", widest: "8.8K" }]
    }

    fn chip(&self, _: &str, m: &Metrics) -> Chip {
        Chip::new("FAN", match fastest(m) {
            Some((rpm, _)) if rpm > 0 => format!("{:.1}K", rpm as f64 / 1e3),
            _ => speed(m),
        })
    }

    fn row(&self, m: &Metrics) -> Row {
        let running = m.fans.iter().filter(|f| f.rpm > 0).count();
        let note = match (m.fans.len(), running) {
            (0, _) => "Not available".into(),
            (_, 0) => "Fans stopped".into(),
            (all, n) => format!("{n} of {all} running"),
        };
        let top = fastest(m).and_then(|f| f.1);
        Row {
            values: vec![speed(m)],
            note: Some(Fact::new("State", note)),
            visual: Visual::Meter(Meter {
                parts: vec![Part::new("Speed".into(), share(m), Tint::Main)],
                ends: top.map_or(Default::default(), |max| ["0".into(), format!("{} rpm", thousands(max))]),
            }),
        }
    }

    fn detail(&self, m: &Metrics) -> Detail {
        let about = match fastest(m) {
            Some((0, _)) => "Fans start when the Mac gets warm".into(),
            Some((_, Some(_))) => format!("{} of full speed", percent(share(m))),
            _ => "Full speed unknown".into(),
        };
        let heat = |label, t| Fact::new(label, celsius(t)).warn_if(is_hot(t));
        Detail {
            value: speed(m),
            facts: vec![heat("CPU", m.temp.cpu_temp_avg), heat("GPU", m.temp.gpu_temp_avg)],
            meter: Some(Meter { parts: vec![Part::new(about, share(m), Tint::Main)], ends: Default::default() }),
            chart: None,
            cores: vec![],
        }
    }
}
