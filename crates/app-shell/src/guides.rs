//! Rulers and perspective: lines on top of the canvas, which strokes can be held to.

use crate::symmetry::{clipped, middle};
use brush_engine::Track;
use core_engine::{CanvasSize, ViewTransform};
use glam::{Affine2, Mat2, Vec2, vec2};
use gpu_renderer::Mark;
use serde::{Deserialize, Serialize};
use std::f32::consts::{FRAC_PI_4, PI, TAU};

/// How near a handle has to be, in points.
const REACH: f32 = 32.0;
const HANDLE: f32 = 18.0;
/// Turning stops at the straight and diagonal angles this near, in radians.
const LEVEL: f32 = 0.03;
/// How far from the canvas a point can be, in canvases.
const FAR: f32 = 8.0;
/// Lines of a grid that would be closer on the screen are left out, in points.
const LEAST_GAP: f32 = 9.0;
/// Between two rays around a point.
const RAY_STEP: f32 = PI / 12.0;
/// Ellipses cannot get flatter than this.
const FLATTEST: f32 = 0.02;
const LINE: [f32; 4] = [0.12, 0.45, 0.9, 0.6];
/// Beside each of these, or they could not be seen on a blue sky.
const EDGE: [f32; 4] = [1.0, 1.0, 1.0, 0.3];
const STRONG: [f32; 4] = [0.12, 0.5, 0.95, 0.95];
const DARK: [f32; 4] = [0.08, 0.1, 0.16, 1.0];
const LIGHT: [f32; 4] = [0.45, 0.75, 1.0, 1.0];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum GuideKind {
    #[default]
    Off,
    /// Strokes go in its direction, wherever they are.
    Ruler,
    /// Around a centre.
    Circle,
    /// To or from a point.
    Rays,
    Perspective,
    Grid,
}

/// Lines to draw along. All positions are on the canvas. They belong to the document.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Guides {
    pub kind: GuideKind,
    /// Whether strokes are held to it.
    snap: bool,
    /// The same for the grid, which most only want to look at.
    grid_snap: bool,
    /// How many vanishing points there are.
    pub vanishing: u32,
    /// Triangles instead of squares.
    pub isometric: bool,
    /// Its ends, though it goes on beyond.
    ruler: [Vec2; 2],
    /// The centre, and from there to where its axes end.
    circle: [Vec2; 3],
    rays: Vec2,
    /// The only vanishing point, and which way the horizon goes from there.
    single: [Vec2; 2],
    /// Left and right on the horizon, and above or below.
    several: [Vec2; 3],
    /// Where it starts, and the sides of a square.
    grid: [Vec2; 3],
}

impl Guides {
    pub const VANISHING: std::ops::RangeInclusive<u32> = 1..=3;

    /// Off, but ready for this canvas.
    pub fn new(canvas: CanvasSize) -> Self {
        let center = middle(canvas);
        let least = center.min_element() * 2.0;
        let most = center.max_element() * 2.0;
        let right = Vec2::X * least * 0.3;
        // About twelve squares along the shorter side, whose size is a round number.
        let cell = [1024.0, 512.0, 256.0, 128.0, 64.0, 32.0, 16.0]
            .into_iter()
            .find(|cell| cell * 10.0 <= least)
            .unwrap_or(8.0);
        Self {
            kind: GuideKind::Off,
            snap: true,
            grid_snap: false,
            vanishing: 2,
            isometric: false,
            ruler: [center - right, center + right],
            circle: [center, right, right.perp()],
            rays: center,
            single: [center, Vec2::X],
            several: [
                center - Vec2::X * most * 0.75,
                center + Vec2::X * most * 0.75,
                center + Vec2::Y * most * 1.25,
            ],
            grid: [Vec2::ZERO, Vec2::X * cell, Vec2::Y * cell],
        }
    }

    pub fn is_on(&self) -> bool {
        self.kind != GuideKind::Off
    }

    /// Whether strokes are held to what is shown.
    pub fn snaps(&self) -> bool {
        match self.kind {
            GuideKind::Off => false,
            GuideKind::Grid => self.grid_snap,
            _ => self.snap,
        }
    }

    pub fn set_snap(&mut self, snap: bool) {
        if self.kind == GuideKind::Grid {
            self.grid_snap = snap;
        } else {
            self.snap = snap;
        }
    }

    /// Put what is shown back to where it was at first.
    pub fn reset(&mut self, canvas: CanvasSize) {
        let new = Self::new(canvas);
        match self.kind {
            GuideKind::Off => {}
            GuideKind::Ruler => self.ruler = new.ruler,
            GuideKind::Circle => self.circle = new.circle,
            GuideKind::Rays => self.rays = new.rays,
            GuideKind::Perspective if self.vanishing == 1 => self.single = new.single,
            GuideKind::Perspective => self.several = new.several,
            GuideKind::Grid => self.grid = new.grid,
        }
    }

    pub const CELL: std::ops::RangeInclusive<f32> = 8.0..=1024.0;

    /// The side of a square of the grid, in pixels.
    pub fn cell(&self) -> f32 {
        self.grid[1].length()
    }

