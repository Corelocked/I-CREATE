//! What to do if the screen has no room for another picture, again and again.

use std::time::{Duration, Instant};

/// A healthy screen never takes anywhere near this long.
const PATIENCE: Duration = Duration::from_secs(3);

/// Since when nothing could be shown, if that is so, and how much was tried against it.
#[derive(Default)]
pub(super) struct Stuck(Option<(Instant, u32)>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Remedy {
    Wait,
    /// Set up the surface again. Nobody notices.
    Configure,
    /// Get a new one from the platform.
    Renew,
}

impl Stuck {
    /// There was no room once more. While the GPU is `busy`, that is the likely reason.
    pub fn missed(&mut self, now: Instant, busy: bool) -> Remedy {
        let (since, tried) = self.0.get_or_insert((now, 0));
        // Twice as long each time: what did not help once hardly helps soon after, and a new
        // surface is black at first.
        let due = PATIENCE * (1 << (*tried).min(20));
        if busy || now.saturating_duration_since(*since) < due {
            return Remedy::Wait;
        }
        *tried += 1;
        match *tried {
            1 => Remedy::Configure,
            _ => Remedy::Renew,
        }
    }

    /// How long to wait for news before trying again. Some drivers say no right away,
    /// and others keep a core busy until they do.
    pub fn pause(&self) -> Duration {
        match self.0 {
            None | Some((_, 0)) => Duration::from_millis(16),
            Some((_, tried)) => Duration::from_millis(125 << tried.min(5)),
        }
    }

    pub fn is_over(&mut self) {
        self.0 = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_screen_that_stays_stuck_gets_help_less_and_less_often() {
        let start = Instant::now();
        let mut stuck = Stuck::default();
        let mut helped = Vec::new();
        // As if every attempt took a second.
        for second in 0..100 {
            let remedy = stuck.missed(start + Duration::from_secs(second), false);
            if remedy != Remedy::Wait {
                helped.push((second, remedy));
            }
        }
        let renewed = [6, 12, 24, 48, 96].map(|second| (second, Remedy::Renew));
        assert_eq!(helped[0], (3, Remedy::Configure));
        assert_eq!(helped[1..], renewed);
        assert_eq!(stuck.pause(), Duration::from_secs(4));

        // Once something was shown, it starts from the beginning.
        stuck.is_over();
        let later = start + Duration::from_secs(200);
        assert_eq!(stuck.missed(later, false), Remedy::Wait);
        assert_eq!(stuck.pause(), Duration::from_millis(16));
    }

    #[test]
    fn a_busy_gpu_is_left_alone() {
        let start = Instant::now();
        let mut stuck = Stuck::default();
        for second in 0..60 {
            let now = start + Duration::from_secs(second);
            assert_eq!(stuck.missed(now, true), Remedy::Wait);
        }
        let now = start + Duration::from_secs(60);
        assert_eq!(stuck.missed(now, false), Remedy::Configure);
    }
}
