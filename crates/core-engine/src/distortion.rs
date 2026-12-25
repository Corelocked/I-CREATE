//! Pulling something flat out of shape: in perspective by its corners, and like cloth by points
//! all over it.

use glam::{Affine2, Mat3, Vec2, vec2};

/// The nearest corner may be this many times larger than the farthest one. Beyond that, the
/// horizon is close, where nothing can be shown.
const DEEPEST: f32 = 24.0;

/// Where each part of a flat rectangle goes. A place on it is counted from 0 to 1 along both
/// sides, across first.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Distortion {
    /// From there to `(x, y, 1)` times how near that is, which is at most 1.
    perspective: Mat3,
    /// How far points in a grid over it were pulled away from there, row by row. In between,
    /// the pull changes smoothly.
    pulls: [Vec2; Self::POINTS],
}

impl Distortion {
    /// How many points there are along each side.
    pub const SIDE: usize = 4;
    pub const POINTS: usize = Self::SIDE * Self::SIDE;
    /// The corners in the order that [`new`](Self::new) takes them.
    pub const CORNERS: [Vec2; 4] = [Vec2::ZERO, Vec2::X, Vec2::ONE, Vec2::Y];

    /// Stretched between four corners, going around from the first one. `None` if a flat thing
    /// cannot look like that from anywhere, or only from its very edge.
    pub fn new(corners: [Vec2; 4]) -> Option<Self> {
        let turn = |i: usize| {
            let [a, b, c] = [0, 1, 2].map(|j| corners[(i + j + 3) % 4]);
            (b - a).perp_dot(c - b)
        };
        // How near a corner is goes with the size of the triangle at the one across from it.
        let near = [2, 3, 0, 1].map(turn);
        let (least, most) = near.iter().fold((f32::MAX, 0f32), |(l, m), n| {
            (l.min(n.abs()), m.max(n.abs()))
        });
        let one_way = near.iter().all(|n| *n > 0.0) || near.iter().all(|n| *n < 0.0);
        // Neither is true if anything is not a number.
        if !one_way || !most.is_finite() || least * DEEPEST < most {
            return None;
        }
        let [w0, w1, _, w3] = near.map(|n| n.abs() / most);
        let lifted = |p: Vec2, w: f32| p.extend(1.0) * w;
        let first = lifted(corners[0], w0);
        let perspective = Mat3::from_cols(
            lifted(corners[1], w1) - first,
            lifted(corners[3], w3) - first,
            first,
        );
        let pulls = [Vec2::ZERO; Self::POINTS];
        perspective
            .is_finite()
            .then_some(Self { perspective, pulls })
    }

    /// The place of a point, from 0 to 1.
    pub fn place(point: usize) -> Vec2 {
        vec2((point % Self::SIDE) as f32, (point / Self::SIDE) as f32) / (Self::SIDE - 1) as f32
    }

    pub fn is_pulled(&self) -> bool {
        self.pulls != [Vec2::ZERO; Self::POINTS]
    }

    pub fn pulls(&self) -> &[Vec2; Self::POINTS] {
        &self.pulls
    }

    /// Pull one point further.
    pub fn pull(&mut self, point: usize, by: Vec2) {
        self.pulls[point] += by;
    }

    /// The same between other corners. What was pulled away from there still is.
    pub fn with_corners(&self, corners: [Vec2; 4]) -> Option<Self> {
        Some(Self {
            pulls: self.pulls,
            ..Self::new(corners)?
        })
    }

    /// Where a place would be if no points had been pulled.
    pub fn flat(&self, place: Vec2) -> Vec2 {
        let p = self.perspective * place.extend(1.0);
        p.truncate() / p.z
    }

    pub fn corners(&self) -> [Vec2; 4] {
        Self::CORNERS.map(|c| self.flat(c))
    }

    /// Where a place is now.
    pub fn at(&self, place: Vec2) -> Vec2 {
        let mut p = self.flat(place);
        if self.is_pulled() {
            let (across, down) = (shares(place.x), shares(place.y));
            for (i, pull) in self.pulls.iter().enumerate() {
                p += *pull * across[i % Self::SIDE] * down[i / Self::SIDE];
            }
        }
        p
    }

    /// How near a place is: above 0, and at most 1.
    pub fn nearness(&self, place: Vec2) -> f32 {
        self.perspective.row(2).dot(place.extend(1.0))
    }

    /// The place that looks as if it was in the middle between two others.
    pub fn middle(&self, a: Vec2, b: Vec2) -> Vec2 {
        let (near_a, near_b) = (self.nearness(a), self.nearness(b));
        a.lerp(b, near_a / (near_a + near_b))
    }

    /// Moved, scaled and turned as a whole.
    pub fn moved(&self, by: Affine2) -> Self {
        Self {
            perspective: Mat3::from(by) * self.perspective,
            pulls: self.pulls.map(|p| by.transform_vector2(p)),
        }
    }

    pub fn is_finite(&self) -> bool {
        self.perspective.is_finite() && self.pulls.iter().all(|p| p.is_finite())
    }
}

