use crate::StrokePoint;
use glam::Vec2;

/// Older samples say little about where the pen is going.
const WINDOW: f64 = 0.040;
const MIN_SAMPLES: usize = 4;

/// Where the pen will be `ahead` seconds after its last sample.
///
/// Fits position over time with a parabola. Returns `None` when there is too little motion to
/// say anything useful. `points` are oldest first.
pub fn predict(points: &[StrokePoint], ahead: f64) -> Option<StrokePoint> {
    let last = points.last()?;
    let start = points.partition_point(|p| p.time < last.time - WINDOW);
    let recent = &points[start..];
    if recent.len() < MIN_SAMPLES || ahead <= 0.0 {
        return None;
    }
    let span = last.time - recent[0].time;
    if span < 0.004 {
        return None;
    }

    // Least squares for p(t) = last + v t + a t^2 with t = 0 at the last sample. Passing
    // exactly through that sample keeps the predicted tail attached to the stroke.
    let (mut t2, mut t3, mut t4) = (0f64, 0f64, 0f64);
    let (mut b1, mut b2) = (Vec2::ZERO, Vec2::ZERO);
    for p in recent {
        // Scaled to 0..1, which keeps the sums well conditioned.
        let t = (p.time - last.time) / span;
        t2 += t * t;
        t3 += t * t * t;
        t4 += t * t * t * t;
        b1 += (p.pos - last.pos) * t as f32;
        b2 += (p.pos - last.pos) * (t * t) as f32;
    }
    let det = (t2 * t4 - t3 * t3) as f32;
    if det < 1e-6 {
        return None;
    }
    let velocity = (b1 * t4 as f32 - b2 * t3 as f32) / det;
    let acceleration = (b2 * t2 as f32 - b1 * t3 as f32) / det;
    let t = (ahead / span) as f32;
    let offset = velocity * t + acceleration * t * t;

    // Noise in the curvature must not fling the tail away: never go further than recent
    // speed allows.
    let travelled: f32 = recent.windows(2).map(|w| w[0].pos.distance(w[1].pos)).sum();
    let offset = offset.clamp_length_max(travelled * t * 1.25);
    (offset.length() > 0.25).then_some(StrokePoint {
        pos: last.pos + offset,
        time: last.time + ahead,
        ..*last
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(path: impl Fn(f32) -> Vec2, until: f64) -> Vec<StrokePoint> {
        // 240 Hz, like an S-Pen.
        (0..=(until * 240.0) as u32)
            .map(|i| i as f64 / 240.0)
            .map(|time| StrokePoint {
                pos: path(time as f32),
                pressure: 0.5,
                tilt: 0.0,
                azimuth: 0.0,
                time,
                speed: 0.0,
            })
            .collect()
    }

    #[test]
    fn steady_motion_is_predicted_exactly() {
        let path = |t: f32| Vec2::new(900.0 * t, -300.0 * t);
        let got = predict(&track(path, 0.2), 0.016).unwrap();
        assert!(got.pos.distance(path(0.216)) < 0.05, "{}", got.pos);
    }

    #[test]
    fn curves_are_followed_far_better_than_by_waiting() {
        let path = |t: f32| Vec2::from_angle(t * 9.0) * 150.0;
        for i in 0..50 {
            let until = 0.1 + i as f64 / 240.0;
            let points = track(path, until);
            let last = points.last().unwrap();
            let truth = path(last.time as f32 + 0.016);
            let error = predict(&points, 0.016).unwrap().pos.distance(truth);
            let lag = last.pos.distance(truth);
            assert!(error < lag * 0.1, "error {error}, lag {lag}");
        }
    }

    #[test]
    fn a_resting_or_barely_started_pen_is_not_predicted() {
        assert!(predict(&track(|_| Vec2::ONE, 0.2), 0.016).is_none());
        assert!(predict(&track(|t| Vec2::splat(t * 900.0), 0.01), 0.016).is_none());
        assert!(predict(&[], 0.016).is_none());
    }

    #[test]
    fn jitter_cannot_fling_the_tail_away() {
        // One pixel of alternating noise on a slow stroke.
        let mut points = track(|t| Vec2::new(60.0 * t, 0.0), 0.2);
        for (i, p) in points.iter_mut().enumerate() {
            p.pos.y += if i % 2 == 0 { 1.0 } else { -1.0 };
        }
        let last = points.last().unwrap().pos;
        let got = predict(&points, 0.016).map_or(last, |p| p.pos);
        assert!(got.distance(last) < 10.0, "{}", got.distance(last));
    }
}
