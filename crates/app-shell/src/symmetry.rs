use brush_engine::Dab;
use core_engine::CanvasSize;
use glam::{Affine2, Mat2, Vec2, vec2};
use std::f32::consts::{FRAC_PI_2, TAU};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SymmetryKind {
    #[default]
    Off,
    LeftRight,
    UpDown,
    /// Both at once.
    Four,
    /// Around a point, like a snowflake.
    Around,
}

/// Repeats everything that is drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Symmetry {
    pub kind: SymmetryKind,
    /// How often, when going around.
    pub count: u32,
    /// Whether every other one of these is mirrored.
    pub mirrored: bool,
    /// On the canvas.
    pub center: Vec2,
}

impl Symmetry {
    pub const COUNTS: std::ops::RangeInclusive<u32> = 2..=12;

    /// Off, but ready for the middle of the canvas.
    pub fn new(canvas: CanvasSize) -> Self {
        Self {
            kind: SymmetryKind::Off,
            count: 6,
            mirrored: true,
            center: middle(canvas),
        }
    }

    pub fn is_on(&self) -> bool {
        self.kind != SymmetryKind::Off
    }

    /// From what is drawn to each of its copies.
    fn copies(&self) -> Vec<Affine2> {
        let around = |matrix: Mat2| {
            let center = self.center;
            Affine2::from_mat2_translation(matrix, center - matrix * center)
        };
        let scale = |x, y| around(Mat2::from_diagonal(vec2(x, y)));
        match self.kind {
            SymmetryKind::Off => Vec::new(),
            SymmetryKind::LeftRight => vec![scale(-1.0, 1.0)],
            SymmetryKind::UpDown => vec![scale(1.0, -1.0)],
            SymmetryKind::Four => vec![scale(-1.0, 1.0), scale(1.0, -1.0), scale(-1.0, -1.0)],
            SymmetryKind::Around => {
                let turned = |i| around(Mat2::from_angle(i as f32 * self.step()));
                let mut copies: Vec<_> = (1..self.count).map(turned).collect();
                if self.mirrored {
                    copies.extend((0..self.count).map(|i| turned(i) * scale(-1.0, 1.0)));
                }
                copies
            }
        }
    }

    fn step(&self) -> f32 {
        TAU / self.count.max(1) as f32
    }

    /// The dabs with all their copies.
    pub fn repeat(&self, dabs: Vec<Dab>) -> Vec<Dab> {
        let copies = self.copies();
        if copies.is_empty() {
            return dabs;
        }
        // Each dab next to its copies, as all of them happen at the same time.
        dabs.iter()
            .flat_map(|dab| {
                let moved = copies.iter().zip(1..).map(|(copy, number)| Dab {
                    // Each of them picks up paint where it is.
                    copy: number,
                    ..dab.moved(copy)
                });
                std::iter::once(*dab).chain(moved)
            })
            .collect()
    }

    /// The same for a line.
    pub fn repeat_line(&self, line: Vec<Vec2>) -> Vec<Vec<Vec2>> {
        let moved = |copy: &Affine2| line.iter().map(|p| copy.transform_point2(*p)).collect();
        let mut lines: Vec<_> = self.copies().iter().map(moved).collect();
        lines.insert(0, line);
        lines
    }

    /// Lines to show where the copies meet, from edge to edge of the canvas.
    pub fn guides(&self, canvas: CanvasSize) -> Vec<[Vec2; 2]> {
        let size = vec2(canvas.width as f32, canvas.height as f32);
        let ray = |angle: f32| {
            let way = Vec2::from_angle(angle);
            let reach = |from: f32, way: f32, size: f32| match way {
                w if w > 1e-4 => (size - from) / w,
                w if w < -1e-4 => -from / w,
                _ => f32::INFINITY,
            };
            let x = reach(self.center.x, way.x, size.x);
            let y = reach(self.center.y, way.y, size.y);
            [self.center, self.center + way * x.min(y).max(0.0)]
        };
        // Cropping can leave the middle outside.
        let inside = self.center.cmpge(Vec2::ZERO).all() && self.center.cmple(size).all();
        let far = self.center.length() + size.length();
        let ray = |angle: f32| {
            if inside {
                return Some(ray(angle));
            }
            clipped(
                self.center,
                self.center + Vec2::from_angle(angle) * far,
                size,
            )
        };
        let rays = |first: f32, step: f32, count: u32| {
            (0..count)
                .filter_map(|i| ray(first + step * i as f32))
                .collect::<Vec<_>>()
        };
        match self.kind {
            SymmetryKind::Off => Vec::new(),
            SymmetryKind::LeftRight => rays(-FRAC_PI_2, TAU / 2.0, 2),
            SymmetryKind::UpDown => rays(0.0, TAU / 2.0, 2),
            SymmetryKind::Four => rays(0.0, FRAC_PI_2, 4),
            // Twice as many lines to mirror at.
            SymmetryKind::Around if self.mirrored => {
                rays(-FRAC_PI_2, self.step() / 2.0, self.count * 2)
            }
            SymmetryKind::Around => rays(-FRAC_PI_2, self.step(), self.count),
        }
    }
}

