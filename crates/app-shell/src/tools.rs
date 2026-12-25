//! What the tools besides brush and eraser do, apart from the pixels.

mod shaping;

pub use shaping::Handles;

use crate::OwnBrush;
use brush_engine::{Brush, Dab, SmearKind, Stroke, StrokePoint};
use core_engine::{CanvasSize, Distortion, TextBlock, ViewTransform};
use glam::{Affine2, Vec2, vec2};
use gpu_renderer::Mark;
use std::f32::consts::{FRAC_PI_2, FRAC_PI_4, TAU};

/// How near a handle has to be, in points.
const REACH: f32 = 24.0;
/// How far the handle for turning is from the frame, in points.
const TURN_DISTANCE: f32 = 36.0;
const HANDLE: f32 = 11.0;
/// Turning stops at the straight and diagonal angles this near, in radians.
const SNAP: f32 = 0.05;
const ACCENT: [f32; 4] = [0.94, 0.59, 0.37, 1.0];
const DARK: [f32; 4] = [0.1, 0.1, 0.12, 1.0];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ToolMode {
    #[default]
    Paint,
    Erase,
    /// Drag paint along.
    Smudge,
    Blur,
    /// Move paint as if it were liquid.
    Liquify,
    /// Change the colours of a layer, or of what is selected of it.
    Adjust,
    Pick,
    /// Draw around something to select it.
    Lasso,
    /// Select a rectangle.
    Box,
    /// Select an area of one colour.
    Wand,
    /// Fill an area of one colour.
    Fill,
    /// Draw around something to fill it.
    LassoFill,
    /// Fill with colours that change along a line.
    Gradient,
    /// Move, scale and turn the paint of a layer, or what is selected of it.
    Move,
    Line,
    Rectangle,
    Ellipse,
    /// Choose which part of the plane the canvas is.
    Crop,
    /// Write something, or change what is written.
    Text,
}

impl ToolMode {
    /// All others paint with the brush that is chosen.
    pub fn own_brush(self) -> Option<OwnBrush> {
        match self {
            Self::Erase => Some(OwnBrush::Eraser),
            Self::Smudge => Some(OwnBrush::Smudge),
            Self::Blur => Some(OwnBrush::Blur),
            Self::Liquify => Some(OwnBrush::Liquify),
            _ => None,
        }
    }

    /// The same, but only if the user can choose which one that is.
    pub fn chosen_brush(self) -> Option<OwnBrush> {
        self.own_brush().filter(|own| *own != OwnBrush::Liquify)
    }

    pub fn smears(self) -> Option<SmearKind> {
        match self {
            Self::Smudge => Some(SmearKind::Smudge),
            Self::Blur => Some(SmearKind::Blur),
            _ => None,
        }
    }

    pub fn selects(self) -> bool {
        matches!(self, Self::Lasso | Self::Box | Self::Wand)
    }

    /// Drawn with the brush, from one corner to the other.
    pub fn is_shape(self) -> bool {
        matches!(self, Self::Line | Self::Rectangle | Self::Ellipse)
    }
}

/// What can be done with the selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionOp {
    All,
    Nothing,
    Invert,
    Fill,
    Erase,
    /// To a layer of its own.
    Copy,
    Cut,
}

/// A circle, to show the reach of a tool.
pub(crate) fn ring(at: Vec2, radius: f32, width: f32) -> Vec<Mark> {
    let points: Vec<_> = (0..=48)
        .map(|i| at + Vec2::from_angle(i as f32 / 48.0 * TAU) * radius)
        .collect();
    striped(&points, width)
}

/// Paint that is being moved: the box around it, and where that is now.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    lo: Vec2,
    hi: Vec2,
    offset: Vec2,
    angle: f32,
    /// Negative if mirrored.
    scale: Vec2,
    /// What offset and scale were at first.
    home: (Vec2, Vec2),
    handles: Handles,
    /// If it is distorted: how, where the box around it was from -1 to 1.
    shape: Option<Distortion>,
    /// Of the frame around all of that, in the same way: its middle, and how far it goes to
    /// each side.
    middle: Vec2,
    reach: Vec2,
}

/// Where the frame around moving paint was grabbed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Grip {
    Move,
    /// A corner or the middle of a side, each coordinate being -1, 0 or 1.
    Handle(Vec2),
    Turn,
    /// One of the four corners on its own, or together with the one after it.
    Corner(usize),
    Side(usize),
    /// Of the grid over all of it.
    Point(usize),
}

