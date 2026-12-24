use crate::gallery_view::DIM;
use crate::ui::{ACCENT, RAISED, TEXT, color32, look, surface_frame, toggle_button};
use core_engine::{Background, CanvasSize};
use egui::{
    Align, Align2, Color32, CornerRadius, Layout, Rect, RichText, Sense, Stroke, StrokeKind, Ui,
    vec2,
};
use serde::{Deserialize, Serialize};
use std::ops::RangeInclusive;

/// Pixels each way.
pub(crate) const SIDES: RangeInclusive<u32> = 16..=8192;
const DPI: RangeInclusive<u32> = 36..=1200;
const COLUMN: f32 = 300.0;
const ROW: f32 = 40.0;
const MAX_OWN: usize = 50;
/// In any unit. Far more than fits, but small enough to calculate with.
const MAX_TYPED: f64 = 1e6;

/// What the user wants to start with.
#[derive(Clone, Debug, PartialEq)]
pub struct NewCanvas {
    /// May be empty.
    pub name: String,
    pub size: CanvasSize,
    pub background: Background,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Unit {
    #[default]
    Pixels,
    Millimeters,
    Centimeters,
    Inches,
}

impl Unit {
    const ALL: [Self; 4] = [
        Self::Pixels,
        Self::Millimeters,
        Self::Centimeters,
        Self::Inches,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Pixels => "pixels",
            Self::Millimeters => "mm",
            Self::Centimeters => "cm",
            Self::Inches => "inches",
        }
    }

    /// Pixels in one of these.
    fn pixels(self, dpi: u32) -> f64 {
        match self {
            Self::Pixels => 1.0,
            Self::Millimeters => dpi as f64 / 25.4,
            Self::Centimeters => dpi as f64 / 2.54,
            Self::Inches => dpi as f64,
        }
    }
}

/// Settings for a canvas.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Plan {
    /// Of these settings, not of the artwork.
    pub name: String,
    pub sides: [f64; 2],
    pub unit: Unit,
    /// Only matters if the unit is not pixels.
    pub dpi: u32,
    /// sRGB.
    pub color: [u8; 3],
    pub transparent: bool,
}

impl Default for Plan {
    fn default() -> Self {
        Self {
            name: String::new(),
            sides: [3000.0, 2000.0],
            unit: Unit::Pixels,
            dpi: 300,
            color: [255; 3],
            transparent: false,
        }
    }
}

impl Plan {
    /// Files can be changed by hand.
    fn tidy(&mut self) {
        self.dpi = self.dpi.clamp(*DPI.start(), *DPI.end());
        if self.sides.iter().any(|side| side.is_nan() || *side <= 0.0) {
            self.sides = Self::default().sides;
        }
        self.sides = self.sides.map(|side| side.min(MAX_TYPED));
    }

    /// Whatever comes out, even if there cannot be a canvas like that.
    fn pixels(&self) -> [u32; 2] {
        // Too large numbers end up at the largest integer.
        self.sides
            .map(|side| (side * self.unit.pixels(self.dpi)).round() as u32)
    }

    fn size(&self) -> Option<CanvasSize> {
        let [width, height] = self.pixels();
        let fits = SIDES.contains(&width) && SIDES.contains(&height);
        fits.then(|| CanvasSize::new(width, height))
    }

    /// The canvas stays as large as it is.
    fn set_unit(&mut self, unit: Unit) {
        if unit == self.unit {
            return;
        }
        let factor = self.unit.pixels(self.dpi) / unit.pixels(self.dpi);
        self.sides = self.sides.map(|side| side * factor);
        self.unit = unit;
        if unit == Unit::Pixels {
            self.sides = self.sides.map(f64::round);
        }
    }

    fn is_same_size(&self, other: &Self) -> bool {
        let sorted = |plan: &Self| {
            let mut pixels = plan.pixels();
            pixels.sort();
            pixels
        };
        sorted(self) == sorted(other)
    }

    fn background(&self) -> Background {
        Background {
            color: self.color.map(|v| v as f32 / 255.0),
            visible: !self.transparent,
        }
    }

    /// For example "210 x 297 mm".
    fn describe(&self) -> String {
        let number = |v: f64| {
            let text = format!("{v:.1}");
            text.strip_suffix(".0").unwrap_or(&text).to_string()
        };
        let [width, height] = self.sides.map(number);
        match self.unit {
            Unit::Pixels => format!("{width} x {height}"),
            unit => format!("{width} x {height} {}", unit.name()),
        }
    }
}