    pub fn set_cell(&mut self, cell: f32) {
        let cell = cell.clamp(*Self::CELL.start(), *Self::CELL.end());
        let [_, x, y] = &mut self.grid;
        // Scaling the canvas can have left it slanted.
        let left = x.perp_dot(*y) < 0.0;
        *x = x.normalize_or(Vec2::X) * cell;
        *y = if left { -x.perp() } else { x.perp() };
    }

    /// Where everything is after the canvas changed.
    pub(crate) fn moved(&self, change: Affine2, old: CanvasSize, new: CanvasSize) -> Self {
        let untouched = Self {
            kind: self.kind,
            ..Self::new(old)
        };
        if *self == untouched && !self.is_on() {
            return Self::new(new);
        }
        let point = |p: Vec2| change.transform_point2(p);
        let way = |v: Vec2| change.transform_vector2(v);
        let frame = |[at, x, y]: [Vec2; 3]| [point(at), way(x), way(y)];
        Self {
            ruler: self.ruler.map(point),
            circle: frame(self.circle),
            rays: point(self.rays),
            single: [point(self.single[0]), way(self.single[1])],
            several: self.several.map(point),
            grid: frame(self.grid),
            ..*self
        }
    }

    /// Added to what the app notes down about the document, on its first line, where versions
    /// that know nothing about it only look for a word of their own.
    pub(crate) fn add_to_note(&self, note: &str) -> String {
        let (first, rest) = note.split_once('\n').unwrap_or((note, ""));
        let guides = serde_json::to_string(self).unwrap_or_default();
        format!("{first} {guides}\n{rest}")
    }

    /// `None` if there are none, or if they make no sense.
    pub(crate) fn from_note(note: &str) -> Option<Self> {
        let line = note.lines().next()?;
        let guides: Self = serde_json::from_str(&line[line.find('{')?..]).ok()?;
        guides.is_sound().then_some(guides)
    }

    fn is_sound(&self) -> bool {
        let points = self.ruler.iter().chain(&self.circle).chain(&self.single);
        let points = points.chain(&self.several).chain(&self.grid);
        let mut points = points.chain([&self.rays]);
        points.all(|p| p.is_finite() && p.abs().max_element() < 1e7)
            && Self::VANISHING.contains(&self.vanishing)
            && [self.circle, self.grid]
                .iter()
                .all(|[_, x, y]| x.perp_dot(*y).abs() > 1e-3)
    }

    /// Along the horizon.
    fn horizon(&self) -> Vec2 {
        let way = if self.vanishing == 1 {
            self.single[1]
        } else {
            self.several[1] - self.several[0]
        };
        way.normalize_or(Vec2::X)
    }

    fn ruler_way(&self) -> Vec2 {
        (self.ruler[1] - self.ruler[0]).normalize_or(Vec2::X)
    }

    /// Those that count.
    fn vanishing_points(&self) -> &[Vec2] {
        match self.vanishing {
            1 => &self.single[..1],
            count => &self.several[..count.min(3) as usize],
        }
    }

    fn grid_ways(&self) -> Vec<Vec2> {
        let [_, x, y] = self.grid;
        if self.isometric {
            let (sin, cos) = (0.5, 0.75f32.sqrt());
            vec![x * cos + y * sin, x * cos - y * sin, y]
        } else {
            vec![x, y]
        }
    }

    /// The point that a stroke from here can only lead away from.
    fn origin(&self, from: Vec2, near: f32) -> Option<Vec2> {
        let points = match self.kind {
            GuideKind::Rays => std::slice::from_ref(&self.rays),
            GuideKind::Perspective => self.vanishing_points(),
            _ => &[],
        };
        let mut points = points.iter().copied();
        points.find(|p| p.distance(from) <= near)
    }

    /// What a stroke is held to that goes `from` one position `to` another. `None` until it is
    /// longer than `least`, if it depends on that.
    pub(crate) fn track(&self, from: Vec2, to: Vec2, least: f32) -> Option<Track> {
        self.track_near(from, to, least, least)
    }

    fn track_near(&self, from: Vec2, to: Vec2, least: f32, near: f32) -> Option<Track> {
        if let Some(origin) = self.origin(from, near) {
            let far = origin.distance(to) > near.max(least);
            return far.then(|| Track::line(origin, to - origin)).flatten();
        }
        let ways = match self.kind {
            GuideKind::Off => return None,
            GuideKind::Ruler => return Track::line(from, self.ruler_way()),
            GuideKind::Circle => {
                let [center, x, y] = self.circle;
                // Around the very middle, how far the pen went says how large it is.
                let through = [from, to].into_iter().find(|p| p.distance(center) > near);
                return Track::ellipse(center, Mat2::from_cols(x, y), through?);
            }
            GuideKind::Rays => return Track::line(from, self.rays - from),
            GuideKind::Perspective => {
                let horizon = self.horizon();
                let points = self.vanishing_points().iter().map(|p| *p - from);
                let others: &[Vec2] = match self.vanishing {
                    1 => &[horizon, horizon.perp()],
                    2 => &[horizon.perp()],
                    _ => &[],
                };
                points.chain(others.iter().copied()).collect()
            }
            GuideKind::Grid => self.grid_ways(),
        };
        let stroke = to - from;
        if stroke.length() <= least {
            return None;
        }
        let off = |way: &Vec2| way.normalize_or_zero().perp_dot(stroke).abs();
        let ways = ways.into_iter().filter(|way| *way != Vec2::ZERO);
        let nearest = ways.min_by(|a, b| off(a).total_cmp(&off(b)))?;
        Track::line(from, nearest)
    }

