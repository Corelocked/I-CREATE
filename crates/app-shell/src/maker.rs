use crate::brush_preview::STROKE_SIZE;
use crate::brush_view::Strokes;
use crate::gallery_view::{DIM, PAGE, fill, fit, main_button};
use crate::ui::{ACCENT, Look, RAISED, SURFACE, TEXT, list, look, percent};
use crate::ui::{swipeable_setting, toggle_button};
use crate::{App, FileRequest};
use brush_engine::{Brush, Follow, TipImage, sample_grains, sample_tips};
use brush_io::BrushId;
use egui::{
    Align, Align2, Color32, ColorImage, CornerRadius, FontId, Layout, Rect, RichText, Sense,
    Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, UiBuilder, pos2, vec2,
};
use std::collections::HashMap;
use std::ops::RangeInclusive;
use std::sync::Arc;

mod mixture;

pub(crate) use mixture::{page_settings, panel_settings};

const EDGE: f32 = 16.0;
const MAX_NAME: usize = 80;
/// Good enough for a small picture of a tip.
const THUMB: u32 = 128;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Tab {
    #[default]
    Tip,
    Stroke,
    Pressure,
    Paper,
    Color,
    Second,
}

impl Tab {
    const ALL: [(Self, &'static str, &'static str); 6] = [
        (Self::Tip, "Tip", "maker tip"),
        (Self::Stroke, "Stroke", "maker stroke"),
        (Self::Pressure, "Pressure", "maker pressure"),
        (Self::Paper, "Paper", "maker paper"),
        (Self::Color, "Colour", "maker colour"),
        (Self::Second, "Second", "maker second"),
    ];
}

struct Picture {
    name: &'static str,
    image: Arc<TipImage>,
    texture: TextureHandle,
}

impl Picture {
    fn new(ctx: &egui::Context, name: &'static str, image: Arc<TipImage>) -> Self {
        let small = (0..image.levels().len()).find(|level| image.side() >> level <= THUMB);
        let level = small.unwrap_or(0);
        let side = (image.side() >> level) as usize;
        let pixels = image.levels()[level]
            .iter()
            .map(|&v| Color32::from_white_alpha(v));
        let pixels = ColorImage::new([side, side], pixels.collect());
        Self {
            name,
            image,
            texture: ctx.load_texture(name, pixels, TextureOptions::LINEAR),
        }
    }
}

/// Pictures to choose from, and one that is none of them.
#[derive(Default)]
struct Choices {
    samples: Vec<Picture>,
    own: Option<Picture>,
}

impl Choices {
    /// Which of the pictures `image` is.
    fn find(&mut self, ctx: &egui::Context, image: Option<&Arc<TipImage>>) -> Option<usize> {
        let image = image?;
        if let Some(index) = self.samples.iter().position(|p| p.image == *image) {
            return Some(index);
        }
        if self.own.as_ref().is_none_or(|own| own.image != *image) {
            self.own = Some(Picture::new(ctx, "Yours", image.clone()));
        }
        Some(self.samples.len())
    }
}

/// The page on which brushes are made.
#[derive(Default)]
pub struct Maker {
    tab: Tab,
    /// What the brush was like in the beginning.
    original: Option<(BrushId, Brush)>,
    tips: Choices,
    /// Without samples, as they are the same.
    second_tips: Choices,
    papers: Choices,
    /// Where to try the brush.
    pad: Option<Rect>,
    clear: bool,
    closing: bool,
}

type Rects = HashMap<&'static str, Rect>;

impl Maker {
    pub fn pad(&self) -> Option<Rect> {
        self.pad
    }

    pub fn take_clear(&mut self) -> bool {
        std::mem::take(&mut self.clear)
    }

    /// Leave the page, the next time it is shown.
    pub fn close(&mut self) {
        self.closing = true;
    }

    /// It is not shown.
    pub fn hide(&mut self) {
        (self.pad, self.original, self.closing) = (None, None, false);
    }

