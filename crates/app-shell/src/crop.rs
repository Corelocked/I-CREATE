//! Choosing which part of the plane the canvas should be.

use crate::new_canvas::SIDES;
use core_engine::{CanvasSize, ViewTransform};
use glam::{IVec2, Vec2, ivec2, vec2};
use gpu_renderer::Mark;

/// How near the edge has to be, in points.
const REACH: f32 = 28.0;
/// The edges of the canvas attract the frame from this far, in points.
const SNAP: f32 = 7.0;
const HANDLE: f32 = 13.0;
const ACCENT: [f32; 4] = [0.94, 0.59, 0.37, 1.0];
const DARK: [f32; 4] = [0.1, 0.1, 0.12, 1.0];
/// Over what will be gone.
const SHADE: [f32; 4] = [0.05, 0.05, 0.06, 0.65];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CropShape {
    #[default]
    Free,
    /// Of the canvas as it is.
    Original,
    /// So much width for so much height.
    Sides(u32, u32),
}

/// What the canvas will be. In whole pixels of the one that is there.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Crop {
    canvas: IVec2,
    /// The first pixel, and the one after the last.
    min: IVec2,
    max: IVec2,
    shape: CropShape,
}

/// Where the frame was grabbed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CropGrip {
    Move,
    /// A corner or a side, each coordinate being -1, 0 or 1.
    Side(IVec2),
}

const HANDLES: [IVec2; 8] = [
    ivec2(-1, -1),
    ivec2(1, -1),
    ivec2(1, 1),
    ivec2(-1, 1),
    ivec2(0, -1),
    ivec2(1, 0),
    ivec2(0, 1),
    ivec2(-1, 0),
];

impl Crop {
    /// All of it, as it is.
    pub fn new(canvas: CanvasSize) -> Self {
        let canvas = ivec2(canvas.width as i32, canvas.height as i32);
        Self {
            canvas,
            min: IVec2::ZERO,
            max: canvas,
            shape: CropShape::Free,
        }
    }

    pub fn shape(&self) -> CropShape {
        self.shape
    }

    /// Where the new canvas starts on the old one.
    pub fn origin(&self) -> IVec2 {
        self.min
    }

    pub fn size(&self) -> CanvasSize {
        let size = (self.max - self.min).as_uvec2();
        CanvasSize::new(size.x, size.y)
    }

    pub fn is_changed(&self) -> bool {
        (self.min, self.max) != (IVec2::ZERO, self.canvas)
    }

    /// Whether it reaches beyond the canvas.
    pub fn adds_room(&self) -> bool {
        self.min.cmplt(IVec2::ZERO).any() || self.max.cmpgt(self.canvas).any()
    }

    /// Around what is selected, for example.
    pub fn set_frame(&mut self, [min, max]: [IVec2; 2]) {
        let size = self.allowed(max - min);
        self.shape = CropShape::Free;
        self.min = min - (size - (max - min)) / 2;
        self.max = self.min + size;
        self.stay();
    }

    /// The largest frame of that shape that fits on the canvas, near to where it is.
    pub fn set_shape(&mut self, shape: CropShape) {
        self.shape = shape;
        let Some(ratio) = self.ratio() else { return };
        let canvas = self.canvas.as_vec2();
        let size = self.with_ratio(canvas.x.min(canvas.y * ratio), ratio);
        let room = (self.canvas - size).max(IVec2::ZERO);
        let middle = (self.min + self.max) / 2;
        self.min = (middle - size / 2).clamp(IVec2::ZERO, room);
        self.max = self.min + size;
    }

    /// Width by height.
    fn ratio(&self) -> Option<f32> {
        match self.shape {
            CropShape::Free => None,
            CropShape::Original => Some(self.canvas.x as f32 / self.canvas.y as f32),
            CropShape::Sides(x, y) => Some(x as f32 / y as f32),
        }
    }

    /// The same as for new canvases, but nobody has to change what is there already.
    fn limits(&self) -> [IVec2; 2] {
        let least = IVec2::splat(*SIDES.start() as i32).min(self.canvas);
        let most = IVec2::splat(*SIDES.end() as i32).max(self.canvas);
        [least, most]
    }

    fn allowed(&self, size: IVec2) -> IVec2 {
        let [least, most] = self.limits();
        size.clamp(least, most)
    }