    /// Where a line starts that was begun here: right at the point if it is that near.
    pub(crate) fn line_start(&self, from: Vec2, near: f32) -> Vec2 {
        let origin = self.origin(from, near).filter(|_| self.snaps());
        origin.unwrap_or(from)
    }

    /// Where a line ends that is drawn to here.
    pub(crate) fn line_end(&self, from: Vec2, to: Vec2) -> Vec2 {
        if !self.snaps() || self.kind == GuideKind::Circle {
            return to;
        }
        let track = self.track_near(from, to, 0.0, 0.01);
        track.map_or(to, |track| track.place(to))
    }

    /// What can be taken hold of to move it.
    pub(crate) fn handles(&self, canvas: CanvasSize) -> Vec<Vec2> {
        let arm = middle(canvas).min_element() * 0.5;
        match self.kind {
            GuideKind::Off => Vec::new(),
            GuideKind::Ruler => {
                let [a, b] = self.ruler;
                vec![(a + b) * 0.5, a, b]
            }
            GuideKind::Circle => {
                let [center, x, y] = self.circle;
                vec![center, center + x, center + y]
            }
            GuideKind::Rays => vec![self.rays],
            GuideKind::Perspective if self.vanishing == 1 => {
                vec![self.single[0], self.single[0] + self.horizon() * arm]
            }
            GuideKind::Perspective => {
                let [left, right, _] = self.several;
                let mut handles = vec![(left + right) * 0.5];
                handles.extend(self.vanishing_points());
                handles
            }
            GuideKind::Grid => {
                let [at, x, _] = self.grid;
                // Its size has a slider, so this only turns it.
                vec![at, at + x.normalize_or(Vec2::X) * arm]
            }
        }
    }

    /// Which handle is at a position on the screen.
    pub(crate) fn grip(
        &self,
        canvas: CanvasSize,
        view: &ViewTransform,
        pos: Vec2,
        pixels_per_point: f32,
    ) -> Option<usize> {
        let handles = self.handles(canvas).into_iter().enumerate();
        handles
            .map(|(i, p)| (i, view.to_screen(p).distance(pos)))
            .filter(|(_, distance)| *distance <= REACH * pixels_per_point)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    }

    /// Where it is after dragging a handle from one canvas position to another.
    pub(crate) fn dragged(&self, canvas: CanvasSize, handle: usize, from: Vec2, to: Vec2) -> Self {
        let mut new = *self;
        let Some(&start) = self.handles(canvas).get(handle) else {
            return new;
        };
        let (center, far) = (middle(canvas), middle(canvas).max_element() * 2.0 * FAR);
        // Cropping can have left it even further away.
        let (lo, hi) = ((center - far).min(start), (center + far).max(start));
        let to = (start + to - from).clamp(lo, hi);
        let by = to - start;
        match (self.kind, handle) {
            (GuideKind::Off, _) => {}
            (GuideKind::Ruler, 0) => new.ruler = self.ruler.map(|p| p + by),
            (GuideKind::Ruler, end) => {
                let other = self.ruler[2 - end];
                // Never so short that it has no direction.
                if to.distance(other) >= 1.0 {
                    new.ruler[end - 1] = other + leveled(to - other);
                }
            }
            (GuideKind::Circle | GuideKind::Grid, 0) => {
                let frame = if self.kind == GuideKind::Grid {
                    &mut new.grid
                } else {
                    &mut new.circle
                };
                frame[0] += by;
            }
            (GuideKind::Circle, 1) => {
                let [center, x, y] = self.circle;
                let new_x = leveled(to - center);
                if new_x.length() >= 1.0 {
                    // Turns and scales all of it.
                    let scale = new_x.length() / x.length().max(1e-3);
                    new.circle[1] = new_x;
                    new.circle[2] = beside(new_x, y, x) * y.length() * scale;
                }
            }
            (GuideKind::Circle, _) => {
                let [center, x, y] = self.circle;
                let up = beside(x, y, x);
                let full = x.length().max(1e-3);
                let long = (to - center).dot(up).max(full * FLATTEST).max(1.0);
                // Easy to make round again.
                let round = (long / full - 1.0).abs() < LEVEL;
                new.circle[2] = up * if round { full } else { long };
            }
            (GuideKind::Rays, _) => new.rays = to,
            (GuideKind::Perspective, 0) if self.vanishing == 1 => new.single[0] = to,
            (GuideKind::Perspective, _) if self.vanishing == 1 => {
                new.single[1] = leveled(to - self.single[0]).normalize_or(self.single[1]);
            }
            (GuideKind::Perspective, 0) => {
                new.several[0] += by;
                new.several[1] += by;
            }
            (GuideKind::Perspective, 3) => new.several[2] = to,
            (GuideKind::Perspective, side) => {
                let other = self.several[2 - side];
                if to.distance(other) >= 1.0 {
                    new.several[side - 1] = other + leveled(to - other);
                }
            }
            (GuideKind::Grid, _) => {
                let [at, x, y] = self.grid;
                let way = leveled(to - at).normalize_or(x.normalize_or(Vec2::X));
                new.grid[1] = way * x.length();
                new.grid[2] = beside(way, y, x) * y.length();
            }
        }
        new
    }