/// Where handles can be seen and grabbed, in pixels of the screen.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Reachable {
    /// On the screen at all.
    pub screen: [Vec2; 2],
    /// Where no tools are, either.
    pub free: [Vec2; 2],
    pub pixels_per_point: f32,
}

/// Which side of the frame the handle for turning is at, and whether it is inside of it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TurnSpot {
    side: Vec2,
    inside: bool,
}

const HANDLES: [Vec2; 8] = [
    vec2(-1.0, -1.0),
    vec2(1.0, -1.0),
    vec2(1.0, 1.0),
    vec2(-1.0, 1.0),
    vec2(0.0, -1.0),
    vec2(1.0, 0.0),
    vec2(0.0, 1.0),
    vec2(-1.0, 0.0),
];

impl Placement {
    pub fn new([lo, hi]: [Vec2; 2]) -> Self {
        Self {
            lo,
            hi,
            offset: Vec2::ZERO,
            angle: 0.0,
            scale: Vec2::ONE,
            home: (Vec2::ZERO, Vec2::ONE),
            handles: Handles::Move,
            shape: None,
            middle: Vec2::ZERO,
            reach: Vec2::ONE,
        }
    }

    /// A picture of this size in the middle of the canvas, made smaller if it does not fit.
    /// `reduced` is how many times larger it was, which it can be again if there is room.
    pub fn fitted(size: Vec2, reduced: f32, canvas: CanvasSize) -> Self {
        let room = vec2(canvas.width as f32, canvas.height as f32);
        let scale = (room / size).min_element().min(reduced);
        let mut offset = (room - size) * 0.5;
        if scale == 1.0 {
            // Exactly on the pixels of the canvas.
            offset = offset.round();
        }
        let scale = Vec2::splat(scale);
        Self {
            offset,
            scale,
            home: (offset, scale),
            ..Self::new([Vec2::ZERO, size])
        }
    }

    /// A picture of this size with its corner on this pixel of the canvas.
    pub(crate) fn at(size: Vec2, corner: glam::IVec2) -> Self {
        Self {
            offset: corner.as_vec2(),
            ..Self::new([Vec2::ZERO, size])
        }
    }

    /// Of a text, from its own coordinates.
    pub(crate) fn around(text: &TextBlock) -> Self {
        let [lo, hi] = text.frame();
        let middle = (lo + hi) * 0.5;
        let offset = text.place().transform_point2(middle) - middle;
        Self {
            offset,
            angle: text.angle,
            scale: text.stretch,
            home: (offset, text.stretch),
            ..Self::new([lo, hi])
        }
    }

    fn half(&self) -> Vec2 {
        (self.hi - self.lo) * 0.5
    }

    fn center(&self) -> Vec2 {
        (self.lo + self.hi) * 0.5 + self.offset
    }

    /// A position in the frame, whose corners are at -1 and 1, on the canvas.
    fn point(&self, at: Vec2) -> Vec2 {
        let at = self.middle + at * self.reach;
        self.center() + Vec2::from_angle(self.angle).rotate(at * self.half() * self.scale)
    }

    /// From where the paint was to where it is, as long as it is not distorted.
    pub fn change(&self) -> Affine2 {
        // Exactly nothing, or whole pixels, while it is only moved.
        if self.angle == 0.0 && self.scale == Vec2::ONE {
            return Affine2::from_translation(self.offset);
        }
        Affine2::from_scale_angle_translation(self.scale, self.angle, self.center())
            * Affine2::from_translation(self.offset - self.center())
    }

    pub fn flip(&mut self, vertical: bool) {
        let middle = self.point(Vec2::ZERO);
        // Mirroring what is turned to the left turns it to the right.
        self.angle = -self.angle;
        if vertical {
            self.scale.y = -self.scale.y;
        } else {
            self.scale.x = -self.scale.x;
        }
        self.offset += middle - self.point(Vec2::ZERO);
    }

    pub fn turn(&mut self) {
        let middle = self.point(Vec2::ZERO);
        self.angle += FRAC_PI_2;
        self.offset += middle - self.point(Vec2::ZERO);
    }

