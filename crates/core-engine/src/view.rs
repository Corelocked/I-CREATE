use crate::{CanvasSize, TILE_SIZE, TileCoord};
use glam::Vec2;

pub const MIN_ZOOM: f32 = 0.05;
pub const MAX_ZOOM: f32 = 64.0;

/// Maps canvas pixels to screen pixels: `screen = pan + rotate(canvas * zoom)`, where `canvas`
/// is mirrored left to right first if the view is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewTransform {
    /// Screen position of the canvas origin.
    pub pan: Vec2,
    /// Screen pixels per canvas pixel.
    pub zoom: f32,
    /// Radians, clockwise on screen (y points down).
    pub rotation: f32,
    /// Only looks like it: the picture stays as it is.
    pub mirrored: bool,
}

impl ViewTransform {
    /// Upright, centred, with the whole canvas visible inside a small margin.
    pub fn fit(canvas: CanvasSize, viewport: Vec2) -> Self {
        let size = Vec2::new(canvas.width as f32, canvas.height as f32);
        let zoom = ((viewport / size).min_element() * 0.92).clamp(MIN_ZOOM, MAX_ZOOM);
        Self {
            pan: (viewport - size * zoom) * 0.5,
            zoom,
            rotation: 0.0,
            mirrored: false,
        }
    }

    /// Canvas pixels to screen pixels along the canvas axes, before turning.
    pub fn scale(&self) -> Vec2 {
        let x = if self.mirrored { -self.zoom } else { self.zoom };
        Vec2::new(x, self.zoom)
    }

    pub fn to_screen(&self, canvas: Vec2) -> Vec2 {
        self.pan + Vec2::from_angle(self.rotation).rotate(canvas * self.scale())
    }

    pub fn to_canvas(&self, screen: Vec2) -> Vec2 {
        Vec2::from_angle(-self.rotation).rotate(screen - self.pan) / self.scale()
    }

    /// Like holding the screen up to a mirror.
    pub fn mirror(&mut self, viewport: Vec2) {
        self.mirrored = !self.mirrored;
        self.rotation = -self.rotation;
        self.pan.x = viewport.x - self.pan.x;
    }

    /// The direction on the canvas of one on the screen, in radians.
    pub fn canvas_angle(&self, screen: f32) -> f32 {
        let angle = screen - self.rotation;
        if self.mirrored {
            std::f32::consts::PI - angle
        } else {
            angle
        }
    }

    /// Scale and rotate about `pivot` (screen space), then translate.
    ///
    /// The canvas point under `pivot` ends up at `pivot + translate`, including when the
    /// zoom limit cuts the requested scale short.
    pub fn apply_gesture(&mut self, pivot: Vec2, translate: Vec2, scale: f32, rotate: f32) {
        let zoom = (self.zoom * scale).clamp(MIN_ZOOM, MAX_ZOOM);
        let scale = zoom / self.zoom;
        self.pan = pivot + translate + Vec2::from_angle(rotate).rotate((self.pan - pivot) * scale);
        self.zoom = zoom;
        // Keep the angle small so precision does not decay over a long session.
        self.rotation = (self.rotation + rotate + std::f32::consts::PI)
            .rem_euclid(std::f32::consts::TAU)
            - std::f32::consts::PI;
    }