    /// What to show on the canvas. With `handles`, it is being moved.
    pub(crate) fn marks(
        &self,
        canvas: CanvasSize,
        view: &ViewTransform,
        viewport: Vec2,
        pixels_per_point: f32,
        handles: bool,
    ) -> Vec<Mark> {
        // Nothing beyond what can be seen has to be drawn.
        let corners = [Vec2::ZERO, vec2(viewport.x, 0.0), vec2(0.0, viewport.y)];
        let seen = corners.into_iter().chain([viewport]);
        let seen: Vec<_> = seen.map(|p| view.to_canvas(p)).collect();
        let lo = seen.iter().copied().reduce(Vec2::min).unwrap_or_default();
        let hi = seen.iter().copied().reduce(Vec2::max).unwrap_or_default();
        let size = middle(canvas) * 2.0;
        let mut lines = Lines {
            lo: lo.max(Vec2::ZERO),
            hi: hi.min(size),
            size,
            point: pixels_per_point / view.zoom,
            width: pixels_per_point,
            marks: Vec::new(),
        };
        if lines.lo.cmplt(lines.hi).all() {
            self.draw(&mut lines);
        }
        if handles {
            self.draw_handles(canvas, &mut lines);
        }
        lines.marks
    }

    fn draw(&self, lines: &mut Lines) {
        match self.kind {
            GuideKind::Off => {}
            GuideKind::Ruler => {
                lines.whole(self.ruler[0], self.ruler_way(), 2.0, STRONG);
            }
            GuideKind::Circle => {
                let [center, x, y] = self.circle;
                for (scale, width, color) in [
                    (0.5, 1.2, LINE),
                    (1.0, 2.0, STRONG),
                    (1.5, 1.2, LINE),
                    (2.0, 1.2, LINE),
                ] {
                    lines.ellipse(center, x * scale, y * scale, width, color);
                }
                lines.cross(center);
            }
            GuideKind::Rays => {
                lines.fan(self.rays, Vec2::Y);
                lines.cross(self.rays);
            }
            GuideKind::Perspective => {
                let horizon = self.horizon();
                for point in self.vanishing_points() {
                    lines.fan(*point, horizon);
                }
                lines.whole(self.vanishing_points()[0], horizon, 2.0, STRONG);
            }
            GuideKind::Grid => {
                let [at, x, y] = self.grid;
                if self.isometric {
                    let ways = self.grid_ways();
                    let step = 0.75f32.sqrt();
                    lines.parallel(at, ways[0], (y * step - x * 0.5) * step);
                    lines.parallel(at, ways[1], (y * step + x * 0.5) * step);
                    lines.parallel(at, ways[2], x * step);
                } else {
                    lines.parallel(at, x, y);
                    lines.parallel(at, y, x);
                }
            }
        }
    }

    fn draw_handles(&self, canvas: CanvasSize, lines: &mut Lines) {
        let handles = self.handles(canvas);
        match (self.kind, handles.as_slice()) {
            (GuideKind::Perspective, &[middle, left, right, ref above @ ..]) => {
                // Even where there is no canvas.
                lines.plain(left, right, 2.0, STRONG);
                for above in above {
                    lines.plain(middle, *above, 1.2, STRONG);
                }
            }
            (GuideKind::Circle, &[center, x, y]) => {
                lines.plain(center, x, 1.2, STRONG);
                lines.plain(center, y, 1.2, STRONG);
            }
            (GuideKind::Ruler, &[_, a, b]) | (_, &[a, b]) => lines.plain(a, b, 2.0, STRONG),
            _ => {}
        }
        for handle in handles {
            for (width, color) in [(HANDLE + 4.0, DARK), (HANDLE, LIGHT)] {
                // A line without a length is a square.
                lines.plain(handle, handle, width, color);
            }
        }
    }
}

/// At a right angle to `way`, on the side where `y` is as seen along `x`.
fn beside(way: Vec2, y: Vec2, x: Vec2) -> Vec2 {
    let side = if x.perp_dot(y) < 0.0 { -1.0 } else { 1.0 };
    way.normalize_or(Vec2::X).perp() * side
}

/// Exactly straight or diagonal, if it nearly is.
fn leveled(way: Vec2) -> Vec2 {
    let angle = way.y.atan2(way.x);
    let straight = (angle / FRAC_PI_4).round() * FRAC_PI_4;
    if (angle - straight).abs() < LEVEL {
        // Not the ten-thousandth of a pixel that rounding would leave.
        let clean = |v: f32| if v.abs() < 1e-4 { 0.0 } else { v };
        let (sin, cos) = straight.sin_cos();
        vec2(clean(cos), clean(sin)) * way.length()
    } else {
        way
    }
}

/// Collects lines, as far as they are seen on the canvas.
struct Lines {
    lo: Vec2,
    hi: Vec2,
    /// Of the canvas.
    size: Vec2,
    /// The length of a point on the canvas.
    point: f32,
    /// The width of a point on the screen.
    width: f32,
    marks: Vec<Mark>,
}