/// How much each of the points along a side has to say about a place: a Catmull-Rom spline that
/// goes on straight at both ends.
fn shares(place: f32) -> [f32; Distortion::SIDE] {
    let last = Distortion::SIDE - 2;
    let along = place * (last + 1) as f32;
    let part = (along.max(0.0) as usize).min(last);
    let t = along - part as f32;
    let (t2, t3) = (t * t, t * t * t);
    let four = [
        -0.5 * t3 + t2 - 0.5 * t,
        1.5 * t3 - 2.5 * t2 + 1.0,
        -1.5 * t3 + 2.0 * t2 + 0.5 * t,
        0.5 * t3 - 0.5 * t2,
    ];
    let mut shares = [0.0; Distortion::SIDE];
    for (i, share) in four.into_iter().enumerate() {
        // The first of the four is one before this part.
        match part + i {
            0 => {
                shares[0] += 2.0 * share;
                shares[1] -= share;
            }
            i if i > Distortion::SIDE => {
                shares[last + 1] += 2.0 * share;
                shares[last] -= share;
            }
            i => shares[i - 1] += share,
        }
    }
    shares
}

/// Where something is that was picked up, compared to before.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Change {
    /// Moved, scaled and turned.
    Even(Affine2),
    /// The box around it is somewhere else, and has another shape.
    Distorted(Distortion),
}

impl From<Affine2> for Change {
    fn from(change: Affine2) -> Self {
        Self::Even(change)
    }
}

impl Change {
    /// Whether it can be shown: it has a size, and is somewhere.
    pub fn is_possible(&self) -> bool {
        match self {
            Self::Even(change) => change.is_finite() && change.matrix2.determinant().abs() > 1e-9,
            Self::Distorted(distortion) => distortion.is_finite(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: Vec2, b: Vec2) {
        assert!(a.distance(b) < 0.01, "{a} is not {b}");
    }

    const QUAD: [Vec2; 4] = [
        vec2(10.0, 20.0),
        vec2(300.0, -10.0),
        vec2(260.0, 220.0),
        vec2(60.0, 120.0),
    ];

    #[test]
    fn lines_stay_straight_between_the_corners() {
        let d = Distortion::new(QUAD).unwrap();
        for (corner, place) in d.corners().into_iter().zip(QUAD) {
            close(corner, place);
        }
        // Diagonals meet at the middle, wherever that looks to be.
        let middle = d.at(Vec2::splat(0.5));
        for [a, b] in [[QUAD[0], QUAD[2]], [QUAD[1], QUAD[3]]] {
            let off = (b - a).normalize().perp_dot(middle - a);
            assert!(off.abs() < 0.01, "{off}");
        }
        close(
            d.at(d.middle(Vec2::ZERO, Vec2::X)),
            (QUAD[0] + QUAD[1]) * 0.5,
        );
        for place in Distortion::CORNERS {
            assert!((1.0 / DEEPEST..=1.0).contains(&d.nearness(place)));
        }
        // Mirrored, turned over, and a parallelogram.
        assert!(Distortion::new([QUAD[1], QUAD[0], QUAD[3], QUAD[2]]).is_some());
        let slanted =
            Distortion::new([Vec2::ZERO, vec2(8.0, 1.0), vec2(10.0, 6.0), vec2(2.0, 5.0)]);
        close(slanted.unwrap().at(vec2(0.25, 0.5)), vec2(3.0, 2.75));
    }

    #[test]
    fn what_cannot_be_seen_is_refused() {
        let with = |corner: Vec2| Distortion::new([QUAD[0], QUAD[1], corner, QUAD[3]]);
        assert!(with(QUAD[2]).is_some());
        for corner in [
            // Dented, crossed, on the line between its neighbours, and on one of them.
            vec2(60.0, 60.0),
            vec2(-200.0, -200.0),
            (QUAD[1] + QUAD[3]) * 0.5,
            QUAD[1],
            vec2(f32::NAN, 0.0),
            vec2(f32::INFINITY, 0.0),
        ] {
            assert_eq!(with(corner), None, "{corner}");
        }
        assert_eq!(Distortion::new([Vec2::ZERO; 4]), None);
    }

    #[test]
    fn pulled_points_are_where_they_were_pulled_to() {
        let mut d = Distortion::new(QUAD).unwrap();
        let pull = |i: usize| vec2(i as f32 * 3.0 - 20.0, (i * i % 17) as f32);
        for i in 0..Distortion::POINTS {
            d.pull(i, pull(i));
        }
        for i in 0..Distortion::POINTS {
            let place = Distortion::place(i);
            close(d.at(place), d.flat(place) + pull(i));
        }
        // Without gaps or bends where two parts meet.
        for line in [1.0 / 3.0, 2.0 / 3.0] {
            let at = |x: f32| d.at(vec2(x, 0.4));
            let step = 1e-3;
            let (before, after) = (at(line) - at(line - step), at(line + step) - at(line));
            assert!(before.distance(after) < 0.02, "{before} {after}");
        }
        // As a whole, and to other corners.
        let by = Affine2::from_scale_angle_translation(vec2(-2.0, 0.5), 0.7, vec2(5.0, 9.0));
        let moved = d.moved(by);
        for place in [vec2(0.1, 0.9), vec2(0.5, 0.3), Vec2::ONE] {
            close(moved.at(place), by.transform_point2(d.at(place)));
        }
        let other = d.with_corners([Vec2::ZERO, Vec2::X, Vec2::ONE, Vec2::Y].map(|c| c * 100.0));
        close(other.unwrap().at(Vec2::X), vec2(100.0, 0.0) + pull(3));
    }

    #[test]
    fn pulling_all_points_alike_only_moves() {
        let mut d = Distortion::new(QUAD).unwrap();
        for i in 0..Distortion::POINTS {
            d.pull(i, vec2(7.0, -3.0) + Distortion::place(i) * 30.0);
        }
        for place in [vec2(0.05, 0.6), vec2(0.45, 0.95), vec2(0.8, 0.2)] {
            close(d.at(place), d.flat(place) + vec2(7.0, -3.0) + place * 30.0);
        }
    }
}