/// What is remembered between runs.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CanvasSettings {
    pub last: Plan,
    /// Made by the user.
    pub own: Vec<Plan>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Group {
    Own,
    #[default]
    Basic,
    Screen,
    Paper,
    Online,
}

impl Group {
    fn plans(self) -> Vec<Plan> {
        let pixels = |list: &[(&str, f64, f64)]| {
            let plan = |&(name, width, height): &(&str, _, _)| Plan {
                name: name.into(),
                sides: [width, height],
                ..Plan::default()
            };
            list.iter().map(plan).collect::<Vec<_>>()
        };
        match self {
            Group::Own => Vec::new(),
            Group::Basic => pixels(&[
                ("Picture", 3000.0, 2000.0),
                ("Large picture", 4500.0, 3000.0),
                ("Square", 2048.0, 2048.0),
                ("Large square", 4096.0, 4096.0),
                ("Sketch", 1600.0, 1200.0),
            ]),
            Group::Screen => pixels(&[
                ("Full HD", 1920.0, 1080.0),
                ("Quad HD", 2560.0, 1440.0),
                ("4K", 3840.0, 2160.0),
                ("Tablet", 2560.0, 1600.0),
                ("Phone", 1080.0, 2400.0),
            ]),
            Group::Online => pixels(&[
                ("Square post", 1080.0, 1080.0),
                ("Upright post", 1080.0, 1350.0),
                ("Story", 1080.0, 1920.0),
                ("Video cover", 1280.0, 720.0),
                ("Banner", 1500.0, 500.0),
            ]),
            Group::Paper => {
                let mut plans = pixels(&[
                    ("A5", 148.0, 210.0),
                    ("A4", 210.0, 297.0),
                    ("A3", 297.0, 420.0),
                    ("B5, for manga", 182.0, 257.0),
                    ("Letter", 8.5, 11.0),
                    ("Postcard", 6.0, 4.0),
                ]);
                for plan in &mut plans {
                    let metric = plan.sides[0] > 20.0;
                    plan.unit = if metric {
                        Unit::Millimeters
                    } else {
                        Unit::Inches
                    };
                }
                plans
            }
        }
    }
}

/// The window that asks what a new canvas should be like.
#[derive(Default)]
pub struct CanvasForm {
    open: bool,
    /// Of the artwork.
    name: String,
    settings: CanvasSettings,
    changed: bool,
    group: Group,
    /// Where things are, for tests.
    rects: Vec<(String, Rect)>,
}

impl CanvasForm {
    pub fn set_settings(&mut self, mut settings: CanvasSettings) {
        settings.last.tidy();
        settings.own.iter_mut().for_each(Plan::tidy);
        if !settings.own.is_empty() {
            self.group = Group::Own;
        }
        self.settings = settings;
    }

    /// Everything else stays as the user left it.
    pub fn set_own(&mut self, mut own: Vec<Plan>) {
        own.iter_mut().for_each(Plan::tidy);
        self.settings.own = own;
    }

    /// If they should be saved.
    pub fn take_changes(&mut self) -> Option<CanvasSettings> {
        std::mem::take(&mut self.changed).then(|| self.settings.clone())
    }

    pub fn open(&mut self) {
        self.open = true;
        self.name.clear();
    }

