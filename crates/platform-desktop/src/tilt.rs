//! What systems say about how a pen is held, as the engine wants it.

use glam::Vec2;

/// From the pen's lean along each screen axis, in degrees, to how far and which way it leans.
pub fn tilt_and_azimuth(x: f32, y: f32) -> (f32, f32) {
    // tan(90 deg) is infinite; no real pen gets there.
    let slope = |degrees: f32| degrees.clamp(-89.0, 89.0).to_radians().tan();
    let lean = Vec2::new(slope(x), slope(y));
    (lean.length().atan(), lean.y.atan2(lean.x))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tilt_conversion() {
        let check = |(x, y), (tilt, azimuth): (f32, f32)| {
            let got = tilt_and_azimuth(x, y);
            assert!((got.0.to_degrees() - tilt).abs() < 0.01, "{got:?}");
            assert!((got.1.to_degrees() - azimuth).abs() < 0.01, "{got:?}");
        };
        check((0.0, 0.0), (0.0, 0.0));
        check((40.0, 0.0), (40.0, 0.0));
        check((0.0, -40.0), (40.0, -90.0));
        check((45.0, 45.0), (54.7356, 45.0));
        assert!(tilt_and_azimuth(90.0, -90.0).0.is_finite());
    }
}
