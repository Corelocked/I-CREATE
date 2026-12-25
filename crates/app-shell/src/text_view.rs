//! Where texts are typed, what can be set about them, and the list of fonts. The same on
//! desktop and tablet, apart from the size.

use crate::fonts::{FontEntry, FontKey, key};
use crate::gallery_view::{DIM, main_button};
use crate::icons::{self, Icon};
use crate::tablet::tablet_wide_slider;
use crate::ui::{
    ACCENT, RAISED, TEXT, color32, list, look, percent, setting, surface, toggle_button,
};
use crate::{App, FileRequest, TextAnswer};
use core_engine::{TextAlign, TextBlock};
use egui::{
    Align, Align2, Color32, CornerRadius, Layout, Rect, RichText, Sense, Stroke, StrokeKind, Ui,
    pos2, vec2,
};
use std::collections::{HashMap, HashSet};
use std::ops::{Range, RangeInclusive};
use std::sync::Arc;
use text_engine::{Bytes, FaceInfo, LICENCES, Sample};

type Rects = HashMap<&'static str, Rect>;

/// Of characters, each of which can take four bytes.
const MOST_LETTERS: usize = TextBlock::MOST_TEXT / 4;
/// Of the names of fonts, in points. They are drawn larger than that and made to fit.
const SAMPLE: f32 = 30.0;
/// More than there is room for on any screen.
const MOST_SAMPLES: usize = 96;
/// So wide that there would be more line than letter.
const MOST_OUTLINE: f32 = 0.3;

/// The page that is shown instead of the settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Page {
    #[default]
    Settings,
    Fonts,
    /// Who made the fonts that come with the app.
    About,
}

/// The fonts of one name.
struct Family {
    name: String,
    /// To be found with.
    small: String,
    faces: Range<usize>,
    /// Some of it was added by the user, and can be removed.
    own: bool,
}

struct Shown {
    texture: egui::TextureHandle,
    /// The last run it was seen in.
    seen: u64,
}

/// What the interface remembers about texts.
#[derive(Default)]
pub(crate) struct TextView {
    page: Page,
    fonts: Vec<FontEntry>,
    families: Vec<Family>,
    search: String,
    /// A family that the user may want to remove.
    removing: Option<String>,
    /// Files with fonts to remove.
    removed: Vec<u64>,
    samples: HashMap<FontKey, Shown>,
    asked: HashSet<FontKey>,
    wanted: Vec<FaceInfo>,
    /// Pixels in a sample from top to bottom.
    height: usize,
    run: u64,
    /// Fonts of the system that help out, with those of the interface.
    helpers: Option<egui::FontDefinitions>,
    /// The part of the field that can be seen, while something is typed there.
    field: Option<Rect>,
    /// It is there to be typed in.
    has_field: bool,
}

/// What the user did in the editor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TextStep {
    Done,
    Cancel,
    /// Choose a colour.
    Color,
}

impl TextView {
    pub fn set_fonts(&mut self, fonts: Vec<FontEntry>) {
        self.families.clear();
        for (index, entry) in fonts.iter().enumerate() {
            let name = &entry.info.family;
            match self.families.last_mut() {
                Some(last) if last.name == *name => {
                    last.faces.end = index + 1;
                    last.own |= entry.own;
                }
                _ => self.families.push(Family {
                    name: name.clone(),
                    small: name.to_lowercase(),
                    faces: index..index + 1,
                    own: entry.own,
                }),
            }
        }
        let known: HashSet<_> = fonts.iter().map(|entry| key(&entry.info)).collect();
        self.samples.retain(|key, _| known.contains(key));
        self.fonts = fonts;
    }

    #[cfg(test)]
    pub fn fonts(&self) -> &[FontEntry] {
        &self.fonts
    }

    /// Fonts whose names should be drawn, and how high in pixels.
    pub fn take_wanted(&mut self) -> (Vec<FaceInfo>, usize) {
        (std::mem::take(&mut self.wanted), self.height)
    }