    /// Returns whether it was open.
    pub fn close(&mut self) -> bool {
        std::mem::take(&mut self.open)
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn find(&self, name: &str) -> Option<egui::Pos2> {
        let (_, rect) = self.rects.iter().find(|(known, _)| known == name)?;
        Some(rect.center())
    }

    pub(crate) fn targets(&self) -> Vec<(String, Rect)> {
        self.rects.clone()
    }

    fn mark(&mut self, name: impl Into<String>, rect: Rect) {
        self.rects.push((name.into(), rect));
    }

    /// Returns what to make once the user is done.
    pub fn show(&mut self, ctx: &egui::Context) -> Option<NewCanvas> {
        self.rects.clear();
        if !self.open {
            return None;
        }
        let screen = ctx.content_rect();
        let mut done = false;
        let modal = egui::Modal::new(egui::Id::unique("new canvas"))
            .frame(surface_frame().inner_margin(20))
            .show(ctx, |ui| {
                let look = look(ui);
                let col_w = if look.tablet { 340.0 } else { COLUMN };
                let wide = screen.width() >= 2.0 * col_w + 100.0;
                if look.tablet {
                    ui.spacing_mut().button_padding.x = 10.0;
                }
                ui.label(RichText::new("New canvas").size(22.0));
                ui.add_space(4.0);
                let max_h = (screen.height() - 170.0).max(120.0);
                let scroll = egui::ScrollArea::vertical()
                    .scroll_source(egui::scroll_area::ScrollSource::ALL)
                    .max_height(max_h)
                    .show(ui, |ui| {
                        if wide {
                            ui.horizontal_top(|ui| {
                                column(ui, col_w, |ui| self.choose(ui, col_w));
                                ui.add_space(20.0);
                                column(ui, col_w, |ui| self.adjust(ui, col_w));
                            });
                        } else {
                            column(ui, col_w, |ui| {
                                self.adjust(ui, col_w);
                                ui.separator();
                                self.choose(ui, col_w);
                            });
                        }
                    });
                if scroll.content_size.y > scroll.inner_rect.height() + 1.0
                    && scroll.inner_rect.height() + 1.0 < max_h
                {
                    ui.ctx().request_repaint();
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let valid = self.settings.last.size().is_some();
                    let create = ui.add_enabled_ui(valid, |ui| {
                        crate::gallery_view::main_button(ui, "Create", 140.0)
                    });
                    self.mark("create", create.inner.rect);
                    done = create.inner.clicked() && valid;
                    let cancel =
                        ui.add(egui::Button::new("Cancel").min_size(vec2(90.0, look.main)));
                    self.mark("cancel new canvas", cancel.rect);
                    if cancel.clicked() {
                        ui.close();
                    }
                });
            });
        if done {
            self.open = false;
            self.changed = true;
            let plan = &self.settings.last;
            return plan.size().map(|size| NewCanvas {
                name: self.name.trim().into(),
                size,
                background: plan.background(),
            });
        }
        if modal.should_close() {
            self.open = false;
        }
        None
    }

