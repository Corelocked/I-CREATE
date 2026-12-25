//! Pulling what is being moved out of shape: in perspective by its corners, or like cloth.

use super::{ACCENT, DARK, Grip, HANDLE, Placement, REACH};
use core_engine::{Change, Distortion, ViewTransform};
use glam::{Affine2, Vec2, vec2};
use gpu_renderer::Mark;

/// Handles cannot be dragged further than this from the corner of the canvas, in its pixels.
const FARTHEST: f32 = 50_000.0;

/// What the handles around moving paint do.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Handles {
    /// Move, scale and turn all of it.
    #[default]
    Move,
    /// Each corner on its own, as if it was a picture on a wall.
    Distort,
    /// Points all over it, as if it was cloth.
    Warp,
}

impl Placement {
    pub fn handles(&self) -> Handles {
        self.handles
    }

    /// What was done with the others stays.
    pub fn set_handles(&mut self, handles: Handles) {
        self.handles = handles;
    }

    /// Whether there is anything to reset.
    pub fn is_changed(&self) -> bool {
        (self.offset, self.scale) != self.home || self.angle != 0.0 || self.shape.is_some()
    }

    /// As it was at first, but with the same handles.
    pub fn reset(&mut self) {
        let mut new = Self::new([self.lo, self.hi]);
        (new.offset, new.scale) = self.home;
        (new.home, new.handles) = (self.home, self.handles);
        *self = new;
    }

    /// From where the paint was to where it is, and what shape it has.
    pub fn placed(&self) -> Change {
        match &self.shape {
            None => self.change().into(),
            Some(shape) => Change::Distorted(shape.moved(self.frame())),
        }
    }

    /// From the frame, whose corners are at -1 and 1 before it is distorted, to the canvas.
    fn frame(&self) -> Affine2 {
        Affine2::from_scale_angle_translation(self.half() * self.scale, self.angle, self.center())
    }

    /// How it lies on the canvas.
    fn lies(&self) -> Distortion {
        self.shape.unwrap_or_else(straight).moved(self.frame())
    }

    fn set_shape(&mut self, shape: Distortion) {
        let steps = 12;
        let places = (0..=steps).flat_map(|y| (0..=steps).map(move |x| vec2(x as f32, y as f32)));
        let points = places.map(|p| shape.at(p / steps as f32));
        let (lo, hi) = points.fold((Vec2::MAX, Vec2::MIN), |(lo, hi), p| (lo.min(p), hi.max(p)));
        self.middle = (lo + hi) * 0.5;
        // It may have been pulled together to nothing.
        self.reach = ((hi - lo) * 0.5).max(Vec2::splat(1e-3));
        self.shape = Some(shape);
    }

    /// Where the handles are on the canvas, unless they are for moving.
    fn shape_handles(&self) -> Vec<(Grip, Vec2)> {
        let lies = self.lies();
        match self.handles {
            Handles::Move => Vec::new(),
            Handles::Distort => {
                let corners = Distortion::CORNERS;
                let corner = |i: usize| (Grip::Corner(i), lies.at(corners[i]));
                let side = |i: usize| {
                    let place = lies.middle(corners[i], corners[(i + 1) % 4]);
                    (Grip::Side(i), lies.at(place))
                };
                (0..4).map(corner).chain((0..4).map(side)).collect()
            }
            Handles::Warp => (0..Distortion::POINTS)
                .map(|i| (Grip::Point(i), lies.at(Distortion::place(i))))
                .collect(),
        }
    }