    /// On the canvas.
    fn turn_handle(&self, view: &ViewTransform, spot: TurnSpot, pixels_per_point: f32) -> Vec2 {
        let side = view.to_screen(self.point(spot.side));
        let way = (side - view.to_screen(self.point(Vec2::ZERO))).normalize_or(spot.side);
        let way = if spot.inside { -way } else { way };
        view.to_canvas(side + way * TURN_DISTANCE * pixels_per_point)
    }

    /// Above the frame, or if that is off the screen, where it can be reached.
    pub(crate) fn turn_spot(&self, view: &ViewTransform, reachable: &Reachable) -> TurnSpot {
        let scale = reachable.pixels_per_point;
        let spot = |side, inside| TurnSpot { side, inside };
        let sides = [
            vec2(0.0, -1.0),
            vec2(1.0, 0.0),
            vec2(-1.0, 0.0),
            vec2(0.0, 1.0),
        ];
        let at = |spot| view.to_screen(self.turn_handle(view, spot, scale));
        let within = |p: Vec2, [lo, hi]: [Vec2; 2]| {
            // A finger needs all of the room around it.
            let edge = Vec2::splat(REACH * scale);
            p.cmpge(lo + edge).all() && p.cmple(hi - edge).all()
        };
        // Those for scaling must not be under it, nor the middle, which it turns around.
        let clear = |p: Vec2| {
            HANDLES.into_iter().chain([Vec2::ZERO]).all(|other| {
                view.to_screen(self.point(other)).distance(p) > (TURN_DISTANCE - 1.0) * scale
            })
        };
        let above = spot(sides[0], false);
        if within(at(above), reachable.screen) {
            return above;
        }
        let all = [false, true].map(|inside| sides.map(|side| spot(side, inside)));
        [reachable.free, reachable.screen]
            .into_iter()
            .flat_map(|area| all.as_flattened().iter().map(move |spot| (*spot, area)))
            .find(|(spot, area)| within(at(*spot), *area) && clear(at(*spot)))
            .map_or(above, |(spot, _)| spot)
    }

    /// `pos` is on the screen.
    pub(crate) fn grip(&self, view: &ViewTransform, pos: Vec2, reachable: &Reachable) -> Grip {
        let pixels_per_point = reachable.pixels_per_point;
        if self.handles != Handles::Move {
            return self.shape_grip(view, pos, pixels_per_point);
        }
        let reach = REACH * pixels_per_point;
        let near = |p: Vec2| view.to_screen(p).distance(pos);
        let spot = self.turn_spot(view, reachable);
        if near(self.turn_handle(view, spot, pixels_per_point)) < reach {
            return Grip::Turn;
        }
        let back = Vec2::from_angle(-self.angle).rotate(view.to_canvas(pos) - self.center());
        let inside = back / (self.half() * self.scale);
        let inside = ((inside - self.middle) / self.reach).abs();
        // Small things have to be movable too, though the handles nearly cover them.
        if inside.max_element() < 0.6 {
            return Grip::Move;
        }
        HANDLES
            .into_iter()
            .map(|at| (at, near(self.point(at))))
            .filter(|(_, distance)| *distance < reach)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map_or(Grip::Move, |(at, _)| Grip::Handle(at))
    }

    /// Where it is after dragging from one canvas position to another.
    pub(crate) fn dragged(&self, grip: Grip, from: Vec2, to: Vec2) -> Self {
        let mut new = *self;
        match grip {
            Grip::Move => new.offset += (to - from).round(),
            Grip::Corner(_) | Grip::Side(_) | Grip::Point(_) => new.reshape(grip, to - from),
            Grip::Turn => {
                let center = self.point(Vec2::ZERO);
                let (a, b) = (from - center, to - center);
                let angle = self.angle + a.perp_dot(b).atan2(a.dot(b));
                let straight = (angle / FRAC_PI_4).round() * FRAC_PI_4;
                new.angle = if (angle - straight).abs() < SNAP {
                    straight
                } else {
                    angle
                };
                new.offset += center - new.point(Vec2::ZERO);
            }
            Grip::Handle(at) => {
                // The opposite side stays where it is.
                let anchor = self.point(-at);
                let to = to + self.point(at) - from;
                let way = Vec2::from_angle(-self.angle).rotate(to - anchor);
                let full = 2.0 * self.half() * self.reach;
                // No smaller than a pixel, and never through to the other side.
                let least = 1.0 / full.max(Vec2::ONE);
                if at.x != 0.0 && at.y != 0.0 {
                    let diagonal = at * full * self.scale;
                    let factor = way.dot(diagonal) / diagonal.length_squared();
                    let least = (least / self.scale.abs()).max_element().min(1.0);
                    new.scale = self.scale * factor.max(least);
                } else {
                    let grow = |way: f32, at: f32, full: f32, scale: f32, least: f32| {
                        if at == 0.0 {
                            return scale;
                        }
                        (way * at / full * scale.signum()).max(least) * scale.signum()
                    };
                    new.scale = vec2(
                        grow(way.x, at.x, full.x, self.scale.x, least.x),
                        grow(way.y, at.y, full.y, self.scale.y, least.y),
                    );
                }
                new.offset += anchor - new.point(-at);
            }
        }
        new
    }