    /// Ready-made sizes.
    fn choose(&mut self, ui: &mut Ui, col_w: f32) {
        let look = look(ui);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for (group, name) in [
                (Group::Own, "Mine"),
                (Group::Basic, "Basic"),
                (Group::Screen, "Screen"),
                (Group::Paper, "Paper"),
                (Group::Online, "Online"),
            ] {
                let response = if look.tablet {
                    ui.add(
                        egui::Button::selectable(self.group == group, name)
                            .min_size(vec2(48.0, 48.0)),
                    )
                } else {
                    ui.selectable_label(self.group == group, name)
                };
                self.mark(name, response.rect);
                if response.clicked() {
                    self.group = group;
                }
            }
        });
        let own = self.group == Group::Own;
        let plans = if own {
            self.settings.own.clone()
        } else {
            self.group.plans()
        };
        if plans.is_empty() {
            ui.label("Set up a canvas the way you like it, then press \"Keep these settings\".");
        }
        let mut removed = None;
        for (index, plan) in plans.iter().enumerate() {
            let chosen = if own {
                Plan {
                    name: plan.name.clone(),
                    ..self.settings.last.clone()
                } == *plan
            } else {
                self.settings.last.is_same_size(plan)
            };
            let (clicked, remove) = self.plan_row(ui, col_w, plan, chosen, own);
            if remove {
                removed = Some(index);
            } else if clicked {
                let last = &mut self.settings.last;
                *last = if own {
                    plan.clone()
                } else {
                    Plan {
                        color: last.color,
                        transparent: last.transparent,
                        ..plan.clone()
                    }
                };
            }
        }
        if let Some(index) = removed {
            self.settings.own.remove(index);
            self.changed = true;
        }
    }

    /// Returns whether it was chosen, and whether it should go.
    fn plan_row(
        &mut self,
        ui: &mut Ui,
        col_w: f32,
        plan: &Plan,
        chosen: bool,
        own: bool,
    ) -> (bool, bool) {
        let row_h = if look(ui).tablet { 48.0 } else { ROW };
        let (rect, response) = ui.allocate_exact_size(vec2(col_w, row_h), Sense::click());
        self.mark(plan.name.clone(), rect);
        let cross = Rect::from_min_size(rect.right_top() - vec2(row_h, 0.0), vec2(row_h, row_h));
        let remove = own.then(|| ui.interact(cross, response.id.with("remove"), Sense::click()));
        let painter = ui.painter();
        if chosen || response.hovered() {
            let fill = if chosen {
                ACCENT.gamma_multiply(0.28)
            } else {
                RAISED
            };
            painter.rect_filled(rect, CornerRadius::same(8), fill);
        }
        // Its shape.
        let room = Rect::from_min_size(rect.min, vec2(row_h, row_h)).shrink(8.0);
        let [width, height] = plan.sides.map(|side| side.max(1.0) as f32);
        let scale = room.width() / width.max(height);
        let shape = vec2(width, height) * scale;
        let shape = Rect::from_center_size(room.center(), shape.max(vec2(5.0, 5.0)));
        let line = Stroke::new(1.5, if chosen { ACCENT } else { TEXT });
        painter.rect_stroke(shape, CornerRadius::same(2), line, StrokeKind::Inside);
        let font = |size| egui::FontId::proportional(size);
        let details = plan.describe();
        let right = if own {
            cross.left()
        } else {
            rect.right() - 8.0
        };
        let faint = TEXT.gamma_multiply(0.65);
        let at = egui::pos2(right, rect.center().y);
        let details = painter.text(at, Align2::RIGHT_CENTER, details, font(12.5), faint);
        let left = room.right() + 12.0;
        let name = egui::text::LayoutJob::simple_singleline(plan.name.clone(), font(14.0), TEXT);
        let name = egui::text::LayoutJob {
            wrap: egui::text::TextWrapping::truncate_at_width(details.left() - left - 8.0),
            ..name
        };
        let name = painter.layout_job(name);
        let at = egui::pos2(left, rect.center().y - name.size().y * 0.5);
        painter.galley(at, name, TEXT);
        let mut gone = false;
        if let Some(remove) = remove {
            let color = if remove.hovered() { ACCENT } else { faint };
            let middle = cross.center();
            for way in [vec2(4.0, 4.0), vec2(4.0, -4.0)] {
                painter.line_segment([middle - way, middle + way], Stroke::new(1.5, color));
            }
            self.mark(format!("remove {}", plan.name), cross);
            gone = remove.on_hover_text("Forget these settings").clicked();
        }
        (response.clicked(), gone)
    }

    fn adjust(&mut self, ui: &mut Ui, col_w: f32) {
        let look = look(ui);
        self.preview(ui, col_w);
        let name = egui::TextEdit::singleline(&mut self.name)
            .hint_text("Name, if you have one already")
            .desired_width(f32::INFINITY)
            .margin(look.field_margin.unwrap_or(vec2(10.0, 8.0)));
        let response = ui.add(name);
        self.mark("artwork name", response.rect);

        ui.horizontal(|ui| {
            let plan = &mut self.settings.last;
            let factor = plan.unit.pixels(plan.dpi);
            let range = *SIDES.start() as f64 / factor..=*SIDES.end() as f64 / factor;
            // The number is taken over as it is shown, so it has to be exact to the pixel.
            let decimals = match plan.unit {
                Unit::Pixels => 0,
                Unit::Millimeters => 2,
                Unit::Centimeters => 3,
                Unit::Inches => 4,
            };
            let field_size = if look.tablet {
                vec2(84.0, 48.0)
            } else {
                vec2(78.0, 36.0)
            };
            let mut marks = Vec::new();
            for (i, (side, name)) in plan.sides.iter_mut().zip(["width", "height"]).enumerate() {
                if i > 0 {
                    ui.label("x");
                }
                let field = egui::DragValue::new(side)
                    .range(range.clone())
                    // Changing the resolution must not change the proportions.
                    .clamp_existing_to_range(false)
                    .speed(8.0 / factor)
                    .max_decimals(decimals)
                    // Otherwise typing 1000 would start with 16.
                    .update_while_editing(false);
                let response = ui.add_sized(field_size, field);
                marks.push((name, response.on_hover_text(name).rect));
            }
            let mut unit = plan.unit;
            let menu = egui::ComboBox::from_id_salt("unit")
                .selected_text(unit.name())
                .width(if look.tablet { 96.0 } else { 84.0 })
                .show_ui(ui, |ui| {
                    for other in Unit::ALL {
                        let response = ui.selectable_value(&mut unit, other, other.name());
                        marks.push((other.name(), response.rect));
                    }
                });
            marks.push(("unit", menu.response.rect));
            plan.set_unit(unit);
            for (name, rect) in marks {
                self.mark(name, rect);
            }
        });
        if self.settings.last.unit != Unit::Pixels {
            ui.horizontal(|ui| {
                let dpi = &mut self.settings.last.dpi;
                let field = egui::DragValue::new(dpi)
                    .range(DPI)
                    .suffix(" dpi")
                    .update_while_editing(false);
                let dpi_size = if look.tablet {
                    vec2(84.0, 48.0)
                } else {
                    vec2(78.0, 32.0)
                };
                let field = ui.add_sized(dpi_size, field);
                for usual in [72, 150, 300, 600] {
                    let clicked = if look.tablet {
                        ui.add(
                            egui::Button::selectable(*dpi == usual, usual.to_string())
                                .min_size(vec2(48.0, 48.0)),
                        )
                        .clicked()
                    } else {
                        ui.selectable_label(*dpi == usual, usual.to_string())
                            .clicked()
                    };
                    if clicked {
                        *dpi = usual;
                    }
                }
                self.mark("dpi", field.rect);
            });
        }
        ui.horizontal(|ui| {
            let [width, height] = self.settings.last.pixels();
            let orient_h = if look.tablet { 48.0 } else { 34.0 };
            for (name, on) in [("Upright", height > width), ("Sideways", width > height)] {
                let response = toggle_button(ui, on, name, vec2(92.0, orient_h));
                self.mark(name, response.rect);
                if response.clicked() && !on {
                    self.settings.last.sides.swap(0, 1);
                }
            }
        });
        self.background(ui);

        let plan = &self.settings.last;
        let [width, height] = plan.pixels();
        if plan.size().is_some() {
            let millions = width as f64 * height as f64 / 1e6;
            ui.label(format!(
                "{width} x {height} pixels, {millions:.1} megapixels"
            ));
        } else {
            let (least, most) = (SIDES.start(), SIDES.end());
            let text = format!(
                "{width} x {height} pixels does not work. Each side can have {least} to {most}."
            );
            ui.label(RichText::new(text).color(ACCENT));
        }
        let known = self.settings.own.iter().any(|own| {
            let name = plan.name.clone();
            Plan {
                name,
                ..own.clone()
            } == *plan
        });
        let room = self.settings.own.len() < MAX_OWN && plan.size().is_some() && !known;
        let keep = ui.add_enabled(room, egui::Button::new("Keep these settings"));
        self.mark("keep settings", keep.rect);
        if keep
            .on_hover_text("They will be under \"Mine\", with the name from above")
            .clicked()
        {
            let typed = self.name.trim();
            let name = if typed.is_empty() {
                format!("Mine {}", self.settings.own.len() + 1)
            } else {
                typed.into()
            };
            let plan = self.settings.last.clone();
            self.settings.own.push(Plan { name, ..plan });
            self.group = Group::Own;
            self.changed = true;
        }
        if look.tablet {
            ui.label(
                RichText::new("They will be under \"Mine\".")
                    .size(13.0)
                    .color(DIM),
            );
        }
    }

    /// What it will look like.
    fn preview(&self, ui: &mut Ui, col_w: f32) {
        let h = if look(ui).tablet { 96.0 } else { 120.0 };
        let (room, _) = ui.allocate_exact_size(vec2(col_w, h), Sense::hover());
        let plan = &self.settings.last;
        let [width, height] = plan.pixels().map(|side| side.max(1) as f32);
        let scale = (room.width() / width).min(room.height() / height);
        let shape = (vec2(width, height) * scale).max(vec2(3.0, 3.0));
        let rect = Rect::from_center_size(room.center(), shape);
        let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
        if plan.transparent {
            painter.rect_filled(rect, 0.0, Color32::from_gray(235));
            const SQUARE: f32 = 8.0;
            let across = (rect.width() / SQUARE).ceil() as u32;
            for y in 0..(rect.height() / SQUARE).ceil() as u32 {
                for x in (y % 2..across).step_by(2) {
                    let at = rect.min + vec2(x as f32, y as f32) * SQUARE;
                    let square = Rect::from_min_size(at, vec2(SQUARE, SQUARE));
                    painter.rect_filled(square, 0.0, Color32::from_gray(200));
                }
            }
        } else {
            let [r, g, b] = plan.color;
            painter.rect_filled(rect, 0.0, Color32::from_rgb(r, g, b));
        }
        let line = Stroke::new(1.0, TEXT.gamma_multiply(0.4));
        ui.painter()
            .rect_stroke(rect, 0.0, line, StrokeKind::Outside);
    }

    fn background(&mut self, ui: &mut Ui) {
        let look = look(ui);
        ui.label("Paper colour");
        let cell = if look.tablet { 48.0 } else { 32.0 };
        let draw_row = |ui: &mut Ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            for (name, color) in [
                ("White", [255, 255, 255]),
                ("Cream", [250, 243, 226]),
                ("Grey", [128, 128, 128]),
                ("Black", [0, 0, 0]),
            ] {
                let plan = &self.settings.last;
                let chosen = !plan.transparent && plan.color == color;
                let (rect, response) = ui.allocate_exact_size(vec2(cell, cell), Sense::click());
                let line = if chosen {
                    Stroke::new(2.5, ACCENT)
                } else {
                    Stroke::new(1.0, Color32::from_rgb(110, 110, 120))
                };
                ui.painter().rect(
                    rect.shrink(3.0),
                    CornerRadius::same(7),
                    color32(color.map(|v| v as f32 / 255.0)),
                    line,
                    StrokeKind::Outside,
                );
                self.mark(name, rect);
                if response.on_hover_text(name).clicked() {
                    (self.settings.last.color, self.settings.last.transparent) = (color, false);
                }
            }
            if !look.tablet {
                ui.label("or");
            }
            let mut color = self.settings.last.color;
            if look.tablet {
                ui.spacing_mut().interact_size = vec2(48.0, 48.0);
            }
            let any = ui.color_edit_button_srgb(&mut color);
            self.mark("any colour", any.rect);
            any.on_hover_text("Any colour");
            if color != self.settings.last.color {
                (self.settings.last.color, self.settings.last.transparent) = (color, false);
            }
            let none_size = if look.tablet {
                vec2(48.0, 48.0)
            } else {
                egui::Vec2::ZERO
            };
            let none = toggle_button(ui, self.settings.last.transparent, "None", none_size);
            self.mark("no paper", none.rect);
            if none.on_hover_text("See-through").clicked() {
                self.settings.last.transparent = !self.settings.last.transparent;
            }
        };
        if look.tablet {
            ui.horizontal_wrapped(draw_row);
        } else {
            ui.horizontal(draw_row);
        }
    }
}

