use crate::brush_preview::{STROKE_SIZE, STROKES_PER_FRAME, for_preview};
use crate::gallery_view::{DIM, EDGE, GAP, PAGE, fill, fit, main_button};
use crate::ui::{ACCENT, RAISED, SURFACE, TEXT, brush_settings, list, look, remove_button};
use crate::ui::{percent, swipeable_setting, tip_settings};
use crate::{App, FileRequest};
use brush_engine::Brush;
use brush_io::BrushId;
use document_io::Picture;
use egui::{
    Align, Align2, Color32, ColorImage, CornerRadius, Layout, Pos2, Rect, RichText, Sense, Stroke,
    StrokeKind, TextureHandle, TextureOptions, Ui, UiBuilder, pos2, vec2,
};
use std::collections::HashMap;

const CARD: f32 = 230.0;
const DETAILS: f32 = 330.0;
const SHEET: f32 = 124.0;
const MAX_NAME: usize = 80;
pub const IMPORT_HINT: &str =
    "Brushes from Photoshop and Procreate, ibis Paint backups, or pictures to use as tips";
/// Sample strokes kept on the GPU, 0.3 MB each.
const MAX_STROKES: usize = 150;

struct Sample {
    /// What it was drawn with.
    brush: Brush,
    texture: TextureHandle,
    last_used: u64,
}

/// Sample strokes of brushes.
#[derive(Default)]
pub struct Strokes {
    samples: HashMap<BrushId, Sample>,
    wanted: Vec<(BrushId, Brush)>,
    runs: u64,
}

impl Strokes {
    /// Before anything is shown.
    pub fn start_run(&mut self) {
        self.runs += 1;
        self.wanted.clear();
    }

    /// Asks for it if it is not there yet or if the brush has changed. Until then the old one
    /// has to do.
    pub fn get(&mut self, id: BrushId, brush: &Brush) -> Option<TextureHandle> {
        let brush = for_preview(brush);
        let sample = self.samples.get_mut(&id);
        if sample.as_ref().is_none_or(|s| s.brush != brush)
            && self.wanted.iter().all(|(other, _)| *other != id)
        {
            self.wanted.push((id, brush));
        }
        let sample = sample?;
        sample.last_used = self.runs;
        Some(sample.texture.clone())
    }

    /// The next few to be drawn. The others are asked for again.
    pub fn take_wanted(&mut self) -> Vec<(BrushId, Brush)> {
        let mut wanted = std::mem::take(&mut self.wanted);
        wanted.truncate(STROKES_PER_FRAME);
        wanted
    }