    /// One that can be seen on everything.
    pub(crate) fn line(from: Vec2, to: Vec2, pixels_per_point: f32) -> [Mark; 2] {
        [(3.5, DARK), (1.5, ACCENT)].map(|(width, color)| Mark {
            from,
            to,
            width: width * pixels_per_point,
            color: Some(color),
        })
    }

    /// `turning` is where the handle for that is held, if it is.
    pub(crate) fn marks(
        &self,
        view: &ViewTransform,
        reachable: &Reachable,
        turning: Option<TurnSpot>,
    ) -> Vec<Mark> {
        let pixels_per_point = reachable.pixels_per_point;
        if self.handles != Handles::Move {
            return self.shape_marks(pixels_per_point);
        }
        let mut marks = match self.shape {
            Some(_) => self.shape_marks(pixels_per_point),
            None => Vec::new(),
        };
        let mut line = |from, to| marks.extend(Self::line(from, to, pixels_per_point));
        for i in 0..4 {
            line(self.point(HANDLES[i]), self.point(HANDLES[(i + 1) % 4]));
        }
        let spot = turning.unwrap_or_else(|| self.turn_spot(view, reachable));
        let turn = self.turn_handle(view, spot, pixels_per_point);
        line(self.point(spot.side), turn);
        for at in HANDLES.map(|at| self.point(at)).into_iter().chain([turn]) {
            for (width, color) in [(HANDLE + 3.0, DARK), (HANDLE, ACCENT)] {
                // A line without a length is a square.
                marks.push(Mark {
                    from: at,
                    to: at,
                    width: width * pixels_per_point,
                    color: Some(color),
                });
            }
        }
        marks
    }
}

/// Striped lines from each point to the next.
pub(crate) fn striped(points: &[Vec2], width: f32) -> Vec<Mark> {
    let mark = |pair: &[Vec2]| Mark {
        from: pair[0],
        to: pair[1],
        width,
        color: None,
    };
    points.windows(2).map(mark).collect()
}