fn column(ui: &mut Ui, width: f32, content: impl FnOnce(&mut Ui)) {
    let layout = Layout::top_down(Align::LEFT);
    ui.allocate_ui_with_layout(vec2(width, 0.0), layout, |ui| {
        ui.set_width(width);
        ui.spacing_mut().item_spacing.y = 10.0;
        content(ui);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn units_and_resolutions_give_the_right_pixels() {
        let paper = Group::Paper.plans();
        let pixels = |name: &str| paper.iter().find(|p| p.name == name).unwrap().pixels();
        assert_eq!(pixels("A4"), [2480, 3508]);
        assert_eq!(pixels("Letter"), [2550, 3300]);
        let mut plan = paper[1].clone();
        for unit in Unit::ALL.into_iter().chain([Unit::Millimeters]) {
            plan.set_unit(unit);
            assert_eq!(plan.pixels(), [2480, 3508], "{unit:?}");
        }
        plan.dpi = 150;
        assert_eq!(plan.pixels(), [1240, 1754]);
        plan.dpi = 1200;
        assert_eq!(plan.size(), None, "too large");
        for sides in [[f64::MAX, 100.0], [-5.0, 100.0], [0.0, 0.0]] {
            let plan = Plan {
                sides,
                ..Plan::default()
            };
            assert_eq!(plan.size(), None);
        }
    }

    #[test]
    fn odd_settings_do_no_harm() {
        let odd = |sides, dpi| Plan {
            sides,
            dpi,
            ..Plan::default()
        };
        let mut form = CanvasForm::default();
        form.set_settings(CanvasSettings {
            last: odd([3000.0, 2000.0], 0),
            own: vec![odd([f64::MAX, 1.0], 9999), odd([f64::NAN, -1.0], 300)],
        });
        let settings = &mut form.settings;
        for plan in settings.own.iter_mut().chain([&mut settings.last]) {
            for unit in Unit::ALL {
                plan.set_unit(unit);
                assert!(plan.sides.iter().all(|s| s.is_finite() && *s > 0.0));
            }
        }
        let text = serde_json::to_string(settings).unwrap();
        assert!(serde_json::from_str::<CanvasSettings>(&text).is_ok());
    }

    #[test]
    fn all_ready_made_sizes_work() {
        for group in [Group::Basic, Group::Screen, Group::Paper, Group::Online] {
            let plans = group.plans();
            assert!(plans.len() >= 5);
            for plan in plans {
                assert!(plan.size().is_some(), "{}", plan.name);
            }
        }
    }
}