    /// `covered` says that there is a question in front of it.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        app: &mut App,
        strokes: &mut Strokes,
        covered: bool,
        rects: &mut Rects,
    ) {
        let id = app.shelf.id();
        // Importing something chooses another one.
        if self.original.as_ref().is_none_or(|(of, _)| *of != id) {
            self.original = Some((id, app.shelf.brush().clone()));
        }
        if self.tips.samples.is_empty() {
            let pictures = |samples: Vec<(&'static str, TipImage)>| {
                let samples = samples.into_iter();
                samples
                    .map(|(name, image)| Picture::new(ctx, name, Arc::new(image)))
                    .collect()
            };
            self.tips.samples = pictures(sample_tips());
            self.papers.samples = pictures(sample_grains());
        }
        let screen = ctx.content_rect();
        egui::Area::new(egui::Id::unique("maker"))
            .fixed_pos(screen.min)
            .movable(false)
            .constrain(false)
            .fade_in(false)
            .order(egui::Order::Middle)
            .show(ctx, |ui| {
                ui.set_min_size(screen.size());
                ui.set_clip_rect(screen);
                ui.painter().rect_filled(screen, 0.0, PAGE);
                self.page(ui, screen, app, strokes, rects);
            });
        if covered {
            self.pad = None;
        }
        if std::mem::take(&mut self.closing) {
            let original = self.original.take();
            let unchanged = original.is_some_and(|(_, brush)| brush == *app.shelf.brush());
            app.close_maker(unchanged);
            self.hide();
            ctx.request_repaint();
        }
    }

    fn page(
        &mut self,
        ui: &mut Ui,
        screen: Rect,
        app: &mut App,
        strokes: &mut Strokes,
        rects: &mut Rects,
    ) {
        let look = look(ui);
        let inside = screen.shrink(EDGE);
        let bar = inside.with_max_y(inside.top() + look.main);
        part(ui, bar, |ui| self.bar(ui, app, rects));
        let rest = inside.with_min_y(bar.bottom() + 12.0);
        let narrow = screen.width() < 760.0 || screen.height() > screen.width();
        let (settings, trying) = if narrow {
            let height = (rest.height() * 0.42).max(150.0);
            let trying = rest.with_max_y(rest.top() + height);
            (rest.with_min_y(trying.bottom() + 12.0), trying)
        } else {
            let width = (rest.width() * 0.42).clamp(340.0, 480.0);
            let settings = rest.with_max_x(rest.left() + width);
            (settings, rest.with_min_x(settings.right() + 16.0))
        };
        self.trying(ui, trying, app, strokes, rects);
        let line = Stroke::new(1.0, RAISED);
        let corners = CornerRadius::same(16);
        ui.painter()
            .rect(settings, corners, SURFACE, line, StrokeKind::Inside);
        part(ui, settings.shrink(12.0), |ui| {
            // There is more room than in a panel.
            let label = if look.tablet { 124.0 } else { 116.0 };
            let width = ui.available_width() - 14.0;
            let wide = Look {
                panel: width,
                list: width,
                label,
                slider: (width - label - 74.0).max(80.0),
                ..look
            };
            ui.data_mut(|d| d.insert_temp(egui::Id::NULL, wide));
            self.settings(ui, app, rects);
            ui.data_mut(|d| d.insert_temp(egui::Id::NULL, look));
        });
    }

    fn bar(&mut self, ui: &mut Ui, app: &mut App, rects: &mut Rects) {
        let look = look(ui);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let response = main_button(ui, "Done", 88.0);
            rects.insert("maker done", response.rect);
            self.closing |= response.clicked();
            let original = self.original.as_ref();
            let changed = original.is_some_and(|(_, brush)| brush != app.shelf.brush());
            let button = egui::Button::new("Start over").min_size(vec2(0.0, look.main));
            let response = ui
                .add_enabled(changed, button)
                .on_hover_text("Undo everything that was changed here");
            rects.insert("maker reset", response.rect);
            if response.clicked()
                && let Some((_, original)) = original
            {
                *app.shelf.brush_mut() = original.clone();
            }
            let id = app.shelf.id();
            let brush = app.shelf.brush_mut();
            let field = egui::TextEdit::singleline(&mut brush.name)
                .id(egui::Id::unique(("maker name", id.0)))
                .char_limit(MAX_NAME)
                .font(FontId::proportional(18.0))
                .desired_width(f32::INFINITY)
                .margin(look.field_margin.unwrap_or(vec2(10.0, 9.0)));
            let response = ui.add(field);
            if !response.has_focus() && brush.name.trim().is_empty() {
                brush.name = "My brush".into();
            }
            rects.insert("maker name", response.rect);
        });
    }

    /// A sample stroke, and room to draw some by hand.
    fn trying(
        &mut self,
        ui: &mut Ui,
        room: Rect,
        app: &App,
        strokes: &mut Strokes,
        rects: &mut Rects,
    ) {
        let look = look(ui);
        let sample_h = (room.height() * 0.22).min(130.0);
        let sample = room.with_max_y(room.top() + sample_h);
        let painter = ui.painter();
        painter.rect_filled(sample, CornerRadius::same(12), SURFACE);
        if let Some(texture) = strokes.get(app.shelf.id(), app.shelf.brush()) {
            let (width, height) = STROKE_SIZE;
            let rect = fit(sample, width as f32 / height as f32);
            fill(painter, rect, &texture, 0, Color32::WHITE);
        }
        let line = Rect::from_min_size(
            pos2(room.left(), sample.bottom() + 6.0),
            vec2(room.width(), look.touch),
        );
        part(ui, line, |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let button = egui::Button::new("Wipe").min_size(vec2(64.0, look.touch));
                let response = ui.add(button);
                rects.insert("maker wipe", response.rect);
                self.clear |= response.clicked();
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.label(RichText::new("Try it here").color(DIM));
                });
            });
        });
        let pad = room.with_min_y(line.bottom() + 6.0);
        ui.painter().rect_filled(pad, 0.0, SURFACE);
        rects.insert("maker pad", pad);
        self.pad = Some(pad);
    }

    fn settings(&mut self, ui: &mut Ui, app: &mut App, rects: &mut Rects) {
        let look = look(ui);
        let gap = 4.0;
        let in_line = |count: usize| {
            let gaps = gap * (count - 1) as f32;
            ((ui.available_width() - gaps) / count as f32).floor()
        };
        let mut width = in_line(Tab::ALL.len());
        if width < 66.0 {
            // Two lines, or the words would not fit.
            width = in_line(Tab::ALL.len().div_ceil(2));
        }
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(gap, gap);
            ui.spacing_mut().button_padding.x = 2.0;
            for (tab, text, name) in Tab::ALL {
                let text = RichText::new(text).size(13.5);
                let response = toggle_button(ui, self.tab == tab, text, vec2(width, look.touch));
                rects.insert(name, response.rect);
                if response.clicked() {
                    self.tab = tab;
                }
            }
        });
        ui.separator();
        let name = Tab::ALL.iter().find(|(tab, ..)| *tab == self.tab);
        let name = name.map_or("maker", |(_, _, name)| name);
        let height = ui.available_height();
        list(ui, name, height, |ui| {
            ui.set_width(look.list);
            match self.tab {
                Tab::Tip => self.tip(ui, app, rects),
                Tab::Stroke => stroke(ui, app.shelf.brush_mut(), rects),
                Tab::Pressure => pressure(ui, app.shelf.brush_mut(), rects),
                Tab::Paper => self.paper(ui, app, rects),
                Tab::Color => color(ui, app.shelf.brush_mut(), rects),
                Tab::Second => self.second(ui, app, rects),
            }
        });
    }

    fn tip(&mut self, ui: &mut Ui, app: &mut App, rects: &mut Rects) {
        let look = look(ui);
        let brush = app.shelf.brush_mut();
        if brush.missing_tip.is_some() {
            ui.label("The picture of its tip did not come along. Until you add one, it is round.");
        }
        let chosen = self.tips.find(ui.ctx(), brush.tip.as_ref());
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            let is_round = chosen.is_none() && brush.missing_tip.is_none();
            let (rect, clicked) = tile(ui, "Round", is_round);
            let circle = rect.center();
            ui.painter()
                .circle_filled(circle, rect.width() * 0.36, TEXT);
            rects.insert("tip Round", rect);
            if clicked {
                (brush.tip, brush.missing_tip) = (None, None);
            }
            let own = self.tips.own.iter();
            for (index, picture) in self.tips.samples.iter().chain(own).enumerate() {
                let (rect, clicked) = tile(ui, picture.name, chosen == Some(index));
                fill(ui.painter(), rect, &picture.texture, 0, TEXT);
                rects.insert(picture.name, rect);
                if clicked {
                    if brush.tip.is_none() && brush.follow == Follow::Pen {
                        // What does not show on a round one.
                        brush.follow = Follow::Nothing;
                    }
                    (brush.tip, brush.missing_tip) = (Some(picture.image.clone()), None);
                }
            }
        });
        let mut wish = None;
        ui.horizontal_wrapped(|ui| {
            let mut button = |ui: &mut Ui, name, text: &str, hint: &str| {
                let button = egui::Button::new(text).min_size(vec2(0.0, look.touch));
                let response = ui.add(button).on_hover_text(hint);
                rects.insert(name, response.rect);
                response.clicked()
            };
            let hint = "One stamp of the brush, like a dark shape on white";
            if button(ui, "choose tip", "From a picture...", hint) {
                wish = Some(FileRequest::ChooseTip);
            }
            let hint = "What is selected, or everything on the canvas";
            if button(ui, "tip from canvas", "From my canvas", hint) {
                wish = Some(FileRequest::TipFromCanvas);
            }
            if let Some(tip) = &brush.tip
                && button(
                    ui,
                    "invert tip",
                    "Invert",
                    "Swap what paints and what does not",
                )
                && let Some(inverted) = tip.inverted()
            {
                brush.tip = Some(Arc::new(inverted));
            }
        });
        ui.separator();
        if brush.tip.is_none() {
            let value = &mut brush.hardness;
            setting(ui, rects, "Hardness", value, 0.0..=1.0, percent);
        }
        let value = &mut brush.roundness;
        setting(ui, rects, "Roundness", value, 0.05..=1.0, percent);
        let mut degrees = brush.angle.to_degrees();
        let turned = |v: f32| format!("{v:.0}\u{b0}");
        if setting(ui, rects, "Angle", &mut degrees, -180.0..=180.0, turned) {
            brush.angle = degrees.to_radians();
        }
        ui.label("The tip turns");
        ui.horizontal_wrapped(|ui| {
            for (follow, text, name) in [
                (Follow::Nothing, "Never", "turn never"),
                (Follow::Stroke, "Along the stroke", "turn stroke"),
                (Follow::Pen, "With the pen", "turn pen"),
            ] {
                let size = vec2(0.0, look.touch);
                let response = toggle_button(ui, brush.follow == follow, text, size);
                rects.insert(name, response.rect);
                if response.clicked() {
                    brush.follow = follow;
                }
            }
        });
        ui.label("Mirrored at random");
        ui.horizontal(|ui| {
            for (on, text, name) in [
                (&mut brush.flip_x, "Sideways", "flip sideways"),
                (&mut brush.flip_y, "Upside down", "flip upside down"),
            ] {
                let response = toggle_button(ui, *on, text, vec2(0.0, look.touch));
                rects.insert(name, response.rect);
                *on ^= response.clicked();
            }
        });
        wish.into_iter().for_each(|request| app.file(request));
    }

    fn paper(&mut self, ui: &mut Ui, app: &mut App, rects: &mut Rects) {
        let look = look(ui);
        let brush = app.shelf.brush_mut();
        let chosen = self.papers.find(ui.ctx(), brush.grain_image.as_ref());
        let has_paper = brush.grain > 0.0;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            let (rect, clicked) = tile(ui, "None", !has_paper);
            rects.insert("paper None", rect);
            if clicked {
                brush.grain = 0.0;
            }
            // It is made of noise, so there is nothing to see in it.
            let (rect, clicked) = tile(ui, "Fine", has_paper && chosen.is_none());
            dots(ui.painter(), rect);
            rects.insert("paper Fine", rect);
            let mut wanted = clicked.then_some(None);
            let own = self.papers.own.iter();
            for (index, picture) in self.papers.samples.iter().chain(own).enumerate() {
                let is_chosen = has_paper && chosen == Some(index);
                let (rect, clicked) = tile(ui, picture.name, is_chosen);
                fill(ui.painter(), rect, &picture.texture, 4, TEXT);
                rects.insert(picture.name, rect);
                if clicked {
                    wanted = Some(Some(picture.image.clone()));
                }
            }
            if let Some(image) = wanted {
                brush.grain_image = image;
                if !has_paper {
                    brush.grain = 0.7;
                }
            }
        });
        let mut wish = None;
        ui.horizontal(|ui| {
            let button = egui::Button::new("From a picture...").min_size(vec2(0.0, look.touch));
            let hint = "It repeats in both directions. Bright parts take the most paint";
            let response = ui.add(button).on_hover_text(hint);
            rects.insert("choose paper", response.rect);
            if response.clicked() {
                wish = Some(FileRequest::ChoosePaper);
            }
            if let Some(image) = &brush.grain_image {
                let button = egui::Button::new("Invert").min_size(vec2(0.0, look.touch));
                let response = ui.add(button);
                rects.insert("invert paper", response.rect);
                if response.clicked()
                    && let Some(inverted) = image.inverted()
                {
                    brush.grain_image = Some(Arc::new(inverted));
                }
            }
        });
        ui.separator();
        setting(ui, rects, "Strength", &mut brush.grain, 0.0..=1.0, percent);
        let mut scale = brush.grain_scale.ln();
        let ends = Brush::GRAIN_SCALES;
        let pixels = |v: f32| format!("{:.0} px", v.exp());
        let range = ends.start().ln()..=ends.end().ln();
        if setting(ui, rects, "Pattern size", &mut scale, range, pixels) {
            brush.grain_scale = scale.exp().clamp(*ends.start(), *ends.end());
        }
        ui.label("The paper");
        ui.horizontal(|ui| {
            for (moves, text, name) in [
                (false, "Lies still", "paper still"),
                (true, "Moves with the tip", "paper moves"),
            ] {
                let size = vec2(0.0, look.touch);
                let response = toggle_button(ui, brush.grain_moves == moves, text, size);
                rects.insert(name, response.rect);
                if response.clicked() {
                    brush.grain_moves = moves;
                }
            }
        });
        wish.into_iter().for_each(|request| app.file(request));
    }
}

