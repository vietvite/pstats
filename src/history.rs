//! The samples of the last minute.
use std::collections::VecDeque;
use std::time::{Duration, Instant};

use macmon::Metrics;

pub const WINDOW: Duration = Duration::from_secs(60);

#[derive(Default)]
pub struct History {
    /// Stands in until the first sample.
    empty: Metrics,
    samples: VecDeque<(Instant, Metrics)>,
}

impl History {
    pub fn push(&mut self, at: Instant, m: Metrics) {
        self.samples.push_back((at, m));
        // Keep one older sample so the line reaches the left edge.
        while self.samples.get(1).is_some_and(|(t, _)| at - *t > WINDOW) {
            self.samples.pop_front();
        }
    }

    pub fn latest(&self) -> &Metrics {
        self.samples.back().map_or(&self.empty, |(_, m)| m)
    }

    /// Each sample with its place in the window, from 0 a minute ago to 1 now.
    pub fn points(&self, now: Instant) -> Vec<(f64, &Metrics)> {
        self.samples.iter().map(|(t, m)| {
            let age = now.saturating_duration_since(*t).as_secs_f64() / WINDOW.as_secs_f64();
            ((1.0 - age).max(0.0), m)
        }).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_one_minute_and_reaches_the_left_edge() {
        let (start, mut h) = (Instant::now(), History::default());
        for i in 0..100 {
            h.push(start + Duration::from_secs(i), Metrics { gpu_power: i as f32, ..Default::default() });
        }
        let points = h.points(start + Duration::from_secs(99));
        assert_eq!((points.len(), points[0].0, points[1].0, points[61].0), (62, 0.0, 0.0, 1.0));
        assert_eq!(h.latest().gpu_power, 99.0);
    }
}
