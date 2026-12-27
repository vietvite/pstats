//! How numbers read on screen.

/// Shown when a sensor has no reading, so that it never looks like zero.
pub const MISSING: &str = "–";

/// Decimal units, as macOS shows them: ("2.4", "M") for 2,400,000.
fn scaled(bytes: u64) -> (String, &'static str) {
    let b = bytes as f64;
    let (v, unit) = match b {
        b if b < 999_500.0 => return (format!("{:.0}", b / 1e3), "K"),
        b if b < 999_500_000.0 => (b / 1e6, "M"),
        b if b < 999_500_000_000.0 => (b / 1e9, "G"),
        b => (b / 1e12, "T"),
    };
    (if v < 9.95 { format!("{v:.1}") } else { format!("{v:.0}") }, unit)
}

/// "2.4M", for the menu bar.
pub fn short(bytes: Option<u64>) -> String {
    bytes.map_or(MISSING.into(), |b| { let (v, u) = scaled(b); v + u })
}

/// "88 GB"
pub fn size(bytes: u64) -> String {
    let (v, u) = scaled(bytes);
    format!("{v} {u}B")
}

/// "2.4 MB/s"
pub fn rate(bytes: Option<u64>) -> String {
    bytes.map_or(MISSING.into(), |b| size(b) + "/s")
}

/// Memory counts in units of 1024: "4.1 GB" or "838 MB".
pub fn memory(bytes: f64) -> String {
    let gb = gib(bytes);
    if gb >= 1.0 { format!("{gb:.1} GB") } else { format!("{:.0} MB", gb * 1024.0) }
}

pub fn gib(bytes: f64) -> f64 {
    bytes / (1u64 << 30) as f64
}

/// "12%", from 0.12
pub fn percent(share: f64) -> String {
    format!("{:.0}%", share * 100.0)
}

/// "46 °C"
pub fn celsius(t: Option<f32>) -> String {
    t.map_or(MISSING.into(), |t| format!("{t:.0} °C"))
}

/// "46°", for the menu bar.
pub fn degrees(t: Option<f32>) -> String {
    t.map_or(MISSING.into(), |t| format!("{t:.0}°"))
}

/// "4,300"
pub fn thousands(n: u32) -> String {
    if n < 1000 { n.to_string() } else { format!("{},{:03}", n / 1000, n % 1000) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn units_stay_short() {
        assert_eq!([0, 310_000, 999_499, 999_500, 2_400_000, 9_960_000, 88_000_000_000, 1_200_000_000_000].map(|b| short(Some(b))),
            ["0K", "310K", "999K", "1.0M", "2.4M", "10M", "88G", "1.2T"]);
        assert_eq!([thousands(980), thousands(4300)], ["980", "4,300"]);
    }
}