fn part(ui: &mut Ui, rect: Rect, content: impl FnOnce(&mut Ui)) {
    ui.scope_builder(UiBuilder::new().max_rect(rect), |ui| {
        ui.set_clip_rect(rect.expand(3.0).intersect(ui.clip_rect()));
        content(ui);
    });
}

/// Returns where the picture goes, and whether it was clicked.
fn tile(ui: &mut Ui, name: &str, chosen: bool) -> (Rect, bool) {
    let side = if look(ui).tablet { 72.0 } else { 62.0 };
    let (rect, response) = ui.allocate_exact_size(vec2(side, side + 14.0), Sense::click());
    let color = if response.hovered() { RAISED } else { PAGE };
    let line = if chosen {
        Stroke::new(2.0, ACCENT)
    } else {
        Stroke::new(1.0, RAISED)
    };
    let painter = ui.painter();
    painter.rect(rect, CornerRadius::same(8), color, line, StrokeKind::Inside);
    painter.text(
        rect.center_bottom() - vec2(0.0, 4.0),
        Align2::CENTER_BOTTOM,
        name,
        FontId::proportional(11.5),
        if chosen { ACCENT } else { DIM },
    );
    let picture = Rect::from_min_size(rect.min, vec2(side, side)).shrink(9.0);
    (picture.translate(vec2(0.0, -2.0)), response.clicked())
}