    /// `pos` is on the screen.
    pub(super) fn shape_grip(
        &self,
        view: &ViewTransform,
        pos: Vec2,
        pixels_per_point: f32,
    ) -> Grip {
        let mut reach = REACH * pixels_per_point;
        let edge: Vec<_> = (self.edge().iter())
            .map(|p| view.to_screen(*p) - pos)
            .collect();
        let sides = edge.iter().zip(edge.iter().cycle().skip(1));
        let crossed = |(a, b): &(&Vec2, &Vec2)| {
            (a.y > 0.0) != (b.y > 0.0) && (a.x + (b.x - a.x) * a.y / (a.y - b.y)) > 0.0
        };
        if sides.filter(crossed).count() % 2 == 1 {
            // Small things have to be movable too, though the handles nearly cover them.
            // Added up in pieces, as those of a twisted one may lie on different sides.
            let lies = self.lies();
            let at = |x: usize, y: usize| {
                view.to_screen(lies.at(Distortion::place(y * Distortion::SIDE + x)))
            };
            let piece = |i: usize| {
                let (x, y) = (i % 3, i / 3);
                area(&[at(x, y), at(x + 1, y), at(x + 1, y + 1), at(x, y + 1)]).abs()
            };
            let area: f32 = (0..9).map(piece).sum();
            let across = if self.handles == Handles::Warp {
                3.0
            } else {
                2.0
            };
            reach = reach.min(area.sqrt() / across * 0.3);
        }
        self.shape_handles()
            .into_iter()
            .map(|(grip, at)| (grip, view.to_screen(at).distance(pos)))
            .filter(|(_, distance)| *distance < reach)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map_or(Grip::Move, |(grip, _)| grip)
    }

    /// Its shape after dragging a corner, a side or a point this far.
    pub(super) fn reshape(&mut self, grip: Grip, by: Vec2) {
        let lies = self.lies();
        let within = |p: Vec2| (p + by).clamp(Vec2::splat(-FARTHEST), Vec2::splat(FARTHEST)) - p;
        let back = self.frame().inverse();
        let mut shape = self.shape.unwrap_or_else(straight);
        let moved = match grip {
            Grip::Corner(i) => [i, i],
            Grip::Side(i) => [i, (i + 1) % 4],
            Grip::Point(i) => {
                shape.pull(
                    i,
                    back.transform_vector2(within(lies.at(Distortion::place(i)))),
                );
                return self.set_shape(shape);
            }
            _ => return,
        };
        let by = back.transform_vector2(within(lies.corners()[moved[0]]));
        let start = shape.corners();
        // How much of the canvas it takes, counted in the frame.
        let pixel = back.matrix2.determinant().abs();
        let least = area(&start).abs().min(pixel);
        // Never through to the other side, or so thin that nothing is left of it.
        let after = |part: f32| {
            let mut corners = start;
            for i in moved {
                corners[i] = start[i] + by * part;
            }
            let fits = area(&corners) * area(&start).signum() >= least;
            shape.with_corners(corners).filter(|_| fits)
        };
        let mut best = after(1.0);
        if best.is_none() {
            // As far as it gets.
            let (mut near, mut far) = (0.0, 1.0);
            for _ in 0..20 {
                let half = (near + far) * 0.5;
                if let Some(shape) = after(half) {
                    (near, best) = (half, Some(shape));
                } else {
                    far = half;
                }
            }
        }
        if let Some(shape) = best {
            self.set_shape(shape);
        }
    }

    /// Around it, on the canvas.
    fn edge(&self) -> Vec<Vec2> {
        let lies = self.lies();
        let corners = Distortion::CORNERS;
        let sides = (0..4).map(|i| line(&lies, corners[i], corners[(i + 1) % 4]));
        sides
            .flat_map(|mut side| {
                side.pop();
                side
            })
            .collect()
    }

    /// The shape it has, and the handles for that.
    pub(super) fn shape_marks(&self, pixels_per_point: f32) -> Vec<Mark> {
        let lies = self.lies();
        let mut marks = Vec::new();
        if self.handles != Handles::Move {
            for i in [1.0, 2.0] {
                let at = i / 3.0;
                for (from, to) in [
                    (vec2(at, 0.0), vec2(at, 1.0)),
                    (vec2(0.0, at), vec2(1.0, at)),
                ] {
                    marks.extend(outlined(&line(&lies, from, to), 1.0, pixels_per_point));
                }
            }
        }
        let mut edge = self.edge();
        edge.push(edge[0]);
        marks.extend(outlined(&edge, 1.5, pixels_per_point));
        for (grip, at) in self.shape_handles() {
            let inner = matches!(grip, Grip::Point(5 | 6 | 9 | 10));
            let size = if inner { HANDLE - 2.0 } else { HANDLE };
            marks.extend(outlined(&[at, at], size, pixels_per_point));
        }
        marks
    }
}

/// Not distorted at all, in the frame.
fn straight() -> Distortion {
    Distortion::new(Distortion::CORNERS.map(|c| c * 2.0 - 1.0)).expect("it is a square")
}

