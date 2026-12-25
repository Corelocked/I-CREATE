use glam::{Mat2, Vec2};

/// Less than this is not a direction any more.
const LEAST: f32 = 1e-3;

/// What a stroke is held to, on the canvas.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Track {
    /// Goes on in both directions. `way` has the length one.
    Line { from: Vec2, way: Vec2 },
    /// The unit circle, as `axes` make it.
    Ellipse { center: Vec2, axes: Mat2 },
}

impl Track {
    /// `None` if there is no direction.
    pub fn line(from: Vec2, way: Vec2) -> Option<Self> {
        let clear = way.is_finite() && way.length() > LEAST;
        clear.then(|| Self::Line {
            from,
            way: way.normalize(),
        })
    }

    /// Through a position, in the shape that is given by `axes`. `None` if that is the centre.
    pub fn ellipse(center: Vec2, axes: Mat2, through: Vec2) -> Option<Self> {
        // Only the shape counts, not the size.
        let axes = axes * axes.x_axis.length().max(axes.y_axis.length()).recip();
        if !axes.is_finite() || axes.determinant().abs() < LEAST {
            return None;
        }
        let scale = (axes.inverse() * (through - center)).length();
        let clear = scale.is_finite() && scale > LEAST;
        clear.then_some(Self::Ellipse {
            center,
            axes: axes * scale,
        })
    }

    /// Where on the track something belongs that is near it.
    pub fn place(&self, pos: Vec2) -> Vec2 {
        match *self {
            Self::Line { from, way } => from + way * (pos - from).dot(way),
            Self::Ellipse { center, axes } => {
                let at = axes.inverse() * (pos - center);
                center + axes * at.normalize_or(Vec2::X)
            }
        }
    }

    /// On the way along the track from one place on it to another.
    pub(crate) fn between(&self, from: Vec2, to: Vec2, t: f32) -> Vec2 {
        match *self {
            Self::Line { .. } => from.lerp(to, t),
            Self::Ellipse { center, axes } => {
                let [from, to] = [from, to].map(|p| axes.inverse() * (p - center));
                let turn = from.perp_dot(to).atan2(from.dot(to));
                center + axes * Vec2::from_angle(turn * t).rotate(from)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::vec2;

    #[test]
    fn places_are_on_the_track_and_stay_there() {
        let line = Track::line(vec2(10.0, 20.0), vec2(30.0, 40.0)).unwrap();
        let axes = Mat2::from_cols(vec2(30.0, 10.0), vec2(-4.0, 12.0));
        let start = vec2(150.0, 90.0);
        let ellipse = Track::ellipse(vec2(100.0, 80.0), axes, start).unwrap();
        assert!(ellipse.place(start).distance(start) < 0.01);
        for track in [line, ellipse] {
            for i in 0..40 {
                let pos = Vec2::from_angle(i as f32) * i as f32 * 9.0;
                let there = track.place(pos);
                assert!(there.is_finite());
                assert!(track.place(there).distance(there) < 0.02, "{track:?}");
            }
        }
        assert!(line.place(vec2(13.0, 24.0)).distance(vec2(13.0, 24.0)) < 1e-3);
        // Even where no way is the nearest.
        assert!(ellipse.place(vec2(100.0, 80.0)).is_finite());
    }

    #[test]
    fn nothing_is_held_to_a_point() {
        let at = vec2(5.0, 5.0);
        assert_eq!(Track::line(at, Vec2::ZERO), None);
        assert_eq!(Track::line(at, Vec2::NAN), None);
        assert_eq!(Track::ellipse(at, Mat2::IDENTITY, at), None);
        let flat = Mat2::from_cols(Vec2::X, Vec2::X);
        assert_eq!(Track::ellipse(at, flat, Vec2::ZERO), None);
    }
}