fn dots(painter: &egui::Painter, rect: Rect) {
    for i in 0..90 {
        // Irregular, but always the same.
        let noise = |by: f32| ((i as f32 * by).sin() * 437.585).rem_euclid(1.0);
        let at = vec2(noise(12.9898), noise(78.233));
        painter.circle_filled(rect.lerp_inside(at), 1.0, TEXT);
    }
}

/// Returns whether it was changed.
fn setting(
    ui: &mut Ui,
    rects: &mut Rects,
    label: &'static str,
    value: &mut f32,
    range: RangeInclusive<f32>,
    format: impl Fn(f32) -> String,
) -> bool {
    let response = swipeable_setting(ui, label, value, range, format);
    rects.insert(label, response.rect);
    response.changed()
}

fn times(v: f32) -> String {
    format!("{v:.1} x")
}

fn heading(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).strong());
}

fn stroke(ui: &mut Ui, brush: &mut Brush, rects: &mut Rects) {
    let share = 0.0..=1.0;
    let mut size = brush.size.ln();
    let sizes = Brush::MIN_SIZE.ln()..=Brush::MAX_SIZE.ln();
    let pixels = |v: f32| format!("{:.0} px", v.exp());
    if setting(ui, rects, "Width", &mut size, sizes, pixels) {
        brush.size = size.exp().clamp(Brush::MIN_SIZE, Brush::MAX_SIZE);
    }
    let value = &mut brush.spacing;
    setting(ui, rects, "Spacing", value, 0.01..=2.0, percent);
    let value = &mut brush.scatter;
    setting(ui, rects, "Scatter", value, 0.0..=3.0, percent);
    let mut count = brush.count as f32;
    let most = Brush::MAX_COUNT as f32;
    let whole = |v: f32| format!("{v:.0}");
    if setting(ui, rects, "Dabs at once", &mut count, 1.0..=most, whole) {
        brush.count = count.round() as u32;
    }
    heading(ui, "At random");
    for (label, value) in [
        ("Smaller", &mut brush.size_jitter),
        ("Fainter", &mut brush.flow_jitter),
        ("Turned", &mut brush.angle_jitter),
        ("Left out", &mut brush.count_jitter),
    ] {
        setting(ui, rects, label, value, share.clone(), percent);
    }
    heading(ui, "Line");
    let value = &mut brush.stabilizer;
    setting(ui, rects, "Stabilizer", value, share, percent);
    let value = &mut brush.taper_start;
    setting(ui, rects, "Thin start", value, 0.0..=10.0, times);
    let value = &mut brush.taper_end;
    setting(ui, rects, "Thin end", value, 0.0..=10.0, times);
}

