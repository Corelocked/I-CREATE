use std::time::{Duration, Instant};

const WINDOW: usize = 240;

/// Frame intervals and CPU cost while continuously drawing. Idle gaps are not frames.
pub struct FrameStats {
    refresh: Duration,
    last: Option<Instant>,
    intervals: Vec<Duration>,
    cpu: Vec<Duration>,
    window: Option<usize>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Summary {
    pub frames: usize,
    pub fps: f64,
    pub p50_ms: f64,
    pub p99_ms: f64,
    pub max_ms: f64,
    pub cpu_p99_ms: f64,
    /// Refreshes that went by without a new frame.
    pub missed: u64,
}

impl FrameStats {
    /// Keeps the most recent frames.
    pub fn rolling(refresh_hz: f64) -> Self {
        Self::new(refresh_hz, Some(WINDOW))
    }

    /// Keeps every frame.
    pub fn full(refresh_hz: f64) -> Self {
        Self::new(refresh_hz, None)
    }

    fn new(refresh_hz: f64, window: Option<usize>) -> Self {
        Self {
            refresh: Duration::from_secs_f64(1.0 / refresh_hz),
            last: None,
            intervals: Vec::new(),
            cpu: Vec::new(),
            window,
        }
    }

    pub fn refresh_hz(&self) -> f64 {
        1.0 / self.refresh.as_secs_f64()
    }

    pub fn record(&mut self, at: Instant, cpu: Duration) {
        if let Some(last) = self.last.replace(at) {
            if self.window.is_some_and(|w| self.intervals.len() >= w) {
                self.intervals.remove(0);
                self.cpu.remove(0);
            }
            self.intervals.push(at - last);
            self.cpu.push(cpu);
        }
    }

    /// Call when drawing pauses, so the pause is not counted as one slow frame.
    pub fn pause(&mut self) {
        self.last = None;
    }

    pub fn summary(&self) -> Summary {
        if self.intervals.is_empty() {
            return Summary::default();
        }
        let ms = |d: Duration| d.as_secs_f64() * 1e3;
        let sorted = |v: &[Duration]| {
            let mut v = v.to_vec();
            v.sort_unstable();
            v
        };
        let (intervals, cpu) = (sorted(&self.intervals), sorted(&self.cpu));
        let at = |v: &[Duration], q: f64| ms(v[((v.len() - 1) as f64 * q).round() as usize]);
        let total: Duration = intervals.iter().sum();
        Summary {
            frames: intervals.len(),
            fps: intervals.len() as f64 / total.as_secs_f64(),
            p50_ms: at(&intervals, 0.5),
            p99_ms: at(&intervals, 0.99),
            max_ms: at(&intervals, 1.0),
            cpu_p99_ms: at(&cpu, 0.99),
            missed: intervals
                .iter()
                .map(|i| (i.as_secs_f64() / self.refresh.as_secs_f64()).round() as u64)
                .map(|refreshes| refreshes.saturating_sub(1))
                .sum(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_missed_refreshes_but_not_pauses() {
        let mut stats = FrameStats::full(100.0);
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        for ms in [0, 10, 20, 50, 60] {
            stats.record(at(ms), Duration::from_millis(1));
        }
        stats.pause();
        for ms in [5000, 5010] {
            stats.record(at(ms), Duration::from_millis(1));
        }
        let s = stats.summary();
        assert_eq!(s.frames, 5);
        assert_eq!(s.missed, 2);
        assert_eq!(s.max_ms, 30.0);
    }

    #[test]
    fn rolling_window_is_bounded() {
        let mut stats = FrameStats::rolling(100.0);
        let start = Instant::now();
        for i in 0..1000 {
            stats.record(start + Duration::from_millis(i * 10), Duration::ZERO);
        }
        assert_eq!(stats.summary().frames, WINDOW);
    }
}