    pub fn show(&mut self, ctx: &egui::Context, id: BrushId, brush: Brush, picture: &Picture) {
        let size = [picture.width as usize, picture.height as usize];
        let image = ColorImage::from_rgba_unmultiplied(size, &picture.rgba);
        let sample = Sample {
            brush,
            texture: ctx.load_texture("sample stroke", image, TextureOptions::LINEAR),
            last_used: self.runs,
        };
        self.samples.insert(id, sample);
        while self.samples.len() > MAX_STROKES {
            let unseen = self.samples.iter().filter(|(_, s)| s.last_used < self.runs);
            let Some((&oldest, _)) = unseen.min_by_key(|(_, s)| s.last_used) else {
                break;
            };
            self.samples.remove(&oldest);
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Filter {
    #[default]
    All,
    Round,
    Pictures,
    Missing,
}

impl Filter {
    fn includes(self, brush: &Brush) -> bool {
        let missing = brush.missing_tip.is_some();
        match self {
            Self::All => true,
            Self::Round => brush.tip.is_none() && !missing,
            Self::Pictures => brush.tip.is_some(),
            Self::Missing => missing,
        }
    }
}

/// The page with all brushes.
#[derive(Default)]
pub struct BrushView {
    pub strokes: Strokes,
    search: String,
    filter: Filter,
    /// Which one was chosen last time, to scroll to one that was chosen elsewhere.
    shown: Option<BrushId>,
    /// On narrow tablet screens, whether the bottom sheet is expanded to show settings.
    raised: bool,
    /// Where things are, for tests.
    rects: HashMap<String, Rect>,
}

impl BrushView {
    pub fn find(&self, name: &str) -> Option<Pos2> {
        self.rects.get(name).map(|rect| rect.center())
    }

    pub(crate) fn targets(&self) -> Vec<(String, Rect)> {
        self.rects.iter().map(|(k, &r)| (k.clone(), r)).collect()
    }

    /// Make sure that the chosen brush can be seen.
    pub fn reveal(&mut self) {
        self.search.clear();
        self.filter = Filter::All;
        self.shown = None;
    }

    pub fn hide(&mut self) {
        self.raised = false;
        self.rects.clear();
    }

    /// Returns whether the user wants to paint with the chosen brush.
    pub fn show(&mut self, ui: &mut Ui, page: Rect, app: &mut App) -> bool {
        let look = look(ui);
        self.rects.clear();
        ui.painter().rect_filled(page, 0.0, PAGE);
        let mut content = Rect::from_min_max(
            pos2(page.left() + EDGE, page.top() + 4.0),
            pos2(page.right() - EDGE, page.bottom()),
        );
        let narrow = page.width() < 860.0 || page.height() > page.width();
        let raised = narrow && look.tablet && self.raised;
        let details_w = if look.tablet { 360.0 } else { DETAILS };
        let sheet_h = if raised {
            (page.height() * 0.55).max(SHEET)
        } else if look.tablet {
            136.0
        } else {
            SHEET
        };
        let panel = if narrow {
            let top = content.bottom() - sheet_h - 16.0;
            Rect::from_min_size(pos2(content.left(), top), vec2(content.width(), sheet_h))
        } else {
            Rect::from_min_max(
                pos2(content.right() - details_w, content.top()),
                content.max - vec2(0.0, EDGE),
            )
        };
        let line = Stroke::new(1.0, RAISED);
        ui.painter().rect(
            panel,
            CornerRadius::same(18),
            SURFACE,
            line,
            StrokeKind::Inside,
        );
        let paint = if raised {
            content.max.y = panel.top() - GAP;
            self.details(ui, panel.shrink(18.0), app, true)
        } else if narrow {
            content.max.y = panel.top() - GAP;
            self.sheet(ui, panel.shrink(GAP), app)
        } else {
            content.max.x = panel.left() - 24.0;
            self.details(ui, panel.shrink(18.0), app, false)
        };
        ui.scope_builder(UiBuilder::new().max_rect(content), |ui| {
            ui.set_clip_rect(content.expand2(vec2(4.0, 0.0)).intersect(ui.clip_rect()));
            self.heading(ui, app);
            self.cards(ui, app);
        });
        paint
    }

    fn mark(&mut self, name: impl Into<String>, rect: Rect) {
        self.rects.insert(name.into(), rect);
    }

    fn heading(&mut self, ui: &mut Ui, app: &mut App) {
        let look = look(ui);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Brushes").size(32.0));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let response = main_button(ui, "Import QR code", 150.0)
                    .on_hover_text("A picture with ibis Paint QR codes, for brushes and palettes");
                self.mark("import codes", response.rect);
                if response.clicked() {
                    app.file(FileRequest::ImportCodes);
                }
                let button = egui::Button::new(RichText::new("New brush").size(16.0));
                let response = ui.add(button.min_size(vec2(104.0, look.main)));
                self.mark("new brush", response.rect);
                if response.clicked() {
                    app.open_maker(true);
                }
                let button = egui::Button::new(RichText::new("Import file").size(16.0));
                let response = ui
                    .add(button.min_size(vec2(110.0, look.main)))
                    .on_hover_text(IMPORT_HINT);
                self.mark("import brushes", response.rect);
                if response.clicked() {
                    app.file(FileRequest::Import);
                }
            });
        });
        if look.tablet {
            ui.label(RichText::new(IMPORT_HINT).size(13.0).color(DIM));
        }
        ui.horizontal_wrapped(|ui| {
            let search = egui::TextEdit::singleline(&mut self.search)
                .hint_text("Search")
                .desired_width(170.0)
                .margin(look.field_margin.unwrap_or(vec2(10.0, 8.0)));
            let response = ui.add(search);
            self.mark("search brushes", response.rect);
            for (filter, name) in [
                (Filter::All, "All"),
                (Filter::Round, "Round tip"),
                (Filter::Pictures, "Picture tip"),
                (Filter::Missing, "Tip missing"),
            ] {
                let brushes = app.shelf.brushes().iter();
                let count = brushes.filter(|(_, b)| filter.includes(b)).count();
                if count == 0 && filter != Filter::All && self.filter != filter {
                    continue;
                }
                let text = format!("{name}  {count}");
                let response = if look.tablet {
                    ui.add(
                        egui::Button::selectable(self.filter == filter, text)
                            .min_size(vec2(48.0, 48.0)),
                    )
                } else {
                    ui.selectable_label(self.filter == filter, text)
                };
                self.mark(name, response.rect);
                if response.clicked() {
                    self.filter = filter;
                }
            }
        });
        ui.separator();
    }

    fn includes(&self, brush: &Brush) -> bool {
        let wanted = self.search.trim().to_lowercase();
        self.filter.includes(brush) && brush.name.to_lowercase().contains(&wanted)
    }

    /// One that can be seen, or the next press on "Delete" would be for a hidden one.
    fn choose_near(&mut self, app: &mut App, index: usize) {
        let brushes = app.shelf.brushes();
        let fits = |i: &usize| self.includes(&brushes[*i].1);
        let after = (index..brushes.len()).find(fits);
        match after.or_else(|| (0..index.min(brushes.len())).rev().find(fits)) {
            Some(index) => app.shelf.choose(index),
            None => self.reveal(),
        }
    }

    fn cards(&mut self, ui: &mut Ui, app: &mut App) {
        let brushes = app.shelf.brushes().iter().enumerate();
        let found: Vec<usize> = brushes
            .filter(|(_, (_, brush))| self.includes(brush))
            .map(|(index, _)| index)
            .collect();
        if found.is_empty() {
            ui.label("There is no brush like that.");
            return;
        }
        let chosen = app.shelf.id();
        let is_new = self.shown.replace(chosen) != Some(chosen);
        let mut clicked = None;
        egui::ScrollArea::vertical()
            .id_salt("brush cards")
            .scroll_source(egui::scroll_area::ScrollSource::ALL)
            .auto_shrink(false)
            .show(ui, |ui| {
                let width = ui.available_width() - 14.0;
                let columns = ((width + GAP) / (CARD + GAP)).round().max(1.0);
                let width = (width - GAP * (columns - 1.0)) / columns;
                let (sample_width, sample_height) = STROKE_SIZE;
                let height = width * sample_height as f32 / sample_width as f32 + 34.0;
                let columns = columns as usize;
                let rows = found.len().div_ceil(columns);
                let all = vec2(ui.available_width(), rows as f32 * (height + GAP) + EDGE);
                let (all, _) = ui.allocate_exact_size(all, Sense::hover());
                for (place, &index) in found.iter().enumerate() {
                    let (row, column) = (place / columns, place % columns);
                    let at = vec2(column as f32 * (width + GAP), row as f32 * (height + GAP));
                    let rect = Rect::from_min_size(all.min + at, vec2(width, height));
                    let (id, brush) = &app.shelf.brushes()[index];
                    if *id == chosen && is_new {
                        let at_once = egui::style::ScrollAnimation::none();
                        ui.scroll_to_rect_animation(rect.expand(GAP), None, at_once);
                    }
                    // The others are not drawn, so that hundreds of them take no time.
                    if ui.is_rect_visible(rect) && self.card(ui, rect, *id, brush, *id == chosen) {
                        clicked = Some(index);
                    }
                }
            });
        if let Some(index) = clicked {
            app.choose_brush(index);
            self.shown = Some(app.shelf.id());
        }
    }

    fn card(&mut self, ui: &Ui, rect: Rect, id: BrushId, brush: &Brush, chosen: bool) -> bool {
        let response = ui.interact(rect, egui::Id::unique(("brush card", id.0)), Sense::click());
        self.mark(brush.name.clone(), rect);
        let painter = ui.painter();
        let color = if response.hovered() && !chosen {
            RAISED
        } else {
            SURFACE
        };
        painter.rect_filled(rect, CornerRadius::same(12), color);
        let sample = rect.with_max_y(rect.bottom() - 34.0);
        if let Some(texture) = self.strokes.get(id, brush) {
            fill(painter, sample, &texture, 12, Color32::WHITE);
        }
        let font = egui::FontId::proportional;
        let below = rect.with_min_y(sample.bottom()).shrink2(vec2(12.0, 0.0));
        let note = if brush.missing_tip.is_some() {
            "tip missing".into()
        } else {
            format!("{:.0} px", brush.size)
        };
        let color = if brush.missing_tip.is_some() {
            ACCENT
        } else {
            DIM
        };
        let note = painter.text(
            below.right_center() - vec2(0.0, 3.0),
            Align2::RIGHT_CENTER,
            note,
            font(12.5),
            color,
        );
        let name = shortened(&brush.name, 15.0, note.left() - below.left() - 8.0);
        let name = painter.layout_job(name);
        let at = pos2(below.left(), below.center().y - 3.0 - name.size().y * 0.5);
        painter.galley(at, name, TEXT);
        let line = if chosen {
            Stroke::new(2.5, ACCENT)
        } else {
            Stroke::new(1.0, RAISED)
        };
        painter.rect_stroke(rect, CornerRadius::same(12), line, StrokeKind::Inside);
        response.clicked()
    }

    /// The large sample of the chosen brush.
    fn sample(&mut self, ui: &Ui, room: Rect, app: &App) {
        let (width, height) = STROKE_SIZE;
        ui.painter().rect_filled(room, CornerRadius::same(12), PAGE);
        if let Some(texture) = self.strokes.get(app.shelf.id(), app.shelf.brush()) {
            let rect = fit(room, width as f32 / height as f32);
            fill(ui.painter(), rect, &texture, 0, Color32::WHITE);
        }
    }

    fn name(&mut self, ui: &mut Ui, app: &mut App) {
        let id = app.shelf.id();
        let brush = app.shelf.brush_mut();
        let field = egui::TextEdit::singleline(&mut brush.name)
            .id(egui::Id::unique(("brush name", id.0)))
            .char_limit(MAX_NAME)
            .font(egui::FontId::proportional(18.0))
            .desired_width(f32::INFINITY)
            .margin(look(ui).field_margin.unwrap_or(vec2(10.0, 7.0)));
        let response = ui.add(field);
        if !response.has_focus() && brush.name.trim().is_empty() {
            brush.name = "Brush".into();
        }
        self.mark("brush name", response.rect);
    }

    fn actions(&mut self, ui: &mut Ui, app: &mut App, narrow: bool) -> bool {
        let look = look(ui);
        let mut paint = false;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if look.tablet {
                ui.spacing_mut().button_padding.x = 7.0;
            }
            let btn_h = if look.tablet { 48.0 } else { 40.0 };
            let response = main_button(ui, "Paint", 72.0);
            self.mark("paint with brush", response.rect);
            paint = response.clicked();
            let mut button = |ui: &mut Ui, name: &str, text, hint: &str| {
                let least = if look.tablet { 48.0 } else { 0.0 };
                let button = egui::Button::new(text).min_size(vec2(least, btn_h));
                let response = ui.add(button).on_hover_text(hint);
                self.rects.insert(name.into(), response.rect);
                response.clicked()
            };
            if narrow && look.tablet {
                let label = if self.raised { "Less" } else { "Adjust" };
                if button(ui, "raise sheet", label, "Adjust this brush") {
                    self.raised = !self.raised;
                }
            }
            if button(
                ui,
                "edit brush",
                "Edit",
                "Change everything about this brush",
            ) {
                app.open_maker(false);
            }
            if button(ui, "copy brush", "Copy", "Make another one like this") {
                app.shelf.duplicate();
            }
            if button(ui, "export brush", "Export", "As a file, to share it") {
                app.file(FileRequest::ExportBrush);
            }
            let id = app.shelf.id();
            let (response, confirmed) = remove_button(ui, ("brush on page", id.0));
            self.mark("remove brush", response.rect);
            if confirmed {
                let brushes = || app.shelf.brushes().iter();
                let index = brushes().position(|(other, _)| *other == id);
                app.shelf.remove();
                self.choose_near(app, index.unwrap_or(0));
            }
        });
        paint
    }

    fn details(&mut self, ui: &mut Ui, inside: Rect, app: &mut App, narrow: bool) -> bool {
        let (width, height) = STROKE_SIZE;
        let sample_w = if narrow {
            inside.width().min(400.0)
        } else {
            inside.width()
        };
        let sample_h = sample_w * height as f32 / width as f32;
        let sample_x = inside.left() + (inside.width() - sample_w) * 0.5;
        let sample = Rect::from_min_size(pos2(sample_x, inside.top()), vec2(sample_w, sample_h));
        self.sample(ui, sample, app);
        let rest = inside.with_min_y(sample.bottom() + 12.0);
        let mut paint = false;
        ui.scope_builder(UiBuilder::new().max_rect(rest), |ui| {
            ui.set_clip_rect(rest.expand(3.0).intersect(ui.clip_rect()));
            self.name(ui, app);
            paint = self.actions(ui, app, narrow);
            ui.separator();
            let height = rest.bottom() - ui.cursor().top();
            let mut rects = HashMap::new();
            list(ui, "settings on page", height, |ui| {
                tip_settings(ui, app, &mut rects);
                let brush = app.shelf.brush_mut();
                // Every step of the slider makes it larger by the same share.
                let mut size = brush.size.ln();
                let sizes = Brush::MIN_SIZE.ln()..=Brush::MAX_SIZE.ln();
                let pixels = |v: f32| format!("{:.0} px", v.exp());
                if swipeable_setting(ui, "Width", &mut size, sizes, pixels).changed() {
                    brush.size = size.exp().clamp(Brush::MIN_SIZE, Brush::MAX_SIZE);
                }
                swipeable_setting(ui, "Opacity", &mut brush.opacity, 0.01..=1.0, percent);
                brush_settings(ui, brush, &mut rects);
            });
            for (name, rect) in rects {
                self.mark(name, rect);
            }
        });
        paint
    }

    /// Along the bottom of small or upright screens.
    fn sheet(&mut self, ui: &mut Ui, inside: Rect, app: &mut App) -> bool {
        let sample = inside.with_max_x(inside.left() + (inside.width() * 0.4).min(300.0));
        self.sample(ui, sample, app);
        let rest = inside.with_min_x(sample.right() + GAP);
        let mut paint = false;
        ui.scope_builder(UiBuilder::new().max_rect(rest), |ui| {
            ui.set_clip_rect(rest.intersect(ui.clip_rect()));
            self.name(ui, app);
            paint = self.actions(ui, app, true);
        });
        paint
    }
}

/// One line that ends with dots if there is no room for all of it.
pub fn shortened(text: &str, size: f32, width: f32) -> egui::text::LayoutJob {
    let font = egui::FontId::proportional(size);
    let mut job = egui::text::LayoutJob::simple_singleline(text.into(), font, TEXT);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width);
    job
}