fn pressure(ui: &mut Ui, brush: &mut Brush, rects: &mut Rects) {
    heading(ui, "With a light touch");
    let value = &mut brush.min_size;
    setting(ui, rects, "Width left", value, 0.0..=1.0, percent);
    let value = &mut brush.min_flow;
    setting(ui, rects, "Paint left", value, 0.0..=1.0, percent);
    heading(ui, "Feel");
    // The middle is where pressure is passed on as it is.
    let mut firm = brush.pressure_gamma.log2();
    let feel = |v: f32| match v {
        v if v < -0.15 => "soft".into(),
        v if v > 0.15 => "firm".into(),
        _ => "even".into(),
    };
    if setting(ui, rects, "Hand", &mut firm, -2.3..=2.3, feel) {
        brush.pressure_gamma = firm.exp2();
    }
    let size = vec2(ui.available_width().min(260.0), 120.0);
    let (graph, _) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(graph, CornerRadius::same(8), PAGE);
    let inside = graph.shrink2(vec2(12.0, 12.0));
    let curve = |least: f32| {
        let at = |i: usize| {
            let x = i as f32 / 40.0;
            let y = least + (1.0 - least) * x.powf(brush.pressure_gamma);
            inside.lerp_inside(vec2(x, 1.0 - y))
        };
        (0..=40).map(at).collect::<Vec<_>>()
    };
    let faint = Stroke::new(2.0, DIM);
    painter.add(egui::Shape::line(curve(brush.min_flow), faint));
    let bold = Stroke::new(3.0, ACCENT);
    painter.add(egui::Shape::line(curve(brush.min_size), bold));
    let hint = "Orange is the width, grey the paint, from a light to a firm touch.";
    ui.label(RichText::new(hint).size(12.0).color(DIM));
    heading(ui, "Pen");
    let value = &mut brush.tilt_widening;
    setting(ui, rects, "Wider when tilted", value, 0.0..=5.0, times);
    let value = &mut brush.speed_size;
    let way = |v: f32| match (v * 100.0).round() {
        0.0 => "no".into(),
        v if v > 0.0 => format!("{v:.0}%"),
        v => format!("{:.0}% wide", -v),
    };
    setting(ui, rects, "Thin when fast", value, -1.0..=1.0, way);
}