fn area(corners: &[Vec2; 4]) -> f32 {
    (corners[2] - corners[0]).perp_dot(corners[3] - corners[1]) * 0.5
}

/// Points on the canvas along a straight line on the picture, close enough to look smooth.
fn line(lies: &Distortion, from: Vec2, to: Vec2) -> Vec<Vec2> {
    let steps = if lies.is_pulled() { 36 } else { 1 };
    (0..=steps)
        .map(|i| lies.at(from.lerp(to, i as f32 / steps as f32)))
        .collect()
}

/// A line that can be seen on any colour. One without a length is a square.
fn outlined(points: &[Vec2], width: f32, pixels_per_point: f32) -> Vec<Mark> {
    let around = if points[0] == points[1] { 3.0 } else { 2.0 };
    // All of the dark one first, or it would cover the ends of the pieces before.
    [(width + around, DARK), (width, ACCENT)]
        .into_iter()
        .flat_map(|(width, color)| {
            points.windows(2).map(move |pair| Mark {
                from: pair[0],
                to: pair[1],
                width: width * pixels_per_point,
                color: Some(color),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::tests::EVERYWHERE;
    use super::*;

    const VIEW: ViewTransform = ViewTransform {
        pan: Vec2::ZERO,
        zoom: 1.0,
        rotation: 0.0,
        mirrored: false,
    };

    fn placement(handles: Handles) -> Placement {
        let mut p = Placement::new([vec2(100.0, 100.0), vec2(400.0, 300.0)]);
        p.set_handles(handles);
        p
    }

    fn close(a: Vec2, b: Vec2) {
        assert!(a.distance(b) < 0.05, "{a} is not {b}");
    }

    fn drag(p: &Placement, from: Vec2, to: Vec2) -> Placement {
        p.dragged(p.grip(&VIEW, from, &EVERYWHERE), from, to)
    }

    #[test]
    fn corners_and_sides_follow_the_pointer() {
        for (angle, scale) in [(0.0, vec2(1.0, 1.0)), (0.6, vec2(-1.3, 0.8))] {
            let mut p = placement(Handles::Distort);
            (p.angle, p.scale) = (angle, scale);
            let start = p.lies().corners();
            for i in 0..4 {
                // A little beside it, so that it must not jump.
                let press = start[i] + vec2(6.0, -5.0);
                let new = drag(&p, press, press + vec2(31.0, 17.0));
                for (j, corner) in new.lies().corners().into_iter().enumerate() {
                    let by = if i == j { vec2(31.0, 17.0) } else { Vec2::ZERO };
                    close(corner, start[j] + by);
                }
                let middle = (start[i] + start[(i + 1) % 4]) * 0.5;
                let new = drag(&p, middle, middle + vec2(-9.0, 20.0));
                for (j, corner) in new.lies().corners().into_iter().enumerate() {
                    let by = if j == i || j == (i + 1) % 4 {
                        vec2(-9.0, 20.0)
                    } else {
                        Vec2::ZERO
                    };
                    close(corner, start[j] + by);
                }
            }
        }
        assert_eq!(
            placement(Handles::Distort).placed(),
            Affine2::IDENTITY.into()
        );
    }

    #[test]
    fn it_stays_something_that_can_be_shown() {
        let p = placement(Handles::Distort);
        for to in [
            vec2(390.0, 290.0),
            vec2(5000.0, 5000.0),
            vec2(250.0, 200.0),
            vec2(-1e30, 7.0),
        ] {
            let mut new = drag(&p, vec2(100.0, 100.0), to);
            for _ in 0..3 {
                assert!(new.placed().is_possible());
                assert!(
                    new.lies()
                        .corners()
                        .iter()
                        .all(|c| c.abs().max_element() <= FARTHEST)
                );
                assert!(area(&new.lies().corners()) >= 0.9, "{to}");
                // And can be dragged on from there, to the other side of the opposite one.
                let grip = Grip::Side(0);
                new = new.dragged(grip, Vec2::ZERO, vec2(0.0, 900.0));
            }
            // Back to where it was.
            new = new.dragged(Grip::Side(0), Vec2::ZERO, vec2(0.0, -900.0));
            assert!(area(&new.lies().corners()) > 100.0);
        }
        // As far as it gets, the corner is on the way to the pointer.
        let new = drag(&p, vec2(100.0, 100.0), vec2(400.0, 300.0));
        let corner = new.lies().corners()[0];
        let way = (corner - 100.0) / vec2(300.0, 200.0);
        assert!(
            (way.x - way.y).abs() < 1e-3 && (0.3..0.5).contains(&way.x),
            "{way}"
        );
    }

    #[test]
    fn points_follow_the_pointer_and_the_inside_moves_all() {
        let mut p = placement(Handles::Warp);
        for i in 0..Distortion::POINTS {
            let at = p.lies().at(Distortion::place(i));
            assert_eq!(p.grip(&VIEW, at + 4.0, &EVERYWHERE), Grip::Point(i));
            let new = drag(&p, at + 4.0, at + vec2(24.0, -11.0));
            close(new.lies().at(Distortion::place(i)), at + vec2(20.0, -15.0));
            let other = (i + 7) % Distortion::POINTS;
            let before = p.lies().at(Distortion::place(other));
            close(new.lies().at(Distortion::place(other)), before);
            if i % 5 == 0 {
                p = new;
            }
        }
        let new = drag(&p, vec2(150.0, 230.0), vec2(170.0, 220.0));
        close(
            new.lies().at(Vec2::ONE),
            p.lies().at(Vec2::ONE) + vec2(20.0, -10.0),
        );
        // Points on top of each other are no trouble.
        let mut p = placement(Handles::Warp);
        for i in 0..Distortion::POINTS {
            let at = p.lies().at(Distortion::place(i));
            p = p.dragged(Grip::Point(i), at, vec2(200.0, 200.0));
        }
        assert!(p.placed().is_possible());
        p.set_handles(Handles::Move);
        for grip in [Grip::Handle(Vec2::ONE), Grip::Handle(Vec2::X), Grip::Turn] {
            let new = p.dragged(grip, vec2(200.0, 200.0), vec2(260.0, 210.0));
            assert!(new.placed().is_possible(), "{grip:?}");
        }
    }

    #[test]
    fn other_handles_keep_what_was_done() {
        let mut p = placement(Handles::Move);
        p = p.dragged(Grip::Turn, vec2(500.0, 200.0), vec2(500.0, 330.0));
        let places = [vec2(0.0, 0.0), vec2(0.7, 0.2), vec2(1.0, 0.6)];
        let look = |p: &Placement| places.map(|place| p.lies().at(place));
        let (before, change) = (look(&p), p.placed());
        p.set_handles(Handles::Distort);
        assert_eq!(p.placed(), change);
        p = p.dragged(Grip::Corner(2), Vec2::ZERO, vec2(-40.0, 30.0));
        assert_ne!(look(&p), before);
        let before = look(&p);
        p.set_handles(Handles::Warp);
        assert_eq!(look(&p), before);
        p = p.dragged(Grip::Point(6), Vec2::ZERO, vec2(25.0, 25.0));
        let pulled = p.lies();
        // Back to the corners: the pulled points come along.
        p.set_handles(Handles::Distort);
        p = p.dragged(Grip::Corner(0), Vec2::ZERO, vec2(-10.0, -10.0));
        close(p.lies().at(Vec2::ZERO), pulled.at(Vec2::ZERO) - 10.0);
        let place = Distortion::place(6);
        let pull = pulled.at(place) - pulled.flat(place);
        close(p.lies().at(place) - p.lies().flat(place), pull);
        // Everything that moving does is for all of it.
        p.set_handles(Handles::Move);
        let (lies, frame) = (p.lies(), p.middle);
        let new = p.dragged(Grip::Move, Vec2::ZERO, vec2(12.0, 5.0));
        close(new.lies().at(place), lies.at(place) + vec2(12.0, 5.0));
        for i in 0..4 {
            let mut new = p;
            match i {
                0 => new.flip(false),
                1 => new.flip(true),
                2 => new.turn(),
                _ => new = p.dragged(Grip::Turn, vec2(900.0, 0.0), vec2(0.0, 900.0)),
            }
            // About the middle of what is seen.
            close(new.point(Vec2::ZERO), p.point(Vec2::ZERO));
            let (a, b) = (lies.at(place), new.lies().at(place));
            let middle = p.point(Vec2::ZERO);
            assert!((a.distance(middle) - b.distance(middle)).abs() < 0.05);
        }
        assert_eq!(p.middle, frame);
        // Scaling keeps the opposite corner.
        let at = Vec2::ONE;
        let to = p.point(at) + (p.point(at) - p.point(-at)) * 0.5;
        let new = p.dragged(Grip::Handle(at), p.point(at), to);
        close(new.point(at), to);
        close(new.point(-at), p.point(-at));
        p.set_handles(Handles::Warp);
        assert!(p.is_changed());
        p.reset();
        assert!(!p.is_changed() && p.handles() == Handles::Warp);
        assert_eq!(p.placed(), Affine2::IDENTITY.into());
    }

    #[test]
    fn a_picture_goes_back_to_where_it_was_put() {
        let canvas = core_engine::CanvasSize::new(1000, 500);
        let start = Placement::fitted(vec2(4000.0, 1000.0), 1.0, canvas);
        assert!(!start.is_changed());
        let mut p = start;
        p.set_handles(Handles::Distort);
        p = p.dragged(Grip::Corner(1), Vec2::ZERO, vec2(-70.0, 30.0));
        p.flip(true);
        p.reset();
        assert_eq!(p.placed(), start.placed());
    }

    #[test]
    fn handles_can_be_grabbed_in_any_view_and_small_things_moved() {
        let turned = ViewTransform {
            pan: vec2(700.0, 90.0),
            zoom: 0.8,
            rotation: 0.7,
            mirrored: true,
        };
        for handles in [Handles::Distort, Handles::Warp] {
            let mut p = placement(handles);
            p = p.dragged(Grip::Corner(3), Vec2::ZERO, vec2(-30.0, 80.0));
            for (grip, at) in p.shape_handles() {
                let press = turned.to_screen(at) + vec2(5.0, 5.0);
                assert_eq!(p.grip(&turned, press, &EVERYWHERE), grip);
            }
            let mut small = Placement::new([vec2(100.0, 100.0), vec2(120.0, 120.0)]);
            small.set_handles(handles);
            // Between the points, or on the middle of it.
            assert_eq!(
                small.grip(&VIEW, vec2(110.0, 110.0), &EVERYWHERE),
                Grip::Move
            );
            assert_ne!(
                small.grip(&VIEW, vec2(126.0, 126.0), &EVERYWHERE),
                Grip::Move
            );
            assert_eq!(
                small.grip(&VIEW, vec2(200.0, 200.0), &EVERYWHERE),
                Grip::Move
            );
            let marks = p.shape_marks(2.0);
            assert!(marks.len() < 1000 && marks.iter().all(|m| m.from.is_finite()));
        }
    }

    #[test]
    fn corners_never_jump_back_at_the_limit() {
        let mut seed = 7u32;
        let mut random = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1 << 24) as f32
        };
        for _ in 0..4000 {
            let mut p = placement(Handles::Distort);
            p.angle = random() * 6.0;
            p.scale = vec2(random() * 3.0 + 0.1, random() * 3.0 - 3.2);
            p.offset = vec2(random(), random()) * 3000.0;
            let start = p.lies().corners();
            let grip = if random() < 0.5 {
                Grip::Corner(0)
            } else {
                Grip::Side(0)
            };
            let by = (start[2] - start[0]) * (0.7 + random());
            let new = p.dragged(grip, Vec2::ZERO, by);
            let moved = new.lies().corners()[0].distance(start[0]);
            assert!(moved > by.length() * 0.2, "{grip:?} {by}: {moved}");
        }
    }

    #[test]
    fn points_of_a_twisted_shape_can_be_grabbed() {
        let mut p = placement(Handles::Warp);
        // Turned over more and more to the right, so that the edge crosses itself.
        for i in 0..Distortion::POINTS {
            let place = Distortion::place(i);
            let by = vec2(0.0, (1.0 - 2.0 * place.y) * place.x * 200.0);
            p = p.dragged(Grip::Point(i), Vec2::ZERO, by);
        }
        for i in 0..Distortion::POINTS {
            let at = p.lies().at(Distortion::place(i));
            assert_ne!(p.grip(&VIEW, at + 3.0, &EVERYWHERE), Grip::Move, "{i}");
        }
    }
}
