use macmon::Metrics;

use super::*;
use crate::format::*;
use crate::processes::POWER;

pub struct Battery;

fn charge(m: &Metrics) -> String {
    m.battery_percent.map_or(MISSING.into(), |p| format!("{p}%"))
}

fn watts(m: &Metrics) -> Option<f32> {
    (m.sys_power > 0.0).then_some(m.sys_power)
}

fn power(m: &Metrics) -> String {
    watts(m).map_or(MISSING.into(), |w| format!("{w:.0} W"))
}

fn is_low(m: &Metrics) -> bool {
    m.battery_plugged == Some(false) && m.battery_percent.is_some_and(|p| p <= 15)
}

fn state(m: &Metrics) -> Fact {
    let text = match (m.battery_charging, m.battery_plugged) {
        (Some(true), _) => "Charging",
        (_, Some(true)) => "Plugged in",
        (_, Some(false)) => "On battery",
        _ => "No battery",
    };
    Fact::new("State", text.into()).warn_if(is_low(m))
}

fn meter(m: &Metrics, ends: [String; 2]) -> Meter {
    let share = (f64::from(m.battery_percent.unwrap_or(0)) / 100.0).min(1.0);
    Meter { parts: vec![Part::new(format!("Charge {}", charge(m)), share, Tint::Main.warn_if(is_low(m)))], ends }
}

impl Monitor for Battery {
    fn id(&self) -> &'static str { "power" }
    fn name(&self) -> &'static str { "Battery and power" }
    fn processes(&self) -> &'static ProcessList { &POWER }

    fn items(&self) -> &'static [Item] {
        &[Item { id: "battery", name: "Battery", widest: "100%" }, Item { id: "power", name: "Watts", widest: "188W" }]
    }

    fn chip(&self, item: &str, m: &Metrics) -> Chip {
        match item {
            "power" => Chip::new("PWR", watts(m).map_or(MISSING.into(), |w| format!("{w:.0}W"))),
            _ => Chip::new("BAT", charge(m)).warn_if(is_low(m)),
        }
    }

    fn row(&self, m: &Metrics) -> Row {
        Row {
            values: vec![charge(m)],
            note: Some(state(m)),
            visual: Visual::Meter(meter(m, ["Mac is using".into(), power(m)])),
        }
    }

    fn detail(&self, m: &Metrics) -> Detail {
        let mut facts = vec![state(m), Fact::new("Mac is using", power(m))];
        facts.extend(m.battery_cycles.map(|c| Fact::new("Cycles", c.to_string())));
        Detail { value: charge(m), facts, meter: Some(meter(m, Default::default())), chart: None, cores: vec![] }
    }
}