/// A line, rectangle or ellipse between two corners, as the brush would draw it with an even
/// hand.
pub(crate) fn shape_dabs(
    tool: ToolMode,
    brush: &Brush,
    seed: u64,
    from: Vec2,
    to: Vec2,
) -> Vec<Dab> {
    let mut brush = brush.clone();
    brush.stabilizer = 0.0;
    let mut dabs = Vec::new();
    let mut time = 0.0;
    let mut draw = |points: &[Vec2]| {
        let mut stroke = Stroke::new(brush.clone(), seed);
        let mut last = points[0];
        for &pos in points {
            // At the speed of a calm hand.
            time += pos.distance(last) as f64 / 1500.0;
            last = pos;
            let point = StrokePoint {
                pos,
                pressure: 1.0,
                tilt: 0.0,
                azimuth: 0.0,
                time,
                speed: 0.0,
            };
            stroke.push(point, &mut dabs);
        }
        stroke.finish(&mut dabs);
    };
    let straight = |a: Vec2, b: Vec2| -> Vec<Vec2> {
        let steps = (a.distance(b) / 24.0).ceil().clamp(1.0, 400.0);
        (0..=steps as u32)
            .map(|i| a.lerp(b, i as f32 / steps))
            .collect()
    };
    match tool {
        ToolMode::Rectangle => {
            // Side by side, because the brush would round the corners.
            let corners = [from, vec2(to.x, from.y), to, vec2(from.x, to.y), from];
            for side in corners.windows(2) {
                if side[0] != side[1] {
                    draw(&straight(side[0], side[1]));
                }
            }
        }
        ToolMode::Ellipse => {
            let (center, radii) = ((from + to) * 0.5, (to - from).abs() * 0.5);
            let steps = (radii.max_element() * TAU / 16.0).ceil().clamp(24.0, 400.0);
            let points: Vec<_> = (0..=steps as u32)
                .map(|i| {
                    let angle = i as f32 / steps * TAU - FRAC_PI_2;
                    center + Vec2::from_angle(angle) * radii
                })
                .collect();
            draw(&points);
        }
        _ => draw(&straight(from, to)),
    }
    dabs
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A screen on which nothing is off the edge.
    pub(in crate::tools) const EVERYWHERE: Reachable = Reachable {
        screen: [Vec2::splat(-1e6), Vec2::splat(1e6)],
        free: [Vec2::splat(-1e6), Vec2::splat(1e6)],
        pixels_per_point: 1.0,
    };

    fn placement() -> Placement {
        Placement::new([vec2(100.0, 100.0), vec2(300.0, 200.0)])
    }

    fn close(a: Vec2, b: Vec2) {
        assert!(a.distance(b) < 0.01, "{a} is not {b}");
    }

    #[test]
    fn handles_follow_the_pointer_and_the_other_side_stays() {
        let mut start = placement();
        start.offset = vec2(40.0, -10.0);
        for (angle, mirrored) in [(0.0, false), (0.7, false), (2.0, true)] {
            start.angle = angle;
            start.scale = vec2(if mirrored { -1.5 } else { 1.5 }, 0.8);
            for at in HANDLES {
                let anchor = start.point(-at);
                // Outwards by half of what there is.
                let to = start.point(at) + (start.point(at) - anchor) * 0.5;
                let new = start.dragged(Grip::Handle(at), start.point(at), to);
                close(new.point(at), to);
                close(new.point(-at), anchor);
                close(
                    new.change().transform_point2(start.lo),
                    new.point(-Vec2::ONE),
                );
                // Through to the other side is as far as it gets.
                let through = anchor * 3.0 - start.point(at) * 2.0;
                let new = start.dragged(Grip::Handle(at), start.point(at), through);
                let size = new.scale.abs() * 2.0 * new.half();
                assert!(size.min_element() >= 0.99, "{size}");
                assert_eq!(new.scale.signum(), start.scale.signum());
            }
        }
    }

    #[test]
    fn turning_snaps_and_mirroring_keeps_the_place() {
        let start = placement();
        let center = start.center();
        let to = |angle: f32| center + Vec2::from_angle(angle) * 100.0;
        let turned = |angle| start.dragged(Grip::Turn, to(0.0), to(angle)).angle;
        assert_eq!(turned(FRAC_PI_2 + 0.03), FRAC_PI_2);
        assert!((turned(1.0) - 1.0).abs() < 1e-4);
        let mut p = start.dragged(Grip::Turn, to(0.0), to(1.0));
        let corner = p.point(-Vec2::ONE);
        p.flip(false);
        close(
            p.point(-Vec2::ONE),
            vec2(2.0 * center.x - corner.x, corner.y),
        );
        p.flip(false);
        close(p.point(-Vec2::ONE), corner);
        assert_eq!(start.change(), Affine2::IDENTITY);
    }

    #[test]
    fn pictures_start_in_the_middle_and_only_get_smaller() {
        let canvas = CanvasSize::new(1000, 500);
        for (size, reduced, scale, corner) in [
            (vec2(301.0, 100.0), 1.0, 1.0, vec2(350.0, 200.0)),
            (vec2(4000.0, 1000.0), 1.0, 0.25, vec2(0.0, 125.0)),
            (vec2(1000.0, 5000.0), 3.0, 0.1, vec2(450.0, 0.0)),
            // Larger than the canvas in its file, but not in memory.
            (vec2(500.0, 125.0), 4.0, 2.0, vec2(0.0, 125.0)),
        ] {
            let p = Placement::fitted(size, reduced, canvas);
            assert_eq!(p.scale, Vec2::splat(scale));
            close(p.change().transform_point2(Vec2::ZERO), corner);
            close(p.change().transform_point2(size), corner + size * scale);
        }
    }

    const IDENTITY: ViewTransform = ViewTransform {
        pan: Vec2::ZERO,
        zoom: 1.0,
        rotation: 0.0,
        mirrored: false,
    };

    #[test]
    fn small_things_can_be_moved_and_large_ones_scaled() {
        let view = IDENTITY;
        let large = placement();
        assert_eq!(
            large.grip(&view, vec2(200.0, 150.0), &EVERYWHERE),
            Grip::Move
        );
        let corner = Grip::Handle(vec2(1.0, 1.0));
        assert_eq!(large.grip(&view, vec2(305.0, 206.0), &EVERYWHERE), corner);
        assert_eq!(
            large.grip(&view, vec2(200.0, 64.0), &EVERYWHERE),
            Grip::Turn
        );
        assert_eq!(
            large.grip(&view, vec2(600.0, 600.0), &EVERYWHERE),
            Grip::Move
        );
        let small = Placement::new([vec2(100.0, 100.0), vec2(116.0, 116.0)]);
        assert_eq!(
            small.grip(&view, vec2(108.0, 108.0), &EVERYWHERE),
            Grip::Move
        );
        assert_eq!(small.grip(&view, vec2(120.0, 120.0), &EVERYWHERE), corner);
    }

    #[test]
    fn the_handle_for_turning_is_never_on_another_one() {
        let screen = [Vec2::ZERO, vec2(1280.0, 800.0)];
        for scale in [1.0, 2.0] {
            let reachable = Reachable {
                screen: screen.map(|p| p * scale),
                free: [vec2(96.0, 96.0) * scale, vec2(1184.0, 650.0) * scale],
                pixels_per_point: scale,
            };
            // All of the screen, all of its height, its width, and next to its edges.
            for [lo, hi] in [
                [vec2(0.0, 0.0), vec2(1280.0, 800.0)],
                [vec2(210.0, 32.0), vec2(1156.0, 768.0)],
                [vec2(210.0, -20.0), vec2(1156.0, 820.0)],
                [vec2(20.0, 30.0), vec2(1260.0, 700.0)],
                [vec2(1200.0, 10.0), vec2(1270.0, 90.0)],
                [vec2(500.0, 2.0), vec2(530.0, 12.0)],
            ] {
                for (zoom, mirrored) in [(1.0, false), (0.4, false), (3.0, true)] {
                    let mut view = ViewTransform {
                        pan: Vec2::ZERO,
                        zoom: zoom * scale,
                        rotation: 0.0,
                        mirrored,
                    };
                    view.pan = -view.to_screen(Vec2::ZERO);
                    let sides = [lo, hi].map(|p| view.to_canvas(p * scale));
                    let p = Placement::new([sides[0].min(sides[1]), sides[0].max(sides[1])]);
                    let spot = p.turn_spot(&view, &reachable);
                    let at = view.to_screen(p.turn_handle(&view, spot, scale));
                    let edge = Vec2::splat(REACH * scale);
                    assert!(at.cmpge(edge).all(), "{lo} {at}");
                    assert!(at.cmple(reachable.screen[1] - edge).all(), "{lo} {at}");
                    assert_eq!(p.grip(&view, at, &reachable), Grip::Turn);
                    for other in HANDLES {
                        let pos = view.to_screen(p.point(other));
                        assert_ne!(p.grip(&view, pos, &reachable), Grip::Turn, "{lo} {other}");
                    }
                }
            }
        }
        // Where there is room, it is above.
        let above = placement().turn_spot(&IDENTITY, &EVERYWHERE);
        assert!(above.side == vec2(0.0, -1.0) && !above.inside);
    }

    #[test]
    fn shapes_reach_from_corner_to_corner() {
        let brush = Brush::presets().remove(0);
        for tool in [ToolMode::Line, ToolMode::Rectangle, ToolMode::Ellipse] {
            let dabs = shape_dabs(tool, &brush, 1, vec2(300.0, 50.0), vec2(20.0, 250.0));
            let lo = dabs.iter().map(|d| d.pos).reduce(Vec2::min).unwrap();
            let hi = dabs.iter().map(|d| d.pos).reduce(Vec2::max).unwrap();
            assert!(lo.distance(vec2(20.0, 50.0)) < 4.0, "{tool:?} {lo}");
            assert!(hi.distance(vec2(300.0, 250.0)) < 4.0, "{tool:?} {hi}");
        }
    }
}