fn color(ui: &mut Ui, brush: &mut Brush, rects: &mut Rects) {
    let value = &mut brush.opacity;
    setting(ui, rects, "Opacity", value, 0.01..=1.0, percent);
    let value = &mut brush.flow;
    setting(ui, rects, "Flow", value, 0.01..=1.0, percent);
    heading(ui, "Different in each stroke");
    for (label, value) in [
        ("Hue", &mut brush.hue_jitter),
        ("Saturation", &mut brush.saturation_jitter),
        ("Brightness", &mut brush.value_jitter),
    ] {
        setting(ui, rects, label, value, 0.0..=1.0, percent);
    }
    mixture::wet_paint(ui, brush, rects);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pad::Pad;
    use crate::{AppUi, BrushPreviews, Interface, UiInfo};
    use core_engine::{CanvasSize, InputSample, LayerStack, Phase, PointerButton, Tool};
    use glam::Vec2;
    use gpu_renderer::{GpuContext, Renderer, TileBudget, wgpu};
    use std::time::Duration;

    struct Screen {
        app: App,
        ui: AppUi,
        pad: Pad,
        renderer: Renderer,
        previews: BrushPreviews,
        size: (u32, u32),
        now: Duration,
    }

    impl Screen {
        fn new(interface: Interface, size: (u32, u32)) -> Self {
            let instance = wgpu::Instance::new(
                wgpu::InstanceDescriptor::new_without_display_handle_from_env(),
            );
            let gpu = GpuContext::new(instance, None).expect("this test needs a GPU adapter");
            let canvas = CanvasSize::new(512, 512);
            let budget = TileBudget {
                gpu_tiles: 16,
                undo_gpu_tiles: 0,
                undo_ram_bytes: 0,
            };
            let mut app = App::new(canvas);
            app.set_viewport(Vec2::new(size.0 as f32, size.1 as f32), 1.0);
            Self {
                app,
                ui: AppUi::new(interface),
                pad: Pad::default(),
                previews: BrushPreviews::new(&gpu),
                renderer: Renderer::new(gpu, canvas, budget),
                size,
                now: Duration::from_secs(5),
            }
        }

        fn run(&mut self) {
            for _ in 0..3 {
                let layers = LayerStack::default();
                let info = UiInfo {
                    layers: &layers,
                    undo_steps: 0,
                    redo_steps: 0,
                    document: "Untitled",
                    unsaved: false,
                    stats: None,
                    gallery: None,
                };
                let frame = self.ui.run(&mut self.app, &info, 1.0);
                self.renderer.update_ui(self.size, frame);
                for (id, brush) in self.ui.take_wanted_strokes() {
                    let picture = self.previews.draw(&self.renderer.gpu, &brush).unwrap();
                    self.ui.show_stroke(id, brush, &picture);
                }
            }
            let shown = self.app.in_maker.then(|| self.ui.pad()).flatten();
            self.pad.place(shown);
            let clear = self.ui.maker.take_clear();
            self.pad.update(&self.app, &mut self.renderer, clear);
        }

        fn point(&mut self, id: u64, tool: Tool, phase: Phase, pos: Vec2) -> bool {
            self.now += Duration::from_millis(8);
            let sample = InputSample {
                pointer_id: id,
                tool,
                phase,
                button: PointerButton::Primary,
                pos,
                pressure: 0.7,
                tilt: 0.0,
                azimuth: 0.0,
                timestamp: self.now,
            };
            let on_pad = !self.ui.is_holding() && self.pad.input(&mut self.app, &sample);
            if !on_pad {
                assert!(
                    self.ui.pointer(&sample, false),
                    "nothing reaches the canvas"
                );
            }
            on_pad
        }

        fn tap(&mut self, name: &str) {
            let pos = self.ui.find(name).unwrap_or_else(|| panic!("no {name}"));
            for phase in [Phase::Down, Phase::Up] {
                assert!(!self.point(1, Tool::Mouse, phase, pos), "{name}");
            }
            self.run();
        }

        fn wave(&mut self, id: u64, tool: Tool, height: f32) {
            let [left, top, width, h] = self.ui.pad().unwrap().map(|v| v as f32);
            for i in 0..=60 {
                let t = i as f32 / 60.0;
                let y = h * height + (t * 9.0).sin() * h * 0.08;
                let pos = Vec2::new(left + width * (0.1 + 0.8 * t), top + y);
                let phase = match i {
                    0 => Phase::Down,
                    60 => Phase::Up,
                    _ => Phase::Move,
                };
                assert!(self.point(id, tool, phase, pos));
            }
            self.run();
        }

        fn shot(&mut self, name: &str) -> Vec<u8> {
            let view = self.app.view;
            let pixels = self.renderer.render_to_pixels(self.size, &view, true);
            let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/tmp");
            std::fs::create_dir_all(folder).unwrap();
            let file = std::fs::File::create(format!("{folder}/{name}.png")).unwrap();
            let mut encoder = png::Encoder::new(file, self.size.0, self.size.1);
            encoder.set_color(png::ColorType::Rgba);
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&pixels).unwrap();
            pixels
        }

        /// Pixels of the pad that are not paper.
        fn painted(&mut self) -> usize {
            let [left, top, width, height] = self.ui.pad().unwrap();
            let pixels = self.shot("maker-pad");
            let at = |x: u32, y: u32| {
                let i = ((y * self.size.0 + x) * 4) as usize;
                &pixels[i..i + 4]
            };
            // Without the line around it.
            let [left, top, width, height] = [left + 2, top + 2, width - 4, height - 4];
            let paper = at(left, top);
            let all = (top..top + height).flat_map(|y| (left..left + width).map(move |x| (x, y)));
            all.filter(|&(x, y)| at(x, y) != paper).count()
        }
    }

    #[test]
    fn a_brush_can_be_made_and_tried() {
        let mut s = Screen::new(Interface::Desktop, (1280, 800));
        let before = s.app.shelf.brushes().len();
        s.run();
        s.tap("brush");
        s.tap("new brush");
        assert!(s.app.in_maker && s.app.shelf.brush().name == "My brush");
        assert_eq!(s.painted(), 0);
        s.app.shelf.brush_mut().size = 40.0;
        s.wave(1, Tool::Mouse, 0.25);
        let round = s.painted();
        assert!(round > 3000, "{round}");
        s.tap("Leaf");
        s.tap("turn stroke");
        s.tap("flip sideways");
        let brush = s.app.shelf.brush();
        assert!(brush.tip.is_some() && brush.flip_x && brush.follow == Follow::Stroke);
        s.tap("maker stroke");
        s.tap("Spacing");
        s.tap("Turned");
        s.wave(1, Tool::Mouse, 0.55);
        s.shot("maker-stroke");
        s.tap("maker pressure");
        s.tap("Hand");
        s.shot("maker-pressure");
        s.tap("maker paper");
        s.tap("Canvas");
        assert!(s.app.shelf.brush().grain_image.is_some() && s.app.shelf.brush().grain > 0.0);
        s.wave(1, Tool::Mouse, 0.8);
        s.shot("maker-paper");
        s.tap("maker colour");
        s.tap("Hue");
        s.shot("maker-colour");
        s.tap("maker tip");
        s.tap("invert tip");
        s.shot("maker-tip");
        s.tap("choose tip");
        s.tap("tip from canvas");
        let asked = s.app.take_file_requests();
        assert_eq!(asked, [FileRequest::ChooseTip, FileRequest::TipFromCanvas]);
        s.tap("maker wipe");
        assert_eq!(s.painted(), 0);
        s.tap("maker reset");
        assert!(s.app.shelf.brush().tip.is_none());
        s.app.shelf.brush_mut().scatter = 1.0;
        s.tap("maker done");
        assert!(!s.app.in_maker && s.ui.pad().is_none() && s.renderer.inset.is_none());
        assert_eq!(s.app.shelf.brushes().len(), before + 1);
        assert!(s.app.take_ops().is_empty(), "the canvas was left alone");

        // One that was not touched is not kept.
        let chosen = s.app.shelf.id();
        s.app.open_maker(true);
        s.run();
        assert_eq!(s.app.shelf.brush().name, "My brush 2");
        assert!(s.ui.go_back());
        s.run();
        assert!(!s.app.in_maker && s.app.shelf.id() == chosen);
        assert_eq!(s.app.shelf.brushes().len(), before + 1);
    }

    #[test]
    fn brushes_can_be_mixed_and_wet() {
        let mut s = Screen::new(Interface::Desktop, (1280, 800));
        s.app.open_maker(true);
        s.app.shelf.brush_mut().size = 60.0;
        s.run();
        s.wave(1, Tool::Mouse, 0.2);
        let plain = s.painted();
        s.tap("maker second");
        s.shot("maker-second-off");
        s.tap("second on");
        assert!(s.app.shelf.brush().second.is_some());
        for (name, mode) in [
            ("second cut", 2),
            ("second contrast", 3),
            ("second both", 0),
        ] {
            s.tap(name);
            let second = s.app.shelf.brush().second.as_ref().unwrap();
            assert_eq!(second.mode, brush_engine::DualMode::ALL[mode]);
        }
        s.tap("second Leaf");
        s.tap("second spacing");
        s.tap("maker wipe");
        s.wave(1, Tool::Mouse, 0.2);
        let both = s.painted();
        assert!(both > 100 && both < plain * 9 / 10, "{both} of {plain}");
        s.shot("maker-second");
        s.tap("swap tips");
        let brush = s.app.shelf.brush();
        assert!(brush.tip.is_some() && brush.second.as_ref().unwrap().tip.is_none());
        s.tap("swap tips");
        s.tap("second off");
        assert!(s.app.shelf.brush().second.is_none());

        s.tap("maker colour");
        // Below the other settings.
        for setting in ["Mixing", "Runs dry", "Wet edges"] {
            s.tap(setting);
        }
        let brush = s.app.shelf.brush().clone();
        for value in [brush.mixing, brush.drying, brush.wet_edges] {
            assert!((value - 0.5).abs() < 0.05, "{value}");
        }
        s.tap("maker wipe");
        for (color, height) in [([0.9, 0.2, 0.1], 0.3), ([0.1, 0.3, 0.9], 0.36)] {
            s.app.set_rgb(color);
            s.wave(1, Tool::Mouse, height);
        }
        s.shot("maker-wet");
        s.tap("maker done");

        // The panel lists them, too.
        s.app.shelf.brush_mut().second = Some(brush_engine::Second::default());
        s.run();
        if s.ui.find("Mixing").is_none() {
            s.tap("brush");
        }
        assert!(s.ui.find("Mixing").is_some());
        s.shot("wet-panel");
    }

    #[test]
    fn the_second_brush_fits_small_screens() {
        for (size, name) in [((960, 480), "low"), ((480, 860), "small")] {
            let mut s = Screen::new(Interface::Tablet, size);
            s.app.open_maker(true);
            s.app.shelf.brush_mut().second = Some(brush_engine::Second::default());
            s.run();
            s.tap("maker second");
            for (target, min, max) in s.ui.targets() {
                let size = max - min;
                let small = size.x < 47.5 || size.y < 47.5;
                assert!(!small, "{name}: {target} is only {size}");
                let right = max.x <= s.size.0 as f32;
                assert!(right && min.x >= 0.0, "{name}: {target} sticks out");
            }
            s.shot(&format!("maker-second-{name}"));
            s.tap("maker colour");
            s.shot(&format!("maker-wet-{name}"));
        }
    }

    #[test]
    fn panels_show_wet_paint_only_where_it_does_something() {
        for (size, name) in [((1280, 800), "wide"), ((800, 1280), "upright")] {
            let mut s = Screen::new(Interface::Tablet, size);
            let presets = s.app.shelf.brushes().iter();
            let gouache = presets.enumerate().find(|(_, (_, b))| b.name == "Gouache");
            let index = gouache.unwrap().0;
            s.app.shelf.choose(index);
            s.run();
            s.tap("brush");
            s.run();
            if s.ui.find("adjust tab").is_none() {
                s.tap("brush");
            }
            s.tap("adjust tab");
            // Down to the end of the settings.
            let at = s.ui.find("Flow").unwrap();
            for step in 0..=60 {
                let phase = match step {
                    0 => Phase::Down,
                    60 => Phase::Up,
                    _ => Phase::Move,
                };
                s.point(1, Tool::Finger, phase, at - Vec2::Y * 15.0 * step as f32);
                s.run();
            }
            s.shot(&format!("tablet-wet-{name}"));
            assert!(s.ui.find("Mixing").is_some() && s.ui.find("second size").is_some());
            s.app.set_mode(crate::ToolMode::Erase);
            s.run();
            assert!(s.ui.find("Mixing").is_none(), "erasers leave no paint");
        }
    }

    #[test]
    fn it_works_with_fingers_and_a_pen() {
        for (size, name) in [((1280, 800), "wide"), ((800, 1280), "upright")] {
            let mut s = Screen::new(Interface::Tablet, size);
            s.app.open_maker(true);
            s.app.shelf.brush_mut().second = Some(brush_engine::Second::default());
            s.run();
            for (_, _, tab) in Tab::ALL {
                s.tap(tab);
                for (target, min, max) in s.ui.targets() {
                    let size = max - min;
                    let small = size.x < 47.5 || size.y < 47.5;
                    assert!(!small, "{name} {tab}: {target} is only {size}");
                }
                s.shot(&format!("maker-tablet-{name}-{}", &tab[6..]));
            }
            s.app.shelf.brush_mut().second = None;
            s.run();
            s.wave(1, Tool::Finger, 0.3);
            let one = s.painted();
            assert!(one > 500, "{one}");
            // The hand is there before the pen, and must not leave a mark.
            let [left, top, width, height] = s.ui.pad().unwrap();
            let corner = Vec2::new((left + width) as f32, (top + height) as f32) - 30.0;
            assert!(s.point(7, Tool::Finger, Phase::Down, corner));
            s.wave(2, Tool::Pen, 0.7);
            assert!(s.point(8, Tool::Finger, Phase::Down, corner));
            s.run();
            let two = s.painted();
            s.pad.release();
            s.run();
            assert_eq!(s.painted(), two);
            assert!(two > one + 500);
            let pixels = s.shot("maker-pad");
            let at = ((corner.y as u32 * size.0 + corner.x as u32) * 4) as usize;
            assert!(pixels[at] > 200, "the palm left a mark");
        }
    }
}