    fn with_ratio(&self, width: f32, ratio: f32) -> IVec2 {
        let [least, most] = self.limits().map(IVec2::as_vec2);
        let least = least.x.max(least.y * ratio);
        let width = width.min(most.x.min(most.y * ratio)).max(least).round();
        self.allowed(ivec2(width as i32, (width / ratio).round() as i32))
    }

    /// At least a pixel of the picture has to be left.
    fn stay(&mut self) {
        let way = (IVec2::ONE - self.max).max(IVec2::ZERO);
        let back = (self.min - (self.canvas - 1)).max(IVec2::ZERO);
        self.min += way - back;
        self.max += way - back;
    }

    fn corner(&self, at: IVec2) -> Vec2 {
        let (min, max) = (self.min.as_vec2(), self.max.as_vec2());
        min + (max - min) * (at.as_vec2() + 1.0) * 0.5
    }

    /// `pos` is on the screen.
    pub(crate) fn grip(
        &self,
        view: &ViewTransform,
        pos: Vec2,
        pixels_per_point: f32,
    ) -> Option<CropGrip> {
        let reach = REACH * pixels_per_point / view.zoom;
        let pos = view.to_canvas(pos);
        let (min, max) = (self.min.as_vec2(), self.max.as_vec2());
        let off = (pos - (min + max) * 0.5).abs() / ((max - min) * 0.5);
        // Small frames have to be movable too, though the handles nearly cover them.
        if off.max_element() < 0.4 {
            return Some(CropGrip::Move);
        }
        // The nearer one, as both can be in reach.
        let side = |pos: f32, min: f32, max: f32| {
            let (low, high) = ((pos - min).abs(), (pos - max).abs());
            match low.min(high) < reach {
                true if low < high => -1,
                true => 1,
                false => 0,
            }
        };
        let inside = |pos: f32, min: f32, max: f32| (min - reach..max + reach).contains(&pos);
        if !(inside(pos.x, min.x, max.x) && inside(pos.y, min.y, max.y)) {
            return None;
        }
        let at = ivec2(side(pos.x, min.x, max.x), side(pos.y, min.y, max.y));
        Some(if at == IVec2::ZERO {
            CropGrip::Move
        } else {
            CropGrip::Side(at)
        })
    }

    /// Where it is after dragging from one canvas position to another. `scale` is how many
    /// pixels of the canvas are a point on the screen.
    pub(crate) fn dragged(&self, grip: CropGrip, from: Vec2, to: Vec2, scale: f32) -> Self {
        let way = (to - from).round().as_ivec2();
        let near = (SNAP * scale) as i32;
        let mut new = *self;
        match grip {
            CropGrip::Move => {
                let snap = |min: i32, max: i32, end: i32| {
                    let ways = [-min, end - max];
                    let nearest = ways.into_iter().min_by_key(|way| way.abs());
                    nearest.filter(|way| way.abs() <= near).unwrap_or(0)
                };
                let (min, max) = (self.min + way, self.max + way);
                let snap = ivec2(
                    snap(min.x, max.x, self.canvas.x),
                    snap(min.y, max.y, self.canvas.y),
                );
                (new.min, new.max) = (min + snap, max + snap);
            }
            CropGrip::Side(at) => {
                let snap = |edge: i32, end: i32| {
                    let near = [0, end].into_iter().find(|v| (edge - v).abs() <= near);
                    near.unwrap_or(edge)
                };
                // Where the sides that are dragged should be.
                let edge = |at: i32, min: i32, max: i32, way: i32, end: i32| match at {
                    -1 => snap(min + way, end).min(end - 1),
                    1 => snap(max + way, end).max(1),
                    _ => 0,
                };
                let x = edge(at.x, self.min.x, self.max.x, way.x, self.canvas.x);
                let y = edge(at.y, self.min.y, self.max.y, way.y, self.canvas.y);
                let length = |at: i32, min: i32, max: i32, edge: i32| match at {
                    -1 => max - edge,
                    1 => edge - min,
                    _ => max - min,
                };
                let wanted = ivec2(
                    length(at.x, self.min.x, self.max.x, x),
                    length(at.y, self.min.y, self.max.y, y),
                );
                let size = match self.ratio() {
                    None => self.allowed(wanted),
                    Some(ratio) => {
                        let (across, down) = (wanted.x as f32, wanted.y as f32 * ratio);
                        let width = match (at.x, at.y) {
                            (_, 0) => across,
                            (0, _) => down,
                            _ => across.max(down),
                        };
                        self.with_ratio(width, ratio)
                    }
                };
                // The other side stays where it is, or both move apart.
                let place = |at: i32, min: i32, max: i32, size: i32| match at {
                    -1 => max - size,
                    1 => min,
                    _ => min - (size - (max - min)) / 2,
                };
                new.min = ivec2(
                    place(at.x, self.min.x, self.max.x, size.x),
                    place(at.y, self.min.y, self.max.y, size.y),
                );
                new.max = new.min + size;
            }
        }
        new.stay();
        new
    }