    pub fn take_removed(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.removed)
    }

    /// One of those that were wanted. Empty ones cannot be drawn.
    pub fn show_sample(&mut self, ctx: &egui::Context, key: FontKey, sample: &Sample) {
        if !self.asked.remove(&key) {
            // For a screen that has changed since.
            return;
        }
        let empty = Sample {
            width: 1,
            height: 1,
            alpha: vec![0],
        };
        let sample = if sample.alpha.is_empty() {
            &empty
        } else {
            sample
        };
        let pixels = sample.alpha.iter().map(|a| Color32::from_white_alpha(*a));
        let image = egui::ColorImage::new([sample.width, sample.height], pixels.collect());
        let texture = ctx.load_texture("font", image, egui::TextureOptions::LINEAR);
        let seen = self.run;
        self.samples.insert(key, Shown { texture, seen });
    }

    /// A font that has characters the interface does not have.
    pub fn add_helper(&mut self, ctx: &egui::Context, bytes: Bytes, index: u32) {
        let fonts = self.helpers.get_or_insert_default();
        let name = format!("helper {}", fonts.font_data.len());
        let data = egui::FontData {
            font: bytes,
            index,
            tweak: Default::default(),
        };
        fonts.font_data.insert(name.clone(), Arc::new(data));
        for family in fonts.families.values_mut() {
            family.push(name.clone());
        }
        ctx.set_fonts(fonts.clone());
    }

    /// Before anything is shown.
    pub fn start_run(&mut self, pixels_per_point: f32) {
        self.run += 1;
        (self.field, self.has_field) = (None, false);
        let height = (SAMPLE * pixels_per_point).round().clamp(8.0, 200.0) as usize;
        if self.height != height {
            self.height = height;
            self.samples.clear();
            self.asked.clear();
        }
        if self.samples.len() > MOST_SAMPLES {
            let last = self.run - 1;
            self.samples.retain(|_, shown| shown.seen >= last);
        }
    }

    /// The part of the field that can be seen, while something is typed there.
    pub fn field_rect(&self) -> Option<Rect> {
        self.field
    }

    /// Go on typing where that was last done. Returns whether there is a field for it.
    pub fn type_again(&self, ctx: &egui::Context) -> bool {
        if self.has_field {
            ctx.memory_mut(|memory| memory.request_focus(field_id()));
        }
        self.has_field
    }

    /// Returns whether there was another page than the first one.
    pub fn go_back(&mut self) -> bool {
        self.page = match self.page {
            Page::Settings => return false,
            Page::Fonts => Page::Settings,
            Page::About => Page::Fonts,
        };
        self.removing = None;
        true
    }

    /// Everything about the text that is being written. `room` is how high this can get.
    pub fn editor(
        &mut self,
        ui: &mut Ui,
        app: &mut App,
        width: f32,
        room: f32,
        rects: &mut Rects,
    ) -> Option<TextStep> {
        let bottom = ui.cursor().top() + room;
        // A mouse needs a bar to scroll with.
        let width = if look(ui).tablet { width } else { width - 14.0 };
        if app.texting().is_some_and(|texting| texting.focus) {
            self.page = Page::Settings;
        }
        let step = self.header(ui, width, rects);
        match self.page {
            Page::Settings => {
                self.field(ui, app, width, rects);
                self.remarks(ui, app);
                let room = bottom - ui.cursor().top();
                let mut more = None;
                list(ui, "text settings", room, |ui| {
                    more = self.settings(ui, app, width, rects);
                });
                step.or(more)
            }
            Page::Fonts => {
                let room = bottom - ui.cursor().top();
                self.choose_font(ui, app, width, room, rects);
                step
            }
            Page::About => {
                let room = bottom - ui.cursor().top();
                list(ui, "about fonts", room, |ui| about(ui, width));
                step
            }
        }
    }

    fn header(&mut self, ui: &mut Ui, width: f32, rects: &mut Rects) -> Option<TextStep> {
        let height = look(ui).touch.max(36.0);
        let mut step = None;
        let row = Layout::left_to_right(Align::Center);
        ui.allocate_ui_with_layout(vec2(width, height), row, |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if self.page != Page::Settings {
                let back = ui.add(egui::Button::new("Back").min_size(vec2(64.0, height)));
                rects.insert("text back", back.rect);
                if back.clicked() {
                    self.go_back();
                }
                let title = match self.page {
                    Page::About => "About the fonts",
                    _ => "Fonts",
                };
                ui.label(RichText::new(title).size(18.0).strong());
                return;
            }
            ui.label(RichText::new("Text").size(18.0).strong());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let done = main_button(ui, "Done", 76.0);
                rects.insert("text done", done.rect);
                if done.clicked() {
                    step = Some(TextStep::Done);
                }
                let cancel = egui::Button::new("Cancel").min_size(vec2(72.0, height));
                let cancel = ui
                    .add(cancel)
                    .on_hover_text("Leave everything as it was before");
                rects.insert("text cancel", cancel.rect);
                if cancel.clicked() {
                    step = Some(TextStep::Cancel);
                }
            });
        });
        step
    }

    fn field(&mut self, ui: &mut Ui, app: &mut App, width: f32, rects: &mut Rects) {
        let Some(texting) = app.texting_mut() else {
            return;
        };
        let look = look(ui);
        let id = field_id();
        self.has_field = true;
        let rows = ui.text_style_height(&egui::TextStyle::Body);
        let margin = look.field_margin.unwrap_or(vec2(8.0, 6.0));
        let height = rows * 3.0 + margin.y * 2.0;
        let field = egui::ScrollArea::vertical()
            .id_salt("text field")
            .max_height(height)
            .min_scrolled_height(height)
            .auto_shrink(false)
            .show(ui, |ui| {
                let field = egui::TextEdit::multiline(&mut texting.block.content)
                    .id(id)
                    .hint_text("Write here")
                    .desired_rows(3)
                    .desired_width(width)
                    .margin(margin)
                    .char_limit(MOST_LETTERS);
                ui.add(field)
            });
        let seen = field.inner_rect;
        rects.insert("text field", seen);
        if std::mem::take(&mut texting.focus) {
            let end = egui::text::CCursor::new(texting.block.content.chars().count());
            let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
            let range = egui::text::CCursorRange::one(end);
            state.cursor.set_char_range(Some(range));
            egui::TextEdit::store_state(ui.ctx(), id, state);
            field.inner.request_focus();
        }
        if field.inner.has_focus() {
            self.field = Some(seen);
        }
    }

    /// What the user should know about the characters and the font.
    fn remarks(&self, ui: &mut Ui, app: &App) {
        let Some(texting) = app.texting() else {
            return;
        };
        let font = &texting.block.font;
        let here = self.fonts.iter().any(|e| e.info.family == font.family);
        let mut remark = |text: String| {
            ui.label(RichText::new(text).size(13.0).color(ACCENT));
        };
        if !(font.family.is_empty() || here || self.fonts.is_empty()) {
            let name = &font.family;
            remark(if texting.replaced {
                format!("The font {name} is not on this device, so another one is used.")
            } else {
                format!(
                    "The font {name} is not on this device. If you change this text, it gets \
                     another one."
                )
            });
        }
        if !texting.missing.is_empty() {
            let some: Vec<_> = texting
                .missing
                .iter()
                .take(8)
                .map(char::to_string)
                .collect();
            let some = some.join(" ");
            remark(format!("No font on this device has: {some}"));
        }
    }

    fn settings(
        &mut self,
        ui: &mut Ui,
        app: &mut App,
        width: f32,
        rects: &mut Rects,
    ) -> Option<TextStep> {
        let touch = look(ui).touch.max(36.0);
        let mut step = None;
        self.font_button(ui, app, vec2(width, touch), rects);
        let most = app.canvas.width.max(app.canvas.height) as f32;
        let texting = app.texting_mut()?;
        let block = &mut texting.block;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.spacing_mut().button_padding.x = 4.0;
            let size = vec2(((width - 24.0) / 5.0).floor(), touch);
            for (name, text, on, hint) in [
                (
                    "text bold",
                    RichText::new("B").strong(),
                    &mut block.bold,
                    "Bold",
                ),
                (
                    "text italic",
                    RichText::new("I").italics(),
                    &mut block.italic,
                    "Italic",
                ),
            ] {
                let response = toggle_button(ui, *on, text.size(17.0), size).on_hover_text(hint);
                rects.insert(name, response.rect);
                if response.clicked() {
                    *on = !*on;
                }
            }
            ui.add_space(4.0);
            for (name, icon, align, hint) in [
                (
                    "text left",
                    Icon::AlignLeft,
                    TextAlign::Left,
                    "Lines start below each other",
                ),
                (
                    "text middle",
                    Icon::AlignMiddle,
                    TextAlign::Center,
                    "Lines have the same middle",
                ),
                (
                    "text right",
                    Icon::AlignRight,
                    TextAlign::Right,
                    "Lines end below each other",
                ),
            ] {
                let on = block.align == align;
                let response = toggle_button(ui, on, "", size).on_hover_text(hint);
                let mark = Rect::from_center_size(response.rect.center(), vec2(22.0, 22.0));
                icons::paint(ui.painter(), mark, icon, TEXT);
                rects.insert(name, response.rect);
                if response.clicked() {
                    block.align = align;
                }
            }
        });
        // Equal steps are equal factors.
        let sizes = 4f32.ln()..=(most.max(200.0)).min(*TextBlock::SIZES.end()).ln();
        let mut size = block.size.ln();
        let response = dial(ui, "Size", &mut size, sizes, |v| {
            format!("{:.0} px", v.exp())
        });
        rects.insert("text size", response.rect);
        if response.changed() {
            block.size = size.exp().round();
        }
        let mut width_of_line = block.outline.map_or(0.0, |line| line.width);
        let off = |v: f32| if v <= 0.0 { "Off".into() } else { percent(v) };
        let range = 0.0..=MOST_OUTLINE.max(width_of_line);
        let line = dial(ui, "Outline", &mut width_of_line, range, off);
        rects.insert("text outline", line.rect);
        let (letters, outline) = (block.color, block.outline.map(|line| line.color));
        let on_line = texting.colors_outline;
        if line.changed() {
            app.set_text_outline(width_of_line);
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let half = vec2(((width - 8.0) * 0.5).floor(), touch);
            for (name, word, color, is_line) in [
                ("text colour", "Letters", Some(letters), false),
                ("text outline colour", "Outline", outline, true),
            ] {
                let Some(color) = color else {
                    continue;
                };
                let response = color_button(ui, word, color, half, on_line == is_line);
                rects.insert(name, response.rect);
                if response.clicked() {
                    app.choose_text_color(is_line);
                    step = Some(TextStep::Color);
                }
            }
        });
        let block = &mut app.texting_mut()?.block;
        let range = TextBlock::LINE_SPACINGS;
        let lines = dial(ui, "Lines", &mut block.line_spacing, range, percent);
        rects.insert("text lines", lines.rect);
        let range = TextBlock::LETTER_SPACINGS;
        let spacing = &mut block.letter_spacing;
        let letters = dial(ui, "Spacing", spacing, range, percent);
        rects.insert("text letters", letters.rect);
        if letters.changed() && block.letter_spacing.abs() < 0.01 {
            // It should be easy to find again.
            block.letter_spacing = 0.0;
        }
        if !block.content.trim().is_empty() {
            let button = egui::Button::new("Turn into paint").min_size(vec2(width, touch));
            let hint = "To draw on it, erase or bend it. The words cannot be changed any more";
            let response = ui.add(button).on_hover_text(hint);
            rects.insert("text into paint", response.rect);
            if response.clicked() {
                app.text_to_paint();
            }
        }
        step
    }

    /// The chosen font, to choose another one.
    fn font_button(&mut self, ui: &mut Ui, app: &App, size: egui::Vec2, rects: &mut Rects) {
        let Some(texting) = app.texting() else {
            return;
        };
        let font = &texting.block.font;
        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
        rects.insert("text font", rect);
        let line = Stroke::new(1.0, if response.hovered() { ACCENT } else { RAISED });
        ui.painter().rect(
            rect,
            CornerRadius::same(8),
            RAISED,
            line,
            StrokeKind::Inside,
        );
        let arrow = Rect::from_center_size(rect.right_center() - vec2(18.0, 0.0), vec2(16.0, 16.0));
        icons::paint(ui.painter(), arrow, Icon::Down, TEXT);
        let inside = rect.with_max_x(arrow.left() - 6.0);
        let family = self.families.iter().find(|f| f.name == font.family);
        match family.map(|family| family.faces.start) {
            Some(face) => self.name(ui, face, inside),
            None => {
                let at = inside.left_center() + vec2(10.0, 0.0);
                let name = if font.family.is_empty() {
                    "Font"
                } else {
                    &font.family
                };
                let font = egui::FontId::proportional(15.0);
                ui.painter()
                    .with_clip_rect(inside)
                    .text(at, Align2::LEFT_CENTER, name, font, TEXT);
            }
        }
        if response.on_hover_text("Choose a font").clicked() {
            self.page = Page::Fonts;
            self.search.clear();
            self.removing = None;
        }
    }

    /// The name of a font, written with it as soon as that is there.
    fn name(&mut self, ui: &Ui, face: usize, rect: Rect) {
        let info = &self.fonts[face].info;
        let key = key(info);
        let room = rect.shrink2(vec2(10.0, 4.0));
        match self.samples.get_mut(&key) {
            Some(shown) => {
                shown.seen = self.run;
                let size = shown.texture.resolution_vec2() / ui.ctx().pixels_per_point();
                let scale = (room.size() / size).min_elem().min(1.0);
                let at = Align2::LEFT_CENTER.align_size_within_rect(size * scale, room);
                let all = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                ui.painter().image(shown.texture.id(), at, all, TEXT);
            }
            None => {
                if self.asked.insert(key) {
                    self.wanted.push(info.clone());
                }
                let font = egui::FontId::proportional(15.0);
                let color = TEXT.gamma_multiply(0.5);
                ui.painter().with_clip_rect(room).text(
                    room.left_center(),
                    Align2::LEFT_CENTER,
                    &info.family,
                    font,
                    color,
                );
            }
        }
    }

    fn choose_font(
        &mut self,
        ui: &mut Ui,
        app: &mut App,
        width: f32,
        room: f32,
        rects: &mut Rects,
    ) {
        let look = look(ui);
        let bottom = ui.cursor().top() + room;
        let height = look.touch.max(36.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let button = egui::Button::new("Import...").min_size(vec2(96.0, height));
            let hint = "Font files (.ttf, .otf, .ttc), or a .zip with some of them";
            let import = ui.add(button).on_hover_text(hint);
            rects.insert("import fonts", import.rect);
            if import.clicked() {
                app.file(FileRequest::ChooseFonts);
            }
            let margin = look.field_margin.unwrap_or(vec2(8.0, 9.0));
            let search = egui::TextEdit::singleline(&mut self.search)
                .hint_text("Search")
                .margin(margin)
                .desired_width(width - import.rect.width() - 8.0);
            let search = ui.add(search);
            rects.insert("search fonts", search.rect);
        });
        let search = self.search.trim().to_lowercase();
        let found: Vec<_> = (0..self.families.len())
            .filter(|index| self.families[*index].small.contains(&search))
            .collect();
        if found.is_empty() && !search.is_empty() {
            ui.label("There is no font of this name here.");
        }
        let note = height + 6.0;
        let height = (bottom - ui.cursor().top() - note).max(look.row * 1.5);
        let mut chosen = None;
        ui.spacing_mut().item_spacing.y = 2.0;
        egui::ScrollArea::vertical()
            .id_salt("fonts")
            .scroll_source(egui::scroll_area::ScrollSource::ALL)
            .max_height(height)
            .min_scrolled_height(height)
            .auto_shrink([false, true])
            // Only those that can be seen are drawn.
            .show_rows(ui, look.row, found.len(), |ui, rows| {
                for index in &found[rows] {
                    if self.font_row(ui, app, *index, width, rects) {
                        chosen = Some(*index);
                    }
                }
            });
        if let Some(family) = chosen.map(|index| &self.families[index])
            && let Some(texting) = app.texting_mut()
        {
            let info = &self.fonts[family.faces.start].info;
            texting.block.font = info.font_ref();
            self.page = Page::Settings;
        }
        let button = egui::Button::new(RichText::new("About the fonts").size(13.0).color(DIM));
        let about = ui.add(button.frame(false).min_size(vec2(width, note - 6.0)));
        rects.insert("about fonts", about.rect);
        if about.clicked() {
            self.page = Page::About;
        }
    }

    /// Returns whether it was chosen.
    fn font_row(
        &mut self,
        ui: &mut Ui,
        app: &App,
        index: usize,
        width: f32,
        rects: &mut Rects,
    ) -> bool {
        let look = look(ui);
        let family = &self.families[index];
        let (own, faces) = (family.own, family.faces.clone());
        let current = app.texting().map(|t| &t.block.font.family);
        let is_current = current == Some(&family.name);
        if self.removing.as_ref() == Some(&family.name) {
            self.ask_to_remove(ui, index, width, rects);
            return false;
        }
        let (rect, response) = ui.allocate_exact_size(vec2(width, look.row), Sense::click());
        if is_current || response.hovered() {
            let fill = if is_current {
                ACCENT.gamma_multiply(0.28)
            } else {
                RAISED
            };
            ui.painter().rect_filled(rect, CornerRadius::same(8), fill);
        }
        let mut right = rect.right();
        if own {
            let side = vec2(look.icon_button.x, rect.height());
            let place = Rect::from_min_size(pos2(right - side.x, rect.top()), side);
            let remove = ui.interact(place, response.id.with("remove"), Sense::click());
            let mark = Rect::from_center_size(place.center(), vec2(18.0, 18.0));
            icons::paint(ui.painter(), mark, Icon::Delete, TEXT.gamma_multiply(0.7));
            rects.insert("remove font", place);
            if remove.on_hover_text("Remove this font").clicked() {
                self.removing = Some(self.families[index].name.clone());
            }
            right = place.left();
        }
        // Which ones there are, if there is more than the plain one.
        let mut marks = String::new();
        let infos = || self.fonts[faces.clone()].iter().map(|entry| &entry.info);
        if infos().any(|info| info.bold || info.any_weight) {
            marks.push('B');
        }
        if infos().any(|info| info.italic) {
            marks.push_str(if marks.is_empty() { "I" } else { " I" });
        }
        if !marks.is_empty() {
            let font = egui::FontId::proportional(12.0);
            let at = pos2(right - 8.0, rect.center().y);
            let color = TEXT.gamma_multiply(0.55);
            let marks = (ui.painter()).text(at, Align2::RIGHT_CENTER, marks, font, color);
            right = marks.left();
        }
        self.name(ui, faces.start, rect.with_max_x(right));
        let name = match (is_current, own) {
            (true, _) => "font in use",
            (_, true) => "own font",
            _ => "other font",
        };
        rects.insert(name, rect.with_max_x(right));
        response.clicked()
    }

    /// The files of a family that can be removed, and the other families in them.
    fn goes_along(&self, index: usize) -> (HashSet<u64>, Vec<&str>) {
        let family = &self.families[index];
        let own = self.fonts[family.faces.clone()].iter().filter(|e| e.own);
        let files: HashSet<_> = own.map(|entry| entry.info.hash).collect();
        let has = |f: &&Family| {
            let mut fonts = self.fonts[f.faces.clone()].iter();
            f.name != family.name && fonts.any(|e| files.contains(&e.info.hash))
        };
        let others = self.families.iter().filter(has);
        let others = others.map(|f| f.name.as_str()).collect();
        (files, others)
    }

    fn ask_to_remove(&mut self, ui: &mut Ui, index: usize, width: f32, rects: &mut Rects) {
        let height = look(ui).row;
        let row = Layout::right_to_left(Align::Center);
        ui.allocate_ui_with_layout(vec2(width, height), row, |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.spacing_mut().button_padding.x = 8.0;
            let size = vec2(68.0, height.min(48.0));
            let remove = ui.add(egui::Button::new("Remove").min_size(size));
            rects.insert("remove font for good", remove.rect);
            let keep = ui.add(egui::Button::new("Keep").min_size(size));
            rects.insert("keep font", keep.rect);
            let (files, others) = self.goes_along(index);
            let text = match others[..] {
                [] => "Remove it? Drawings stay as they are".to_owned(),
                [other] => format!("Remove it, and {other} with it? Drawings stay as they are"),
                _ => format!("Remove all {} fonts of this file?", others.len() + 1),
            };
            ui.add(egui::Label::new(RichText::new(text).size(13.0)).wrap());
            if remove.clicked() {
                self.removed.extend(files);
            }
            if remove.clicked() || keep.clicked() {
                self.removing = None;
            }
        });
    }
}

