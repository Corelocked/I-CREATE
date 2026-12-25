use crate::AppUi;
use core_engine::{CanvasSize, LayerId};
use egui::emath::GuiRounding;
use egui::{
    Color32, ColorImage, CornerRadius, Rect, Stroke, StrokeKind, TextureHandle, TextureId,
    TextureOptions, Ui, pos2, vec2,
};
use gpu_renderer::Renderer;
use std::collections::HashMap;

/// Rows prepared above and below those that can be seen, for scrolling.
const AHEAD: f32 = 2.0;
/// Even a very wide or very tall canvas can be seen, in points.
const LEAST_SIDE: f32 = 4.0;
/// Of the checkerboard behind the paint, in points.
const CELL: f32 = 6.0;

/// Small pictures of what is painted on each layer, for the layers panel.
#[derive(Default)]
pub struct LayerPictures {
    /// Those with paint. They belong to the renderer.
    textures: HashMap<LayerId, TextureId>,
    /// Two by two cells, repeated.
    checks: Option<TextureHandle>,
    /// In rows that can be seen, as of the last run.
    visible: Vec<LayerId>,
    /// In rows close to those.
    near: Vec<LayerId>,
    /// In pixels, as the panel shows them.
    size: (u32, u32),
    /// The layer that is on its way to another place in the list.
    pub(crate) dragged: Option<LayerId>,
}

impl LayerPictures {
    /// Before anything is shown.
    pub fn start_run(&mut self) {
        self.visible.clear();
        self.near.clear();
    }

    /// Whether the panel is on screen.
    pub fn are_wanted(&self) -> bool {
        !self.visible.is_empty()
    }

    /// The whole canvas, as large as it fits into `room`. `row` is what can be scrolled away.
    /// Masks are dark where they hide something. Returns where it is, if it can be seen.
    pub fn show(
        &mut self,
        ui: &Ui,
        row: Rect,
        room: Rect,
        layer: LayerId,
        canvas: CanvasSize,
        is_mask: bool,
    ) -> Option<Rect> {
        // Folders have none, so there may only be some close to what can be seen.
        let scale = ui.ctx().pixels_per_point();
        self.size = fitted(canvas, room.width() * scale, LEAST_SIDE * scale);
        let clip = ui.clip_rect();
        if !row.intersects(clip) {
            if row.intersects(clip.expand2(vec2(0.0, AHEAD * row.height()))) {
                self.near.push(layer);
            }
            return None;
        }
        self.visible.push(layer);
        let size = vec2(self.size.0 as f32, self.size.1 as f32) / scale;
        let min = (room.center() - size * 0.5).round_to_pixels(scale);
        let rect = Rect::from_min_size(min, size);
        let checks = self.checks.get_or_insert_with(|| {
            let [light, dark] = [242, 204].map(Color32::from_gray);
            let image = ColorImage::new([2, 2], vec![light, dark, dark, light]);
            let options = TextureOptions::NEAREST_REPEAT;
            ui.ctx().load_texture("checkerboard", image, options)
        });
        let cell = (CELL * scale).round() / scale;
        let repeats = (size / (2.0 * cell)).to_pos2();
        let painter = ui.painter();
        let whole = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        let cells = Rect::from_min_max(pos2(0.0, 0.0), repeats);
        if is_mask {
            // They are black paint, on white.
            painter.rect_filled(rect, CornerRadius::ZERO, Color32::WHITE);
        } else {
            painter.image(checks.id(), rect, cells, Color32::WHITE);
        }
        if let Some(&texture) = self.textures.get(&layer) {
            painter.image(texture, rect, whole, Color32::WHITE);
        }
        let line = Stroke::new(1.0, Color32::from_gray(110));
        painter.rect_stroke(rect, CornerRadius::ZERO, line, StrokeKind::Outside);
        Some(rect)
    }
}

/// The size of a picture of the canvas whose longer side is `side`.
fn fitted(canvas: CanvasSize, side: f32, least: f32) -> (u32, u32) {
    let zoom = side / canvas.width.max(canvas.height) as f32;
    let fit = |length: u32| (length as f32 * zoom).max(least).round().max(1.0) as u32;
    (fit(canvas.width), fit(canvas.height))
}

impl AppUi {
    /// Make a few of the pictures that the layers panel is missing. Returns whether there has to
    /// be another frame, to show them or to go on.
    pub fn update_layer_pictures(&mut self, renderer: &mut Renderer) -> bool {
        let pictures = &mut self.layer_pictures;
        let wanted = [pictures.visible.as_slice(), &pictures.near].concat();
        let progress = renderer.update_previews(pictures.size, &wanted);
        if progress.changed {
            pictures.textures = renderer.previews().collect();
            self.invalidate();
        }
        progress.changed || progress.more
    }

    /// They belong to a canvas that is gone.
    pub(crate) fn forget_layer_pictures(&mut self, renderer: &mut Renderer) {
        renderer.forget_previews();
        self.layer_pictures.textures.clear();
        self.layer_pictures.start_run();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_keep_the_proportions_of_the_canvas() {
        let fit = |w, h| fitted(CanvasSize::new(w, h), 96.0, 8.0);
        assert_eq!(fit(1000, 1000), (96, 96));
        assert_eq!(fit(2000, 1000), (96, 48));
        assert_eq!(fit(300, 400), (72, 96));
        assert_eq!(fit(16, 16), (96, 96));
        assert_eq!(fit(8192, 16), (96, 8));
        assert_eq!(fit(16, 8192), (8, 96));
    }
}