    pub(crate) fn marks(
        &self,
        view: &ViewTransform,
        viewport: Vec2,
        pixels_per_point: f32,
    ) -> Vec<Mark> {
        let (min, max) = (self.min.as_vec2(), self.max.as_vec2());
        // In pixels of the canvas: beyond the screen from everywhere.
        let far = 2.0 * viewport.length() / view.zoom
            + (self.canvas.as_vec2() + max - min).length()
            + view.to_canvas(viewport * 0.5).length();
        let mut marks = Vec::new();
        // Lines are longer than from one end to the other, by half their width on both sides.
        let mut shade = |x: f32, width: f32, from: f32, to: f32| {
            marks.push(Mark {
                from: vec2(x, from + width * 0.5),
                to: vec2(x, to - width * 0.5),
                width: width * view.zoom,
                color: Some(SHADE),
            });
        };
        shade(min.x - far * 0.5, far, -far, far);
        shade(max.x + far * 0.5, far, -far, far);
        let (middle, width) = ((min.x + max.x) * 0.5, max.x - min.x);
        shade(middle, width, min.y - far - width, min.y);
        shade(middle, width, max.y, max.y + far + width);
        let mut line = |from, to| {
            for (width, color) in [(3.5, DARK), (1.5, ACCENT)] {
                marks.push(Mark {
                    from,
                    to,
                    width: width * pixels_per_point,
                    color: Some(color),
                });
            }
        };
        for i in 0..4 {
            line(self.corner(HANDLES[i]), self.corner(HANDLES[(i + 1) % 4]));
        }
        for at in HANDLES.map(|at| self.corner(at)) {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn crop() -> Crop {
        Crop::new(CanvasSize::new(600, 300))
    }

    fn framed(min: IVec2, max: IVec2) -> Crop {
        let mut crop = crop();
        crop.set_frame([min, max]);
        crop
    }

    fn drag(crop: &Crop, at: IVec2, way: Vec2) -> Crop {
        let from = crop.corner(at) + vec2(3.0, -4.0);
        crop.dragged(CropGrip::Side(at), from, from + way, 0.0)
    }

    #[test]
    fn sides_follow_and_the_others_stay() {
        let start = framed(ivec2(100, 50), ivec2(400, 250));
        assert!(start.is_changed() && !start.adds_room());
        let new = drag(&start, ivec2(1, 1), vec2(50.4, -20.2));
        assert_eq!((new.min, new.max), (start.min, ivec2(450, 230)));
        let new = drag(&start, ivec2(-1, 0), vec2(-150.0, 99.0));
        assert_eq!((new.min, new.max), (ivec2(-50, 50), start.max));
        assert!(new.adds_room());
        assert_eq!(new.size(), CanvasSize::new(450, 200));
        // Not through to the other side, and not beyond what can be made.
        let new = drag(&start, ivec2(-1, -1), vec2(900.0, 900.0));
        assert_eq!((new.min, new.max), (start.max - 16, start.max));
        let new = drag(&start, ivec2(1, 0), vec2(90_000.0, 0.0));
        assert_eq!(new.size(), CanvasSize::new(8192, 200));
    }

    #[test]
    fn something_of_the_picture_is_always_left() {
        let start = framed(ivec2(100, 50), ivec2(400, 250));
        for way in [vec2(9e5, 0.0), vec2(-9e5, 9e5), vec2(0.0, -9e5)] {
            let mut frames = vec![start.dragged(CropGrip::Move, Vec2::ZERO, way, 1.0)];
            assert_eq!(frames[0].size(), start.size());
            for shape in [CropShape::Free, CropShape::Sides(16, 9)] {
                let start = Crop { shape, ..frames[0] };
                frames.extend(HANDLES.map(|at| drag(&start, at, -way)));
                frames.extend(HANDLES.map(|at| drag(&start, at, way)));
            }
            for frame in frames {
                let (min, max) = (frame.min.max(IVec2::ZERO), frame.max.min(frame.canvas));
                assert!(min.cmplt(max).all(), "{frame:?}");
                let CanvasSize { width, height } = frame.size();
                assert!((16..=8192).contains(&width) && (16..=8192).contains(&height));
            }
        }
    }

    #[test]
    fn shapes_are_kept() {
        let mut start = crop();
        for (shape, width, height) in [
            (CropShape::Original, 600, 300),
            (CropShape::Sides(1, 1), 300, 300),
            (CropShape::Sides(9, 16), 169, 300),
            (CropShape::Sides(4, 3), 400, 300),
        ] {
            start.set_shape(shape);
            assert_eq!(start.size(), CanvasSize::new(width, height), "{shape:?}");
            assert!(!start.adds_room());
            for at in HANDLES {
                for way in [vec2(70.0, 90.0), vec2(-70.0, -90.0), vec2(8.0, -200.0)] {
                    let new = drag(&start, at, way);
                    let size = new.size();
                    let wanted = size.width as f32 * height as f32 / width as f32;
                    assert!((wanted - size.height as f32).abs() < 2.0, "{new:?}");
                    // What is across from there does not move.
                    let (old, now) = (start.corner(-at), new.corner(-at));
                    assert!(old.distance(now) <= 1.0, "{shape:?} {at} {way}");
                }
            }
        }
        start.set_shape(CropShape::Free);
        assert_eq!(start.size(), CanvasSize::new(400, 300));
    }

    #[test]
    fn edges_of_the_canvas_attract_it() {
        let start = framed(ivec2(100, 50), ivec2(400, 250));
        let to = |grip, way| start.dragged(grip, Vec2::ZERO, way, 1.0);
        assert_eq!(to(CropGrip::Move, vec2(-95.0, 20.0)).min, ivec2(0, 70));
        assert_eq!(to(CropGrip::Move, vec2(195.0, 53.0)).max, ivec2(600, 300));
        assert_eq!(to(CropGrip::Move, vec2(-85.0, 0.0)).min, ivec2(15, 50));
        let right = to(CropGrip::Side(ivec2(1, 0)), vec2(206.0, 0.0));
        assert_eq!(right.max, ivec2(600, 250));
        let left = to(CropGrip::Side(ivec2(-1, -1)), vec2(-104.0, -80.0));
        assert_eq!(left.min, ivec2(0, -30));
    }

    #[test]
    fn it_can_be_grabbed_with_a_finger() {
        let mut view = ViewTransform::fit(CanvasSize::new(600, 300), vec2(1200.0, 800.0));
        view.apply_gesture(Vec2::ZERO, vec2(40.0, 9.0), 0.7, 0.3);
        let frame = framed(ivec2(100, 50), ivec2(400, 250));
        let at = |canvas: Vec2, off: Vec2| frame.grip(&view, view.to_screen(canvas) + off, 1.5);
        for handle in HANDLES {
            let off = vec2(20.0, -20.0);
            let grip = at(frame.corner(handle), off);
            assert_eq!(grip, Some(CropGrip::Side(handle)));
        }
        let middle = at(vec2(250.0, 150.0), Vec2::ZERO);
        assert_eq!(middle, Some(CropGrip::Move));
        assert_eq!(at(vec2(-100.0, 150.0), Vec2::ZERO), None);
        // One that is nothing but handles.
        let small = framed(ivec2(100, 100), ivec2(116, 116));
        let grip = small.grip(&view, view.to_screen(vec2(108.0, 108.0)), 1.5);
        assert_eq!(grip, Some(CropGrip::Move));
    }

    #[test]
    fn unusual_canvases_can_be_cropped() {
        let mut thin = Crop::new(CanvasSize::new(20_000, 3));
        assert_eq!(drag(&thin, ivec2(1, 0), vec2(-90.0, 0.0)).max.x, 19_910);
        for shape in [
            CropShape::Original,
            CropShape::Sides(1, 1),
            CropShape::Sides(9, 16),
        ] {
            thin.set_shape(shape);
            let size = thin.size();
            assert!(size.width >= 3 && size.height >= 3);
        }
        let small = framed(ivec2(20, 20), ivec2(22, 21));
        assert_eq!(small.size(), CanvasSize::new(16, 16));
    }
}