fn field_id() -> egui::Id {
    egui::Id::unique("text field")
}

/// A setting, large enough for fingers where it has to be.
fn dial(
    ui: &mut Ui,
    label: &'static str,
    value: &mut f32,
    range: RangeInclusive<f32>,
    format: impl Fn(f32) -> String,
) -> egui::Response {
    let look = look(ui);
    if !look.tablet {
        return setting(ui, label, value, range, format);
    }
    let width = ui.available_width();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let (rect, _) = ui.allocate_exact_size(vec2(64.0, look.touch), Sense::hover());
        let font = egui::TextStyle::Body.resolve(ui.style());
        let painter = ui.painter();
        painter.text(rect.left_center(), Align2::LEFT_CENTER, label, font, TEXT);
        let slider = (width - 64.0 - 56.0 - 16.0).max(80.0);
        let id = &format!("text {label}");
        let response = tablet_wide_slider(ui, id, value, range, slider);
        ui.label(format(*value));
        response
    })
    .inner
}

fn about(ui: &mut Ui, width: f32) {
    ui.set_width(width);
    ui.label(
        "These fonts come with iCreate. They are free for everything you draw, under the SIL \
         Open Font License. For fonts you import yourself, their own terms count.",
    );
    for (name, licence) in LICENCES {
        egui::CollapsingHeader::new(name).show(ui, |ui| {
            ui.label(RichText::new(licence).size(12.0));
        });
    }
}