impl Lines {
    /// From one position to another, wherever they are.
    fn plain(&mut self, from: Vec2, to: Vec2, width: f32, color: [f32; 4]) {
        self.marks.push(Mark {
            from,
            to,
            width: width * self.width,
            color: Some(color),
        });
    }

    fn piece(&mut self, from: Vec2, to: Vec2, width: f32, color: [f32; 4]) {
        let size = self.hi - self.lo;
        if let Some([from, to]) = clipped(from - self.lo, to - self.lo, size) {
            let (from, to) = (from + self.lo, to + self.lo);
            self.plain(from, to, width + 2.0, EDGE);
            self.plain(from, to, width, color);
        }
    }

    /// From edge to edge.
    fn whole(&mut self, at: Vec2, way: Vec2, width: f32, color: [f32; 4]) {
        let way = way.normalize_or(Vec2::X);
        let middle = (self.lo + self.hi) * 0.5;
        // From about the middle, for the sake of precision.
        let at = at + way * (middle - at).dot(way);
        let far = way * (self.hi - self.lo).length();
        self.piece(at - far, at + far, width, color);
    }

    fn ellipse(&mut self, center: Vec2, x: Vec2, y: Vec2, width: f32, color: [f32; 4]) {
        const STEPS: u32 = 96;
        let at = |i: u32| {
            let (sin, cos) = (i as f32 / STEPS as f32 * TAU).sin_cos();
            center + x * cos + y * sin
        };
        for i in 0..STEPS {
            self.piece(at(i), at(i + 1), width, color);
        }
    }

    fn cross(&mut self, at: Vec2) {
        let arm = 7.0 * self.point;
        for way in [Vec2::X, Vec2::Y] {
            self.piece(at - way * arm, at + way * arm, 2.0, STRONG);
        }
    }

    /// Lines away from a point, the first of which goes `along`.
    fn fan(&mut self, point: Vec2, along: Vec2) {
        let inside = point.cmpge(Vec2::ZERO).all() && point.cmple(self.size).all();
        let corners = [
            Vec2::ZERO,
            vec2(self.size.x, 0.0),
            self.size,
            vec2(0.0, self.size.y),
        ];
        // From far away, the canvas is only a small part of what is around.
        let (mut first, mut last, mut step) = (0.0, TAU - RAY_STEP * 0.5, RAY_STEP);
        if !inside {
            let ahead = self.size * 0.5 - point;
            let base = along.perp_dot(ahead).atan2(along.dot(ahead));
            let turn = |p: Vec2| ahead.perp_dot(p - point).atan2(ahead.dot(p - point));
            let turns = corners.map(turn);
            first = base + turns.into_iter().fold(f32::INFINITY, f32::min);
            last = base + turns.into_iter().fold(f32::NEG_INFINITY, f32::max);
            for _ in 0..10 {
                if (last - first) / step >= 10.0 {
                    break;
                }
                step *= 0.5;
            }
        }
        let far = (self.size * 0.5).distance(point) + self.size.length();
        // Where they meet they would become a blot.
        let gap = 24.0 * self.point;
        for i in (first / step).ceil() as i32..=(last / step).floor() as i32 {
            let way = Vec2::from_angle(i as f32 * step).rotate(along.normalize_or(Vec2::X));
            self.piece(point + way * gap, point + way * far, 1.2, LINE);
        }
    }