    /// Tiles that may be visible. Conservative: a rotated view can include a few extra.
    pub fn visible_tiles(
        &self,
        canvas: CanvasSize,
        viewport: Vec2,
    ) -> impl Iterator<Item = TileCoord> + use<> {
        let corners = [
            Vec2::ZERO,
            Vec2::new(viewport.x, 0.0),
            Vec2::new(0.0, viewport.y),
            viewport,
        ]
        .map(|c| self.to_canvas(c));
        let lo = corners.into_iter().reduce(Vec2::min).unwrap();
        let hi = corners.into_iter().reduce(Vec2::max).unwrap();
        let (cols, rows) = canvas.tile_counts();
        // Half-open range; `as u32` saturates negatives to 0.
        let range = |lo: f32, hi: f32, count: u32| {
            let tile = TILE_SIZE as f32;
            ((lo / tile).floor() as u32).min(count)..((hi / tile).ceil() as u32).min(count)
        };
        let xs = range(lo.x, hi.x, cols);
        range(lo.y, hi.y, rows).flat_map(move |y| xs.clone().map(move |x| TileCoord { x, y }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CANVAS: CanvasSize = CanvasSize {
        width: 4096,
        height: 4096,
    };
    const VIEWPORT: Vec2 = Vec2::new(1920.0, 1080.0);

    fn close(a: Vec2, b: Vec2, tolerance: f32) {
        assert!(a.distance(b) < tolerance, "{a} is not close to {b}");
    }

    #[test]
    fn screen_and_canvas_are_inverses() {
        let mut view = ViewTransform {
            pan: Vec2::new(120.0, -340.0),
            zoom: 2.5,
            rotation: 0.7,
            mirrored: false,
        };
        let p = Vec2::new(1234.5, 987.25);
        close(view.to_canvas(view.to_screen(p)), p, 0.01);
        view.mirrored = true;
        close(view.to_canvas(view.to_screen(p)), p, 0.01);
    }

    #[test]
    fn mirroring_swaps_left_and_right_on_screen() {
        let mut view = ViewTransform::fit(CANVAS, VIEWPORT);
        view.apply_gesture(Vec2::new(100.0, 900.0), Vec2::splat(30.0), 1.4, 0.6);
        let (before, p) = (view, Vec2::new(900.0, 300.0));
        view.mirror(VIEWPORT);
        let there = before.to_screen(p);
        close(
            view.to_screen(p),
            Vec2::new(VIEWPORT.x - there.x, there.y),
            0.01,
        );
        // To the right on screen, wherever that is on the canvas.
        let way = view.to_canvas(Vec2::new(501.0, 500.0)) - view.to_canvas(Vec2::splat(500.0));
        let expected = Vec2::from_angle(view.canvas_angle(0.0));
        close(way.normalize(), expected, 0.01);
        view.mirror(VIEWPORT);
        close(view.to_screen(p), there, 0.01);
    }

    #[test]
    fn gesture_keeps_the_point_under_the_fingers() {
        let mut view = ViewTransform::fit(CANVAS, VIEWPORT);
        let pivot = Vec2::new(700.0, 300.0);
        let grabbed = view.to_canvas(pivot);
        for _ in 0..200 {
            view.apply_gesture(pivot, Vec2::ZERO, 1.01, 0.05);
        }
        close(view.to_screen(grabbed), pivot, 0.5);
    }

    #[test]
    fn hitting_the_zoom_limit_does_not_drift() {
        let mut view = ViewTransform::fit(CANVAS, VIEWPORT);
        let pivot = Vec2::new(700.0, 300.0);
        view.apply_gesture(pivot, Vec2::ZERO, 1e6, 0.0);
        assert_eq!(view.zoom, MAX_ZOOM);
        let before = view;
        view.apply_gesture(pivot, Vec2::ZERO, 2.0, 0.0);
        close(view.pan, before.pan, 0.1);
    }

    #[test]
    fn fit_shows_everything() {
        let view = ViewTransform::fit(CANVAS, VIEWPORT);
        assert_eq!(view.visible_tiles(CANVAS, VIEWPORT).count(), 256);
        close(view.to_screen(Vec2::splat(2048.0)), VIEWPORT * 0.5, 0.01);
    }

    #[test]
    fn culling_never_drops_a_tile_on_screen() {
        for step in 0..60 {
            let mut view = ViewTransform::fit(CANVAS, VIEWPORT);
            view.apply_gesture(
                VIEWPORT * 0.5,
                Vec2::new(90.0, 40.0),
                6.0,
                step as f32 * 0.11,
            );
            let visible: Vec<_> = view.visible_tiles(CANVAS, VIEWPORT).collect();
            assert!(visible.len() < 256, "nothing was culled");
            for sx in 0..20 {
                for sy in 0..20 {
                    let p = view.to_canvas(VIEWPORT * Vec2::new(sx as f32, sy as f32) / 20.0);
                    if p.cmplt(Vec2::ZERO).any() || p.cmpge(Vec2::splat(4096.0)).any() {
                        continue;
                    }
                    let tile = TileCoord {
                        x: p.x as u32 / TILE_SIZE,
                        y: p.y as u32 / TILE_SIZE,
                    };
                    assert!(visible.contains(&tile), "{tile:?} missing at step {step}");
                }
            }
        }
    }

    #[test]
    fn canvas_off_screen_has_no_visible_tiles() {
        let view = ViewTransform {
            pan: Vec2::splat(-50_000.0),
            zoom: 1.0,
            rotation: 0.0,
            mirrored: false,
        };
        assert_eq!(view.visible_tiles(CANVAS, VIEWPORT).count(), 0);
    }
}
