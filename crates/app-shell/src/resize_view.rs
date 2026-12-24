//! The window that asks how large the picture should be.

use crate::gallery_view::main_button;
use crate::new_canvas::SIDES;
use crate::ui::{ACCENT, look, surface_frame, toggle_button};
use core_engine::CanvasSize;
use egui::{Rect, RichText, vec2};
use std::collections::HashMap;

const WIDTH: f32 = 320.0;

pub struct ResizeForm {
    /// Of the canvas as it is, while this is open.
    before: Option<CanvasSize>,
    sides: [f64; 2],
    keep: bool,
}

impl Default for ResizeForm {
    fn default() -> Self {
        Self {
            before: None,
            sides: [1.0; 2],
            keep: true,
        }
    }
}

impl ResizeForm {
    pub fn open(&mut self, canvas: CanvasSize) {
        self.before = Some(canvas);
        self.keep = true;
        self.scale(canvas, 1.0);
    }

    /// Returns whether it was open.
    pub fn close(&mut self) -> bool {
        self.before.take().is_some()
    }

    pub fn is_open(&self) -> bool {
        self.before.is_some()
    }

    fn scale(&mut self, before: CanvasSize, scale: f64) {
        self.sides = [before.width, before.height].map(|v| (v as f64 * scale).round().max(1.0));
    }

    fn size(&self, before: CanvasSize) -> Option<CanvasSize> {
        let [width, height] = self.sides.map(|side| side.round() as u32);
        let size = CanvasSize::new(width.max(1), height.max(1));
        let fits = SIDES.contains(&width) && SIDES.contains(&height);
        // Pictures from elsewhere can be larger, and may stay so.
        (fits || size == before).then_some(size)
    }

    /// One side was changed, so the other one follows.
    fn follow(&mut self, before: CanvasSize, changed: usize) {
        if self.keep {
            let old = [before.width as f64, before.height as f64];
            let other = 1 - changed;
            let scale = self.sides[changed] / old[changed];
            self.sides[other] = (old[other] * scale).round().max(1.0);
        }
    }

    /// Returns the new size once the user is done.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        canvas: CanvasSize,
        rects: &mut HashMap<&'static str, Rect>,
    ) -> Option<CanvasSize> {
        if self.before.is_some_and(|before| before != canvas) {
            self.close();
        }
        let before = self.before?;
        // Enter also ends typing, and that is all it should do then.
        let typing = ctx.text_edit_focused();
        let mut done = !typing && ctx.input(|i| i.key_pressed(egui::Key::Enter));
        let modal = egui::Modal::new(egui::Id::unique("resize"))
            .frame(surface_frame().inner_margin(16))
            .show(ctx, |ui| {
                let look = look(ui);
                let height = look.touch.max(36.0);
                ui.set_width(WIDTH);
                ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                ui.label(RichText::new("Resize the picture").size(20.0));
                ui.horizontal(|ui| {
                    for (i, name) in ["new width", "new height"].into_iter().enumerate() {
                        if i > 0 {
                            ui.label("x");
                        }
                        let least = *SIDES.start() as f64;
                        let field = egui::DragValue::new(&mut self.sides[i])
                            .range(least..=*SIDES.end() as f64)
                            // The other side may not fit, and has to say so.
                            .clamp_existing_to_range(false)
                            .speed(4.0)
                            .max_decimals(0)
                            .update_while_editing(false);
                        let response = ui.add_sized(vec2(96.0, height), field);
                        rects.insert(name, response.rect);
                        if response.changed() {
                            self.sides[i] = self.sides[i].round();
                            self.follow(before, i);
                        }
                    }
                    ui.label("pixels");
                });
                let text = if self.keep {
                    "Keep proportions: on"
                } else {
                    "Keep proportions: off"
                };
                let keep = toggle_button(ui, self.keep, text, vec2(WIDTH, height));
                rects.insert("keep proportions", keep.rect);
                if keep.clicked() {
                    self.keep = !self.keep;
                    self.follow(before, 0);
                }
                ui.horizontal(|ui| {
                    let quarter = ((WIDTH - 24.0) / 4.0).floor();
                    for (name, text, scale) in [
                        ("size 50", "50 %", 0.5),
                        ("size 75", "75 %", 0.75),
                        ("size 150", "150 %", 1.5),
                        ("size 200", "200 %", 2.0),
                    ] {
                        ui.spacing_mut().button_padding.x = 4.0;
                        let button = egui::Button::new(text).min_size(vec2(quarter, height));
                        let response = ui.add(button);
                        rects.insert(name, response.rect);
                        if response.clicked() {
                            self.scale(before, scale);
                        }
                    }
                });
                let size = self.size(before);
                // Always two lines, so that nothing jumps.
                let lines = ui.text_style_height(&egui::TextStyle::Body) * 2.0 + 2.0;
                ui.allocate_ui(vec2(WIDTH, lines), |ui| {
                    ui.set_min_height(lines);
                    ui.label(self.explain(before, size));
                });
                ui.horizontal(|ui| {
                    // Even if nothing changed yet: what was typed only counts once the field
                    // is left, which can be by pressing this.
                    let valid = size.is_some();
                    let button = ui.add_enabled_ui(valid, |ui| main_button(ui, "Resize", 140.0));
                    rects.insert("resize", button.inner.rect);
                    done |= button.inner.clicked();
                    done &= valid;
                    let button = egui::Button::new("Cancel").min_size(vec2(90.0, look.main));
                    let cancel = ui.add(button);
                    rects.insert("cancel resize", cancel.rect);
                    if cancel.clicked() {
                        ui.close();
                    }
                });
            });
        if done {
            let size = self.size(before);
            self.close();
            return size.filter(|size| *size != before);
        }
        if modal.should_close() {
            self.close();
        }
        None
    }

    fn explain(&self, before: CanvasSize, size: Option<CanvasSize>) -> RichText {
        let CanvasSize { width, height } = before;
        let now = format!("It is {width} x {height} pixels now");
        match size {
            None => {
                let [width, height] = self.sides;
                let (least, most) = (SIDES.start(), SIDES.end());
                RichText::new(format!(
                    "{width} x {height} pixels does not work. Each side can have {least} to {most}."
                ))
                .color(ACCENT)
            }
            Some(size) if size == before => RichText::new(format!("{now}.")),
            Some(size) => {
                let share = (size.width as f64 / width as f64 * 100.0).round();
                let same = self.keep;
                let share = if same {
                    format!(", which is {share} % of that")
                } else {
                    String::new()
                };
                RichText::new(format!(
                    "{now}, and will be {} x {}{share}.",
                    size.width, size.height
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_other_side_follows() {
        let before = CanvasSize::new(3000, 2000);
        let mut form = ResizeForm::default();
        form.open(before);
        assert_eq!(form.size(before), Some(before));
        form.sides[1] = 1000.0;
        form.follow(before, 1);
        assert_eq!(form.size(before), Some(CanvasSize::new(1500, 1000)));
        form.sides[0] = 1.0;
        form.follow(before, 0);
        assert_eq!(form.size(before), None);
        form.keep = false;
        form.sides = [100.0, 8192.0];
        form.follow(before, 0);
        assert_eq!(form.size(before), Some(CanvasSize::new(100, 8192)));
        form.sides[0] = 8193.0;
        assert_eq!(form.size(before), None);
        // Going back and forth always starts from the picture.
        form.scale(before, 0.5);
        form.scale(before, 2.0);
        assert_eq!(form.size(before), Some(CanvasSize::new(6000, 4000)));
    }
}