/// The part of a line that is inside of a box from zero to `size`.
pub(crate) fn clipped(from: Vec2, to: Vec2, size: Vec2) -> Option<[Vec2; 2]> {
    let way = to - from;
    let (mut start, mut end) = (0.0f32, 1.0f32);
    for (from, way, size) in [(from.x, way.x, size.x), (from.y, way.y, size.y)] {
        if way.abs() < 1e-4 {
            if !(0.0..=size).contains(&from) {
                return None;
            }
            continue;
        }
        let (a, b) = (-from / way, (size - from) / way);
        start = start.max(a.min(b));
        end = end.min(a.max(b));
    }
    (start < end).then(|| [from + way * start, from + way * end])
}

pub(crate) fn middle(canvas: CanvasSize) -> Vec2 {
    vec2(canvas.width as f32, canvas.height as f32) * 0.5
}

#[cfg(test)]
mod tests {
    use super::*;

    const CANVAS: CanvasSize = CanvasSize {
        width: 400,
        height: 200,
    };

    fn positions(symmetry: Symmetry, at: Vec2) -> Vec<Vec2> {
        let dab = Dab {
            pos: at,
            radii: Vec2::ONE,
            ..Dab::default()
        };
        let dabs = symmetry.repeat(vec![dab]);
        // Each picks up paint on its own.
        assert!(dabs.iter().map(|d| d.copy).eq(0..dabs.len() as u32));
        dabs.iter().map(|d| d.pos.round()).collect()
    }

    #[test]
    fn copies_are_where_they_belong() {
        let with = |kind| Symmetry {
            kind,
            ..Symmetry::new(CANVAS)
        };
        let at = vec2(150.0, 70.0);
        assert_eq!(positions(with(SymmetryKind::Off), at), [at]);
        let left_right = positions(with(SymmetryKind::LeftRight), at);
        assert_eq!(left_right, [at, vec2(250.0, 70.0)]);
        let up_down = positions(with(SymmetryKind::UpDown), at);
        assert_eq!(up_down, [at, vec2(150.0, 130.0)]);
        assert_eq!(positions(with(SymmetryKind::Four), at).len(), 4);
        let turned = Symmetry {
            count: 4,
            mirrored: false,
            center: vec2(100.0, 100.0),
            ..with(SymmetryKind::Around)
        };
        assert_eq!(
            positions(turned, vec2(100.0, 50.0)),
            [
                vec2(100.0, 50.0),
                vec2(150.0, 100.0),
                vec2(100.0, 150.0),
                vec2(50.0, 100.0)
            ]
        );
        // Every line is a mirror: what is on it meets its own copies.
        let flake = with(SymmetryKind::Around);
        assert_eq!(positions(flake, at).len(), 12);
        for [center, end] in flake.guides(CANVAS) {
            let mut all = positions(flake, center.lerp(end, 0.5));
            all.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
            all.dedup_by(|a, b| a.distance(*b) < 2.0);
            assert_eq!(all.len(), 6);
        }
    }

    #[test]
    fn guides_end_at_the_edges() {
        let mut symmetry = Symmetry::new(CANVAS);
        assert!(symmetry.guides(CANVAS).is_empty());
        symmetry.kind = SymmetryKind::Four;
        symmetry.center = vec2(50.0, 150.0);
        let ends: Vec<_> = symmetry.guides(CANVAS).iter().map(|g| g[1]).collect();
        for (end, expected) in ends.iter().zip([
            vec2(400.0, 150.0),
            vec2(50.0, 200.0),
            vec2(0.0, 150.0),
            vec2(50.0, 0.0),
        ]) {
            assert!(end.distance(expected) < 0.1, "{end}");
        }
    }

    #[test]
    fn guides_stay_inside_if_the_middle_is_outside() {
        let mut symmetry = Symmetry::new(CANVAS);
        symmetry.kind = SymmetryKind::Four;
        symmetry.center = vec2(-50.0, 150.0);
        let guides = symmetry.guides(CANVAS);
        assert_eq!(guides.len(), 1);
        let [from, to] = guides[0];
        assert!(from.distance(vec2(0.0, 150.0)) < 0.1, "{from}");
        assert!(to.distance(vec2(400.0, 150.0)) < 0.1, "{to}");
        symmetry.center = vec2(-50.0, -1.0);
        assert!(symmetry.guides(CANVAS).is_empty());
    }
}