fn color_button(
    ui: &mut Ui,
    word: &str,
    color: [f32; 3],
    size: egui::Vec2,
    on: bool,
) -> egui::Response {
    let response = toggle_button(ui, on, "", size);
    let rect = response.rect;
    let side = rect.height() - 14.0;
    let place = Rect::from_min_size(rect.min + vec2(7.0, 7.0), vec2(side, side));
    let line = Stroke::new(1.5, TEXT.gamma_multiply(0.6));
    let corners = CornerRadius::same(6);
    ui.painter()
        .rect(place, corners, color32(color), line, StrokeKind::Outside);
    let at = pos2(place.right() + 10.0, rect.center().y);
    let font = egui::FontId::proportional(14.0);
    ui.painter().text(at, Align2::LEFT_CENTER, word, font, TEXT);
    response.on_hover_text("Choose its colour")
}

/// Asks what should happen to a text that would be painted on.
pub(crate) fn text_question(ctx: &egui::Context, app: &mut App, rects: &mut Rects) {
    let Some(question) = app.text_question() else {
        return;
    };
    let mut answer = None;
    egui::Area::new(egui::Id::unique("text question"))
        .anchor(Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .order(egui::Order::Foreground)
        .fade_in(false)
        .show(ctx, |ui| {
            surface(ui).inner_margin(16).show(ui, |ui| {
                ui.set_width(280.0);
                ui.spacing_mut().item_spacing.y = 8.0;
                ui.label(RichText::new("This layer is a text").size(18.0).strong());
                ui.label(
                    "Once it is turned into paint, it can be drawn on and changed like \
                     everything else, but its words stay as they are.",
                );
                let size = vec2(280.0, look(ui).touch.max(38.0));
                let mut button = |name, text: &str, wanted, main| {
                    let response = if main {
                        main_button(ui, text, size.x)
                    } else {
                        ui.add(egui::Button::new(text).min_size(size))
                    };
                    rects.insert(name, response.rect);
                    if response.clicked() {
                        answer = Some(wanted);
                    }
                };
                if question.can_add {
                    let text = "Paint on a new layer above";
                    button("text new layer", text, TextAnswer::NewLayer, true);
                }
                let text = "Turn into paint";
                button(
                    "text to paint",
                    text,
                    TextAnswer::ToPaint,
                    !question.can_add,
                );
                button("text stays", "Cancel", TextAnswer::Cancel, false);
            });
        });
    if let Some(answer) = answer {
        app.answer_text(answer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(family: &str, hash: u64, own: bool) -> FontEntry {
        let info = FaceInfo {
            family: family.into(),
            style: "Regular".into(),
            bold: false,
            italic: false,
            any_weight: false,
            hash,
            index: 0,
        };
        FontEntry { info, own }
    }

    #[test]
    fn whatever_was_imported_can_be_removed() {
        let mut view = TextView::default();
        // Two of them are in one file, and one is called like a font of the app.
        view.set_fonts(vec![
            entry("Lora", 1, false),
            entry("Lora", 2, true),
            entry("Nunito", 3, false),
            entry("One", 4, true),
            entry("Two", 4, true),
        ]);
        let own: Vec<_> = view.families.iter().map(|family| family.own).collect();
        assert_eq!(own, [true, false, true, true]);
        assert_eq!(view.goes_along(0), ([2].into(), vec![]));
        assert_eq!(view.goes_along(2), ([4].into(), vec!["Two"]));
    }
}