    /// Lines next to each other, each of which is `step` from the one before.
    fn parallel(&mut self, at: Vec2, way: Vec2, step: Vec2) {
        let mut step = step;
        let gap = |step: Vec2| way.normalize_or(Vec2::X).perp_dot(step).abs();
        if gap(step) < 1e-3 {
            return;
        }
        while gap(step) < LEAST_GAP * self.point {
            step *= 2.0;
        }
        let across = way.perp() / way.perp().dot(step);
        let (lo, hi) = (self.lo, self.hi);
        let counts = [lo, hi, vec2(lo.x, hi.y), vec2(hi.x, lo.y)].map(|p| (p - at).dot(across));
        let first = counts.into_iter().fold(f32::INFINITY, f32::min);
        let last = counts.into_iter().fold(f32::NEG_INFINITY, f32::max);
        for i in first.ceil() as i32..=last.floor() as i32 {
            self.whole(at + step * i as f32, way, 1.0, LINE);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CANVAS: CanvasSize = CanvasSize {
        width: 1000,
        height: 600,
    };
    const VIEW: ViewTransform = ViewTransform {
        pan: Vec2::ZERO,
        zoom: 1.0,
        rotation: 0.0,
        mirrored: false,
    };

    fn guides(kind: GuideKind) -> Guides {
        Guides {
            kind,
            grid_snap: true,
            ..Guides::new(CANVAS)
        }
    }

    fn all() -> Vec<Guides> {
        let mut all: Vec<_> = [GuideKind::Ruler, GuideKind::Circle, GuideKind::Rays]
            .map(guides)
            .into();
        all.extend(Guides::VANISHING.map(|vanishing| Guides {
            vanishing,
            ..guides(GuideKind::Perspective)
        }));
        all.extend([false, true].map(|isometric| Guides {
            isometric,
            ..guides(GuideKind::Grid)
        }));
        all
    }

    fn close(a: Vec2, b: Vec2) {
        assert!(a.distance(b) < 0.05, "{a} is not {b}");
    }

    #[test]
    fn strokes_follow_each_guide() {
        let from = vec2(200.0, 100.0);
        let mut ruler = guides(GuideKind::Ruler);
        ruler.ruler = [vec2(0.0, 0.0), vec2(30.0, 40.0)];
        // It does not matter which way it goes, and it is clear from the start.
        let track = ruler.track(from, from, 6.0).unwrap();
        close(
            track.place(from + vec2(30.0, 40.0)),
            from + vec2(30.0, 40.0),
        );
        close(
            track.place(from - vec2(60.0, 80.0)),
            from - vec2(60.0, 80.0),
        );

        let circle = guides(GuideKind::Circle);
        let track = circle.track(from, from, 6.0).unwrap();
        let center = vec2(500.0, 300.0);
        let radius = from.distance(center);
        let there = track.place(vec2(900.0, 300.0));
        close(there, center + Vec2::X * radius);
        // Twice as wide as it is high, and everything around it is as well.
        let mut flat = circle;
        flat.circle[2] = flat.circle[1].perp() * 0.5;
        let track = flat.track(vec2(700.0, 300.0), from, 6.0).unwrap();
        close(track.place(vec2(500.0, 999.0)), vec2(500.0, 400.0));

        let rays = guides(GuideKind::Rays);
        let track = rays.track(from, from, 6.0).unwrap();
        close(track.place(center), center);
    }

    #[test]
    fn perspective_goes_where_the_stroke_starts_to() {
        let from = vec2(300.0, 100.0);
        let mut guides = guides(GuideKind::Perspective);
        guides.single[0] = vec2(500.0, 300.0);
        guides.several = [
            vec2(-500.0, 300.0),
            vec2(1500.0, 300.0),
            vec2(500.0, 2000.0),
        ];
        let way = |guides: &Guides, stroke: Vec2| {
            assert_eq!(guides.track(from, from + stroke * 0.1, 6.0), None);
            match guides.track(from, from + stroke, 6.0) {
                Some(Track::Line { way, .. }) if way.dot(stroke) < 0.0 => -way,
                Some(Track::Line { way, .. }) => way,
                other => panic!("{other:?}"),
            }
        };
        let towards = |p: Vec2| (p - from).normalize();
        for (vanishing, stroke, expected) in [
            (1, vec2(9.0, 7.0), towards(vec2(500.0, 300.0))),
            (1, vec2(-9.0, -7.0), -towards(vec2(500.0, 300.0))),
            (1, vec2(-20.0, 2.0), -Vec2::X),
            (1, vec2(1.0, 20.0), Vec2::Y),
            (2, vec2(20.0, 1.0), towards(vec2(1500.0, 300.0))),
            (2, vec2(-20.0, 1.0), towards(vec2(-500.0, 300.0))),
            (2, vec2(3.0, -20.0), -Vec2::Y),
            (3, vec2(3.0, 20.0), towards(vec2(500.0, 2000.0))),
        ] {
            guides.vanishing = vanishing;
            close(way(&guides, stroke), expected);
        }
        // A tilted horizon tilts what is upright.
        guides.vanishing = 2;
        guides.several[1] = vec2(1500.0, 2300.0);
        close(way(&guides, vec2(20.0, -20.0)), vec2(1.0, -1.0).normalize());
    }

    #[test]
    fn strokes_from_the_point_itself_go_anywhere() {
        let mut rays = guides(GuideKind::Rays);
        let mut perspective = guides(GuideKind::Perspective);
        perspective.vanishing = 1;
        let at = rays.rays;
        for guides in [&mut rays, &mut perspective] {
            for from in [at, at + vec2(2.0, 1.0)] {
                assert_eq!(guides.track(from, from, 6.0), None);
                let track = guides.track(from, at + vec2(30.0, 40.0), 6.0).unwrap();
                close(track.place(at + vec2(60.0, 80.0)), at + vec2(60.0, 80.0));
                close(track.place(at), at);
            }
            let start = guides.line_start(at + vec2(2.0, 1.0), 6.0);
            assert_eq!(start, at);
            let to = vec2(77.0, 13.0);
            close(guides.line_end(at, to), to);
            assert_eq!(guides.line_end(at, at), at);
        }
        // How far it went is how large the circle is.
        let circle = guides(GuideKind::Circle);
        assert_eq!(circle.track(at, at, 6.0), None);
        let track = circle.track(at, at + vec2(0.0, 9.0), 6.0).unwrap();
        close(track.place(at + vec2(50.0, 0.0)), at + vec2(9.0, 0.0));
    }

    #[test]
    fn grids_have_two_or_three_ways() {
        let from = vec2(10.0, 10.0);
        let mut grid = guides(GuideKind::Grid);
        close(grid.line_end(from, vec2(100.0, 20.0)), vec2(100.0, 10.0));
        close(grid.line_end(from, vec2(20.0, 100.0)), vec2(10.0, 100.0));
        grid.isometric = true;
        let up = vec2(0.75f32.sqrt(), 0.5) * 50.0;
        close(grid.line_end(from, from + up), from + up);
        close(grid.line_end(from, vec2(20.0, 100.0)), vec2(10.0, 100.0));
        grid.set_snap(false);
        assert_eq!(grid.line_end(from, vec2(20.0, 100.0)), vec2(20.0, 100.0));
        grid.set_cell(100.0);
        assert_eq!(grid.cell(), 100.0);
        grid.set_cell(1e9);
        assert_eq!(grid.cell(), 1024.0);
    }

    #[test]
    fn degenerate_guides_break_nothing() {
        for mut guides in all() {
            let at = vec2(100.0, 100.0);
            guides.ruler = [at; 2];
            guides.circle = [at, Vec2::ZERO, Vec2::ZERO];
            guides.rays = at;
            guides.single = [at, Vec2::ZERO];
            guides.several = [at; 3];
            guides.grid = [at, Vec2::ZERO, Vec2::ZERO];
            for to in [at, at + Vec2::ONE, vec2(300.0, 7.0)] {
                for from in [at, vec2(50.0, 60.0)] {
                    let track = guides.track(from, to, 0.0);
                    assert!(track.is_none_or(|t| t.place(to).is_finite()));
                    assert!(guides.line_end(from, to).is_finite());
                }
                for handle in 0..guides.handles(CANVAS).len() {
                    let new = guides.dragged(CANVAS, handle, at, to);
                    assert!(new.handles(CANVAS).iter().all(|p| p.is_finite()));
                }
            }
            let marks = guides.marks(CANVAS, &VIEW, vec2(800.0, 600.0), 1.0, true);
            assert!(marks.iter().all(|m| m.from.is_finite() && m.to.is_finite()));
        }
    }

    #[test]
    fn handles_go_where_they_are_dragged() {
        for guides in all() {
            for (i, handle) in guides.handles(CANVAS).into_iter().enumerate() {
                let what = format!("{:?} {} {i}", guides.kind, guides.vanishing);
                let pos = handle + vec2(9.0, -9.0);
                assert_eq!(guides.grip(CANVAS, &VIEW, pos, 1.0), Some(i), "{what}");
                assert_eq!(guides.dragged(CANVAS, i, pos, pos), guides, "{what}");
                let to = handle + vec2(70.0, 95.0);
                let new = guides.dragged(CANVAS, i, handle, to);
                assert_ne!(new, guides, "{what}");
                assert!(new.is_sound(), "{what}");
                let there = new.handles(CANVAS)[i];
                // Some only turn, or only stretch.
                let free = !matches!(
                    (guides.kind, guides.vanishing, i),
                    (GuideKind::Grid, _, 1)
                        | (GuideKind::Perspective, 1, 1)
                        | (GuideKind::Circle, _, 2)
                );
                assert!(!free || there.distance(to) < 0.05, "{what}: {there}");
                // Nothing gets lost.
                let away = guides.dragged(CANVAS, i, handle, handle + Vec2::splat(1e9));
                let far = away.handles(CANVAS)[i].distance(middle(CANVAS));
                assert!(far < 1000.0 * (FAR + 1.0) * 1.5, "{what}: {far}");
            }
            let nowhere = vec2(130.0, 570.0);
            assert_eq!(guides.grip(CANVAS, &VIEW, nowhere, 1.0), None);
        }
        // Nearly level is level, and nearly round is round.
        let ruler = guides(GuideKind::Ruler);
        let end = ruler.ruler[1];
        let new = ruler.dragged(CANVAS, 2, end, end + vec2(50.0, 4.0));
        close(new.ruler[1], vec2(new.ruler[1].x, 300.0));
        let mut circle = guides(GuideKind::Circle);
        circle.circle[2] *= 0.4;
        let round = vec2(500.0, 300.0 + circle.circle[1].x * 1.01);
        let end = circle.handles(CANVAS)[2];
        let new = circle.dragged(CANVAS, 2, end, round);
        close(new.circle[2], new.circle[1].perp());
    }

    #[test]
    fn lines_stay_on_the_canvas_and_are_not_too_many() {
        let viewport = vec2(1280.0, 800.0);
        let huge = CanvasSize::new(8192, 8192);
        for mut guides in all() {
            for canvas in [CANVAS, huge] {
                for (zoom, rotation, mirrored) in
                    [(0.05, 0.0, false), (0.8, 0.7, true), (30.0, 0.0, false)]
                {
                    guides.set_cell(8.0);
                    let view = ViewTransform {
                        zoom,
                        rotation,
                        mirrored,
                        ..VIEW
                    };
                    let marks = guides.marks(canvas, &view, viewport, 1.0, false);
                    assert!(marks.len() < 1400, "{:?}: {}", guides.kind, marks.len());
                    let size = middle(canvas) * 2.0 + 0.1;
                    for mark in &marks {
                        for p in [mark.from, mark.to] {
                            assert!(p.cmpge(Vec2::splat(-0.1)).all(), "{p}");
                            assert!(p.cmple(size).all(), "{p}");
                        }
                    }
                }
            }
            let away = ViewTransform {
                pan: Vec2::splat(-9e4),
                ..VIEW
            };
            let marks = guides.marks(CANVAS, &away, viewport, 1.0, false);
            assert!(marks.is_empty(), "nothing can be seen");
        }
    }

    #[test]
    fn isometric_lines_meet() {
        let mut grid = guides(GuideKind::Grid);
        grid.isometric = true;
        let marks = grid.marks(CANVAS, &VIEW, vec2(1000.0, 600.0), 1.0, false);
        let across = |ways: [bool; 2]| {
            let of = |upright: bool| {
                marks
                    .iter()
                    .filter(move |m| ((m.from.x - m.to.x).abs() < 0.01) == upright)
            };
            ways.map(|upright| of(upright).copied().collect::<Vec<_>>())
        };
        let [upright, slanted] = across([true, false]);
        assert!(upright.len() > 9 && slanted.len() > 9);
        let at = |m: &Mark, x: f32| m.from.lerp(m.to, (x - m.from.x) / (m.to.x - m.from.x)).y;
        let rising = |m: &&Mark| (m.to.y - m.from.y) * (m.to.x - m.from.x) > 0.0;
        let x = upright[3].from.x;
        let (one, other): (Vec<_>, Vec<_>) = slanted.iter().partition(rising);
        let reaches = |m: &&&Mark| m.from.x.min(m.to.x) <= x && m.from.x.max(m.to.x) >= x;
        let mut met = 0;
        for a in one.iter().filter(reaches) {
            for b in other.iter().filter(reaches) {
                let gap = (at(a, x) - at(b, x)).abs() / grid.cell();
                assert!((gap - gap.round()).abs() < 0.01, "{gap}");
                met += (gap < 0.01) as u32;
            }
        }
        assert!(met > 3);
    }

    #[test]
    fn guides_follow_the_canvas_there_and_back() {
        let (small, twice) = (CanvasSize::new(500, 300), CanvasSize::new(2000, 1200));
        let mirror = Affine2::from_scale_angle_translation(vec2(-1.0, 1.0), 0.0, vec2(1000.0, 0.0));
        for guides in all() {
            for (change, size) in [
                (Affine2::from_translation(vec2(-100.0, -50.0)), small),
                (Affine2::from_scale(Vec2::splat(2.0)), twice),
                (mirror, CANVAS),
            ] {
                let new = guides.moved(change, CANVAS, size);
                // What was on a line still is, wherever that is now.
                let (from, to) = (vec2(120.0, 80.0), vec2(300.0, 260.0));
                let end = change.transform_point2(guides.line_end(from, to));
                let [from, to] = [from, to].map(|p| change.transform_point2(p));
                close(new.line_end(from, to), end);
                let back = new.moved(change.inverse(), size, CANVAS);
                for (a, b) in guides.handles(CANVAS).iter().zip(back.handles(CANVAS)) {
                    close(*a, b);
                }
            }
        }
        let off = Guides::new(CANVAS);
        let new = off.moved(Affine2::from_translation(Vec2::ONE), CANVAS, small);
        assert_eq!(new, Guides::new(small), "nobody chose a place yet");
    }

    #[test]
    fn notes_keep_guides_and_what_else_they_say() {
        for guides in all() {
            for note in ["", "saved\n12 34\nC:/a b.icreate", "unsaved\n\n"] {
                let with = guides.add_to_note(note);
                assert_eq!(Guides::from_note(&with), Some(guides));
                let rest = |note: &str| note.split_once('\n').map(|(_, rest)| rest.to_owned());
                assert_eq!(rest(&with).unwrap(), rest(note).unwrap_or_default());
            }
        }
        for note in ["", "saved\n\n", "saved {\n{}", "saved {\"kind\":\"Ruler\"}"] {
            assert_eq!(Guides::from_note(note), None);
        }
        let mut broken = guides(GuideKind::Circle);
        broken.circle[1] = Vec2::ZERO;
        assert_eq!(Guides::from_note(&broken.add_to_note("")), None);
        broken = guides(GuideKind::Perspective);
        broken.vanishing = 7;
        assert_eq!(Guides::from_note(&broken.add_to_note("")), None);
        broken.vanishing = 2;
        broken.rays.x = f32::NAN;
        assert_eq!(Guides::from_note(&broken.add_to_note("")), None);
    }

    #[test]
    fn taking_hold_of_something_far_away_does_not_move_it() {
        for guides in all() {
            // A small part of what was a large canvas.
            let canvas = CanvasSize::new(40, 40);
            let new = guides.moved(Affine2::IDENTITY, CANVAS, canvas);
            for (i, handle) in new.handles(canvas).into_iter().enumerate() {
                assert_eq!(new.dragged(canvas, i, handle, handle), new, "{i}");
            }
        }
    }

    #[test]
    fn there_is_a_way_however_small_a_guide_is() {
        let (from, to) = (vec2(3.0, 4.0), vec2(9.0, 4.0));
        for guides in all() {
            let shrunk = Affine2::from_scale(Vec2::splat(1e-3));
            let small = guides.moved(shrunk, CANVAS, CanvasSize::new(16, 16));
            assert!(small.track(from, to, 1.0).is_some(), "{:?}", small.kind);
        }
        let mut ruler = guides(GuideKind::Ruler);
        ruler.ruler = [from; 2];
        assert!(ruler.track(from, to, 1.0).is_some());
        // Flat, and right beside its centre because the view is so near.
        let mut flat = guides(GuideKind::Circle);
        flat.circle[2] *= FLATTEST;
        let near = flat.circle[0] + vec2(0.1, 0.0);
        assert!(flat.track(near, near, 0.05).is_some());
    }
}
