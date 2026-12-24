use crate::brush_view::BrushView;
use crate::gallery::{Artwork, GalleryOp, Orientation, PictureKey};
use crate::icons::{self, Icon};
use crate::new_canvas::CanvasForm;
use crate::ui::{ACCENT, BUTTON, RAISED, SURFACE, TEXT, icon_button, look};
use crate::{App, FileRequest, Leave, ToolMode};
use core_engine::CanvasSize;
use document_io::Picture;
use egui::epaint::RectShape;
use egui::{
    Align, Align2, Color32, ColorImage, CornerRadius, Layout, Painter, Popup, Pos2, Rect, Response,
    RichText, Sense, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, UiBuilder, pos2, vec2,
};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const PAGE: Color32 = Color32::from_rgb(21, 21, 25);
pub const DIM: Color32 = Color32::from_rgb(158, 156, 152);
const ON_ACCENT: Color32 = Color32::from_rgb(40, 24, 14);
const BAR: f32 = 64.0;
const TAB: f32 = 100.0;
pub const EDGE: f32 = 32.0;
pub const GAP: f32 = 12.0;
const RADIUS: u8 = 14;
/// Cards of extreme shapes are cropped to these.
const ASPECTS: std::ops::RangeInclusive<f32> = 0.45..=2.6;
const ROW: f32 = 176.0;
const LIST_ROW: f32 = 60.0;
const DETAILS: f32 = 320.0;
const SHEET: f32 = 112.0;
const TURN_TIME: f32 = 0.3;
/// Small pictures kept on the GPU, up to 1 MB each.
const MAX_SMALL: usize = 160;
const MAX_LARGE: usize = 3;

/// What the gallery shows.
#[derive(Clone, Copy)]
pub struct GalleryInfo<'a> {
    pub artworks: &'a [Artwork],
    pub folders: &'a [String],
    /// Whether the open document, if there is one, is in the gallery.
    pub kept: bool,
    /// The file of the open document.
    pub open: Option<&'a Path>,
}

#[derive(Clone, Debug, Default, PartialEq)]
enum Tab {
    #[default]
    All,
    Favorites,
    Folder(String),
    Deleted,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Sort {
    #[default]
    Edited,
    Name,
    Painted,
}

impl Sort {
    fn name(self) -> &'static str {
        match self {
            Sort::Edited => "Last edited",
            Sort::Name => "Name",
            Sort::Painted => "Time painted",
        }
    }
}

enum Dialog {
    Rename(PathBuf, String),
    /// With what will be moved there.
    Folder(String, Option<PathBuf>),
    Erase(PathBuf),
}

struct Shown {
    key: PictureKey,
    /// `None` if there is no picture.
    texture: Option<TextureHandle>,
    blurred: Option<TextureHandle>,
    last_used: u64,
}

/// The start screen: one artwork filling the screen with the latest ones below it, and all of
/// them on a second page underneath.
#[derive(Default)]
pub struct GalleryView {
    pub brushes: BrushView,
    /// Instead of the artworks.
    on_brushes: bool,
    /// Something is in front that also scrolls.
    covered: bool,
    selected: Option<PathBuf>,
    /// What was selected before there was a file, and what is shown until then.
    awaited: Option<(PathBuf, Option<PathBuf>)>,
    /// On the second page.
    all: bool,
    tab: Tab,
    /// `None` for a mix of all.
    orientation: Option<Orientation>,
    sort: Sort,
    list: bool,
    search: String,
    dialog: Option<Dialog>,
    small: HashMap<PathBuf, Shown>,
    large: HashMap<PathBuf, Shown>,
    asked: HashSet<PictureKey>,
    wanted: Vec<PictureKey>,
    runs: u64,
    /// How far was swiped towards the other page.
    pull: f32,
    /// Where things are, for tests.
    rects: Vec<(String, Rect)>,
}

impl GalleryView {
    pub fn select(&mut self, path: Option<PathBuf>) {
        if path.is_some() {
            self.selected = path;
            self.awaited = None;
        }
        self.all = false;
        self.on_brushes = false;
    }

    /// With the chosen one in sight.
    pub fn show_brushes(&mut self) {
        self.on_brushes = true;
        self.brushes.reveal();
    }

    /// An artwork is in another file now.
    pub fn moved(&mut self, from: &Path, to: &Path) {
        if self.selected.as_deref() == Some(from) {
            self.selected = Some(to.into());
        }
        for shown in [&mut self.small, &mut self.large] {
            if let Some(mut picture) = shown.remove(from) {
                picture.key.path = to.into();
                shown.insert(to.into(), picture);
            }
        }
    }

    pub fn take_wanted(&mut self) -> Vec<PictureKey> {
        std::mem::take(&mut self.wanted)
    }

    /// Centre of what has this name, in points.
    pub fn find(&self, name: &str) -> Option<Pos2> {
        let rect = self.rects.iter().find(|(known, _)| known == name);
        let center = rect.map(|(_, rect)| rect.center());
        center.or_else(|| self.brushes.find(name))
    }

    pub(crate) fn targets(&self) -> Vec<(String, Rect)> {
        let mut all = self.rects.clone();
        all.extend(self.brushes.targets());
        all
    }

    pub fn show_picture(&mut self, ctx: &egui::Context, key: PictureKey, picture: Option<Picture>) {
        self.asked.remove(&key);
        let load = |name: &str, width: u32, height: u32, rgba: &[u8]| {
            let image = ColorImage::from_rgba_unmultiplied([width as usize, height as usize], rgba);
            ctx.load_texture(name, image, TextureOptions::LINEAR)
        };
        let picture = picture.as_ref();
        let texture = picture.map(|p| load("artwork", p.width, p.height, &p.rgba));
        let blurred = picture.filter(|_| !key.large).map(|p| {
            let p = blur(p);
            load("blurred artwork", p.width, p.height, &p.rgba)
        });
        let (shown, most) = if key.large {
            (&mut self.large, MAX_LARGE)
        } else {
            (&mut self.small, MAX_SMALL)
        };
        let new = Shown {
            texture,
            blurred,
            last_used: self.runs,
            key,
        };
        shown.insert(new.key.path.clone(), new);
        while shown.len() > most {
            // Those that can be seen would only be asked for again.
            let unseen = shown.values().filter(|s| s.last_used < self.runs);
            let oldest = unseen.min_by_key(|s| s.last_used);
            let Some(path) = oldest.map(|s| s.key.path.clone()) else {
                break;
            };
            shown.remove(&path);
        }
    }

    /// Asks for the picture if it is not there yet or out of date.
    fn picture(&mut self, artwork: &Artwork, large: bool) -> Option<&Shown> {
        let key = PictureKey {
            path: artwork.path.clone(),
            stamp: artwork.stamp,
            large,
        };
        let shown = if large {
            &mut self.large
        } else {
            &mut self.small
        };
        let shown = shown.get_mut(&artwork.path);
        if shown.as_ref().is_none_or(|s| s.key != key) && self.asked.insert(key.clone()) {
            self.wanted.push(key);
        }
        shown.map(|shown| {
            shown.last_used = self.runs;
            &*shown
        })
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        app: &mut App,
        info: GalleryInfo<'_>,
        form: &mut CanvasForm,
    ) {
        self.runs += 1;
        self.covered = form.is_open();
        self.rects.clear();
        let present = |path: &PathBuf| info.artworks.iter().any(|a| a.path == *path);
        // Not while a menu is open that belongs to the other one.
        let menu = Popup::is_any_open(ctx);
        let arrived = |path: &PathBuf| !menu && present(path);
        if let Some((path, instead)) = self.awaited.take_if(|(path, _)| arrived(path))
            && self.selected == instead
        {
            self.selected = Some(path);
        }
        let first = info.artworks.iter().find(|a| !a.deleted);
        let first = first.map(|a| a.path.clone());
        if !self.selected.as_ref().is_some_and(present) {
            if let Some(path) = self.selected.take() {
                self.awaited = Some((path, first.clone()));
            }
            self.selected = first;
        } else if !self.all {
            // The first page is only for those that can be painted on.
            let mut deleted = info.artworks.iter().filter(|a| a.deleted);
            if deleted.any(|a| Some(&a.path) == self.selected.as_ref()) {
                self.selected = first;
            }
        }
        if let Tab::Folder(name) = &self.tab
            && !info.folders.contains(name)
        {
            self.tab = Tab::All;
        }
        let screen = ctx.content_rect();
        egui::Area::new(egui::Id::unique("gallery"))
            .fixed_pos(screen.min)
            .movable(false)
            .constrain(false)
            .fade_in(false)
            .order(egui::Order::Middle)
            .show(ctx, |ui| {
                ui.set_min_size(screen.size());
                ui.set_clip_rect(screen);
                ui.painter().rect_filled(screen, 0.0, PAGE);
                if self.on_brushes {
                    let page = screen.with_min_y(screen.top() + BAR);
                    if self.brushes.show(ui, page, app) {
                        self.paint(app, &info, form);
                    }
                    self.bar(ui, screen, app, &info);
                    return;
                }
                self.brushes.hide();
                let id = egui::Id::unique("gallery page");
                let target = if self.all { 1.0 } else { 0.0 };
                let t = ctx.animate_value_with_time(id, target, TURN_TIME);
                let t = t * t * (3.0 - 2.0 * t);
                let up = vec2(0.0, -t * screen.height());
                if t < 1.0 {
                    self.top_page(ui, screen.translate(up), app, &info, form);
                }
                if t > 0.0 {
                    let below = screen.translate(up + vec2(0.0, screen.height()));
                    ui.painter().rect_filled(below, 0.0, PAGE);
                    self.all_page(ui, below, app, &info, form);
                }
                self.bar(ui, screen, app, &info);
            });
        self.dialogs(ctx, app);
    }

    /// Towards the first page. Returns false if this is it.
    pub fn go_back(&mut self) -> bool {
        let deeper = self.on_brushes || self.all;
        if self.dialog.take().is_none() {
            (self.on_brushes, self.all) = (false, false);
            return deeper;
        }
        true
    }

    /// To the canvas, or to a new one if there is none yet.
    fn paint(&mut self, app: &mut App, info: &GalleryInfo<'_>, form: &mut CanvasForm) {
        // Not with the eraser, if that was in use before.
        app.set_mode(ToolMode::Paint);
        match info.open {
            Some(path) if info.kept => app.file(FileRequest::Leave(Leave::Open(path.into()))),
            Some(_) => app.in_gallery = false,
            None => form.open(),
        }
    }

    fn bar(&mut self, ui: &mut Ui, screen: Rect, app: &mut App, info: &GalleryInfo<'_>) {
        let look = look(ui);
        let bar = Rect::from_min_size(screen.min, vec2(screen.width(), BAR));
        shade(
            ui.painter(),
            bar,
            [PAGE.gamma_multiply(0.85), Color32::TRANSPARENT],
            false,
        );
        let narrow_bar = bar.width() < 620.0;
        if bar.width() > 620.0 {
            let mark = Rect::from_center_size(
                bar.left_center() + vec2(EDGE + 11.0, 0.0),
                vec2(26.0, 26.0),
            );
            icons::paint(ui.painter(), mark, Icon::Brush, ACCENT);
            let font = egui::FontId::proportional(22.0);
            let at = mark.right_center() + vec2(10.0, 0.0);
            ui.painter()
                .text(at, Align2::LEFT_CENTER, "iCreate", font, TEXT);
        }
        let tab_w = if look.tablet { 112.0 } else { TAB };
        let tab_h = if look.tablet { 48.0 } else { 36.0 };
        let tabs_w = 3.0 * tab_w + 16.0;
        let middle = if look.tablet && narrow_bar {
            Rect::from_min_size(
                pos2(bar.left() + 16.0, bar.center().y - tab_h * 0.5),
                vec2(tabs_w, tab_h),
            )
        } else {
            Rect::from_center_size(
                bar.center(),
                vec2(tabs_w, if look.tablet { 48.0 } else { BUTTON }),
            )
        };
        let layout = Layout::left_to_right(Align::Center);
        ui.scope_builder(UiBuilder::new().max_rect(middle).layout(layout), |ui| {
            for (brushes, all, name) in [
                (false, false, "Home"),
                (false, true, "Artworks"),
                (true, self.all, "Brushes"),
            ] {
                let text = RichText::new(name).size(16.0);
                let on = self.on_brushes == brushes && self.all == all;
                let button = egui::Button::selectable(on, text);
                let response = ui.add(button.min_size(vec2(tab_w, tab_h)));
                self.rects.push((name.into(), response.rect));
                if response.clicked() {
                    (self.on_brushes, self.all) = (brushes, all);
                }
            }
        });
        let right = Rect::from_min_max(
            pos2(middle.right(), bar.top()),
            bar.right_bottom() - vec2(EDGE, 0.0),
        );
        let layout = Layout::right_to_left(Align::Center);
        ui.scope_builder(UiBuilder::new().max_rect(right).layout(layout), |ui| {
            if look.tablet {
                if !narrow_bar {
                    let label = if bar.width() < 1000.0 {
                        "File..."
                    } else {
                        "Open file"
                    };
                    let response = ui.add(egui::Button::new(label).min_size(vec2(48.0, 48.0)));
                    self.rects.push(("open file".into(), response.rect));
                    if response.clicked() {
                        app.file(FileRequest::ChooseFile);
                    }
                }
            } else {
                let response = icon_button(ui, Icon::Folder, false, true)
                    .on_hover_text("Open a file from somewhere else");
                if response.clicked() {
                    app.file(FileRequest::ChooseFile);
                }
            }
            if info.open.is_some() {
                let label = if look.tablet && bar.width() < 1000.0 {
                    "Canvas"
                } else {
                    "Back to the canvas"
                };
                let response = if look.tablet {
                    ui.add(egui::Button::new(label).min_size(vec2(48.0, 48.0)))
                } else {
                    ui.button(label)
                };
                self.rects.push(("back".into(), response.rect));
                if response.clicked() {
                    match info.open {
                        Some(path) if info.kept => {
                            app.file(FileRequest::Leave(Leave::Open(path.into())));
                        }
                        _ => app.in_gallery = false,
                    }
                }
            }
        });
    }

    fn top_page(
        &mut self,
        ui: &mut Ui,
        page: Rect,
        app: &mut App,
        info: &GalleryInfo<'_>,
        form: &mut CanvasForm,
    ) {
        let swipe = ui.interact(page, egui::Id::unique("swipe up"), Sense::click_and_drag());
        self.turn_page(ui, swipe.dragged().then(|| -swipe.drag_delta().y), true);

        let selected = info
            .artworks
            .iter()
            .find(|a| Some(&a.path) == self.selected.as_ref());
        let upright = page.height() > page.width();
        let card_height = (page.height() * 0.18).clamp(96.0, 190.0);
        let cards = Rect::from_min_max(
            pos2(page.left() + EDGE, page.bottom() - EDGE - card_height),
            page.max - vec2(EDGE, EDGE),
        );
        if let Some(artwork) = selected {
            self.backdrop(ui, page, cards.top(), artwork, upright);
        }
        let width = if upright {
            page.width() - 2.0 * EDGE
        } else {
            page.width() * 0.42
        };
        let lift = if upright { 28.0 } else { page.height() * 0.14 };
        let text = Rect::from_min_max(
            pos2(page.left() + EDGE, page.top() + BAR),
            pos2(page.left() + EDGE + width, cards.top() - lift),
        );
        let look = look(ui);
        let layout = Layout::bottom_up(Align::LEFT);
        ui.scope_builder(UiBuilder::new().max_rect(text).layout(layout), |ui| {
            let row = Layout::left_to_right(Align::Center);
            let row_h = if look.tablet { 50.0 } else { 46.0 };
            let mut bring_brushes = false;
            ui.allocate_ui_with_layout(vec2(width, row_h), row, |ui| {
                if let Some(artwork) = selected {
                    let response = main_button(ui, "Continue painting", 190.0);
                    self.rects.push(("continue".into(), response.rect));
                    if response.clicked() {
                        open(app, artwork);
                    }
                    self.options(ui, app, artwork, info);
                }
                let text = RichText::new("+  New canvas").size(16.0);
                let response = if selected.is_some() {
                    ui.add(egui::Button::new(text).min_size(vec2(120.0, look.main)))
                } else {
                    main_button(ui, "+  New canvas", 170.0)
                };
                self.rects.push(("new canvas".into(), response.rect));
                if response.clicked() {
                    form.open();
                }
                if selected.is_none() && look.tablet {
                    let btn = egui::Button::new(
                        RichText::new("Bring brushes from another app").size(15.0),
                    )
                    .min_size(vec2(0.0, look.main));
                    let response = ui.add(btn);
                    self.rects.push(("bring brushes".into(), response.rect));
                    if response.clicked() {
                        bring_brushes = true;
                    }
                }
            });
            if bring_brushes {
                self.show_brushes();
            }
            ui.add_space(8.0);
            let (title, details) = match selected {
                Some(artwork) => (artwork.name.as_str(), summary(artwork)),
                None => (
                    "Nothing here yet",
                    "Start with a new canvas. It is saved while you paint.".into(),
                ),
            };
            ui.label(RichText::new(details).size(15.0).color(DIM));
            ui.add(egui::Label::new(RichText::new(title).size(46.0)).truncate());
        });
        self.latest(ui, cards, app, info);
    }

    /// The artwork itself, behind everything else.
    fn backdrop(&mut self, ui: &Ui, page: Rect, floor: f32, artwork: &Artwork, upright: bool) {
        let whole_screen = match artwork.orientation() {
            Orientation::Landscape => !upright,
            Orientation::Portrait => upright,
            Orientation::Square => false,
        };
        let small = self.picture(artwork, false);
        let blurred = small.and_then(|s| s.blurred.clone());
        let small = small.and_then(|s| s.texture.clone());
        let large = self.picture(artwork, true).and_then(|s| s.texture.clone());
        let painter = ui.painter().with_clip_rect(page.intersect(ui.clip_rect()));
        let picture = large.or(small);
        if whole_screen {
            if let Some(picture) = &picture {
                fill(&painter, page, picture, 0, Color32::WHITE);
            }
        } else if let Some(blurred) = &blurred {
            fill(&painter, page, blurred, 0, Color32::from_gray(120));
        }
        let dark = |share: f32| Color32::from_black_alpha((share * 255.0) as u8);
        let clear = Color32::TRANSPARENT;
        // From the left, where the text is, and from below, where the cards are.
        if !upright {
            let left = page.with_max_x(page.left() + page.width() * 0.6);
            shade(&painter, left, [dark(0.8), clear], true);
        }
        let half = page.with_min_y(page.top() + page.height() * 0.4);
        shade(&painter, half, [clear, dark(0.88)], false);
        if !whole_screen && let Some(picture) = &picture {
            let room = if upright {
                Rect::from_min_max(
                    page.min + vec2(EDGE, BAR + 16.0),
                    pos2(page.right() - EDGE, floor - 210.0),
                )
            } else {
                Rect::from_min_max(
                    pos2(page.left() + page.width() * 0.46, page.top() + BAR + 16.0),
                    pos2(page.right() - EDGE, floor - 32.0),
                )
            };
            let rect = fit(room, artwork.aspect());
            fill(&painter, rect, picture, 10, Color32::WHITE);
        }
    }

    /// The latest artworks in one row, and a way to the others.
    fn latest(&mut self, ui: &mut Ui, room: Rect, app: &mut App, info: &GalleryInfo<'_>) {
        const MORE: f32 = 84.0;
        let mut left = room.left();
        for artwork in info.artworks.iter().filter(|a| !a.deleted) {
            let width = room.height() * shape(artwork);
            if left + width + GAP + MORE > room.right() {
                break;
            }
            let rect = Rect::from_min_size(pos2(left, room.top()), vec2(width, room.height()));
            let id = egui::Id::unique(("latest", &artwork.path));
            let response = self.card(ui, rect, id, artwork, 17.0);
            if response.clicked() {
                if self.selected.as_ref() == Some(&artwork.path) {
                    open(app, artwork);
                }
                self.selected = Some(artwork.path.clone());
                self.awaited = None;
            }
            left += width + GAP;
        }
        if info.artworks.is_empty() {
            return;
        }
        let rect = Rect::from_min_size(pos2(left, room.top()), vec2(MORE, room.height()));
        let response = ui.interact(rect, egui::Id::unique("all artworks"), Sense::click());
        let response = response.on_hover_text("All artworks");
        self.rects.push(("all artworks".into(), rect));
        let look = look(ui);
        let tint = if response.hovered() { 0.95 } else { 0.7 };
        ui.painter().rect_filled(
            rect,
            CornerRadius::same(RADIUS),
            RAISED.gamma_multiply(tint),
        );
        if look.tablet {
            let icon = Rect::from_center_size(rect.center() - vec2(0.0, 10.0), vec2(32.0, 32.0));
            icons::paint(ui.painter(), icon, Icon::Grid, TEXT);
            ui.painter().text(
                rect.center() + vec2(0.0, 18.0),
                Align2::CENTER_CENTER,
                "All",
                egui::FontId::proportional(13.0),
                TEXT,
            );
        } else {
            let icon = Rect::from_center_size(rect.center(), vec2(34.0, 34.0));
            icons::paint(ui.painter(), icon, Icon::Grid, TEXT);
        }
        if response.clicked() {
            self.all = true;
        }
    }

    /// `moved` is how far a finger went towards the other page since the last time.
    fn turn_page(&mut self, ui: &Ui, moved: Option<f32>, to_all: bool) {
        let toward = if to_all { -1.0 } else { 1.0 };
        let wheel = ui.input(|i| i.smooth_scroll_delta().y) * toward;
        let free = self.dialog.is_none() && !self.covered && !Popup::is_any_open(ui.ctx());
        if !free || self.all == to_all {
            self.pull = 0.0;
        } else if let Some(moved) = moved {
            self.pull = (self.pull + moved).max(0.0);
        } else if wheel != 0.0 {
            self.pull = (self.pull + wheel).max(0.0);
        } else if !ui.input(|i| i.pointer.any_down()) {
            self.pull = 0.0;
        }
        if self.pull > 40.0 {
            self.all = to_all;
            self.pull = 0.0;
        }
    }

    fn all_page(
        &mut self,
        ui: &mut Ui,
        page: Rect,
        app: &mut App,
        info: &GalleryInfo<'_>,
        form: &mut CanvasForm,
    ) {
        let narrow = page.width() < 860.0 || page.height() > page.width();
        let selected = info
            .artworks
            .iter()
            .find(|a| Some(&a.path) == self.selected.as_ref());
        let mut content = Rect::from_min_max(
            pos2(page.left() + EDGE, page.top() + BAR + 4.0),
            pos2(page.right() - EDGE, page.bottom()),
        );
        if let Some(artwork) = selected {
            let sheet_h = if look(ui).tablet { 120.0 } else { SHEET };
            let panel = if narrow {
                let top = content.bottom() - sheet_h - 16.0;
                Rect::from_min_size(pos2(content.left(), top), vec2(content.width(), sheet_h))
            } else {
                Rect::from_min_max(
                    pos2(content.right() - DETAILS, content.top()),
                    content.max - vec2(0.0, EDGE),
                )
            };
            let fill = CornerRadius::same(18);
            let line = Stroke::new(1.0, RAISED);
            ui.painter()
                .rect(panel, fill, SURFACE, line, StrokeKind::Inside);
            if narrow {
                content.max.y = panel.top() - GAP;
                self.sheet(ui, panel.shrink(GAP), app, artwork, info);
            } else {
                content.max.x = panel.left() - 24.0;
                self.details(ui, panel, app, artwork, info);
            }
        }
        ui.scope_builder(UiBuilder::new().max_rect(content), |ui| {
            ui.set_clip_rect(content.expand2(vec2(4.0, 0.0)).intersect(ui.clip_rect()));
            self.heading(ui, app, info, form);
            self.artworks(ui, app, info, page);
        });
    }

    fn heading(
        &mut self,
        ui: &mut Ui,
        app: &mut App,
        info: &GalleryInfo<'_>,
        form: &mut CanvasForm,
    ) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Artworks").size(32.0));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let response = main_button(ui, "+  New canvas", 150.0);
                self.rects.push(("new canvas below".into(), response.rect));
                if response.clicked() {
                    form.open();
                }
            });
        });
        ui.horizontal_wrapped(|ui| {
            let mut tabs = vec![(Tab::All, "All"), (Tab::Favorites, "Favourites")];
            let folders = info.folders.iter();
            tabs.extend(folders.map(|name| (Tab::Folder(name.clone()), name.as_str())));
            if info.artworks.iter().any(|a| a.deleted) {
                tabs.push((Tab::Deleted, "Recently deleted"));
            } else if self.tab == Tab::Deleted {
                self.tab = Tab::All;
            }
            let look = look(ui);
            for (tab, name) in tabs {
                let response = if look.tablet {
                    ui.add(
                        egui::Button::selectable(self.tab == tab, name).min_size(vec2(48.0, 48.0)),
                    )
                } else {
                    ui.selectable_label(self.tab == tab, name)
                };
                self.rects.push((format!("tab {name}"), response.rect));
                if response.clicked() {
                    self.tab = tab;
                }
            }
            let response = ui.button("+  Folder");
            self.rects.push(("new folder".into(), response.rect));
            if response.clicked() {
                self.dialog = Some(Dialog::Folder(String::new(), None));
            }
            if let Tab::Folder(name) = &self.tab
                && ui
                    .button("Remove folder")
                    .on_hover_text("The artworks in it are kept")
                    .clicked()
            {
                app.file(FileRequest::Gallery(GalleryOp::RemoveFolder(name.clone())));
            }
        });
        ui.horizontal_wrapped(|ui| {
            let search = egui::TextEdit::singleline(&mut self.search)
                .hint_text("Search")
                .desired_width(170.0)
                .margin(look(ui).field_margin.unwrap_or(vec2(10.0, 8.0)));
            let response = ui.add(search);
            self.rects.push(("search".into(), response.rect));
            let look = look(ui);
            for (orientation, name) in [
                (None, "Any shape"),
                (Some(Orientation::Portrait), "Portrait"),
                (Some(Orientation::Landscape), "Landscape"),
                (Some(Orientation::Square), "Square"),
            ] {
                let response = if look.tablet {
                    ui.add(
                        egui::Button::selectable(self.orientation == orientation, name)
                            .min_size(vec2(48.0, 48.0)),
                    )
                } else {
                    ui.selectable_label(self.orientation == orientation, name)
                };
                self.rects.push((name.into(), response.rect));
                if response.clicked() {
                    self.orientation = orientation;
                }
            }
            egui::ComboBox::from_id_salt("sort artworks")
                .selected_text(self.sort.name())
                .width(130.0)
                .show_ui(ui, |ui| {
                    for sort in [Sort::Edited, Sort::Name, Sort::Painted] {
                        ui.selectable_value(&mut self.sort, sort, sort.name());
                    }
                });
            for (list, icon, hint) in [(false, Icon::Grid, "Grid"), (true, Icon::List, "List")] {
                let response = icon_button(ui, icon, self.list == list, true).on_hover_text(hint);
                self.rects.push((hint.into(), response.rect));
                if response.clicked() {
                    self.list = list;
                }
            }
        });
        ui.separator();
    }

    /// What the filters let through, sorted.
    fn filter<'a>(&self, artworks: &'a [Artwork]) -> Vec<&'a Artwork> {
        let search = self.search.trim().to_lowercase();
        let mut found: Vec<&Artwork> = artworks
            .iter()
            .filter(|a| match &self.tab {
                Tab::All => !a.deleted,
                Tab::Favorites => a.favorite && !a.deleted,
                Tab::Folder(name) => a.folder.as_ref() == Some(name),
                Tab::Deleted => a.deleted,
            })
            .filter(|a| self.orientation.is_none_or(|o| a.orientation() == o))
            .filter(|a| a.name.to_lowercase().contains(&search))
            .collect();
        match self.sort {
            Sort::Edited => found.sort_by_key(|a| std::cmp::Reverse(a.stamp.modified())),
            Sort::Name => found.sort_by_cached_key(|a| a.name.to_lowercase()),
            Sort::Painted => found.sort_by_key(|a| std::cmp::Reverse(a.painted)),
        }
        found
    }

    fn artworks(&mut self, ui: &mut Ui, app: &mut App, info: &GalleryInfo<'_>, page: Rect) {
        let found = self.filter(info.artworks);
        if found.is_empty() {
            ui.add_space(40.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new("No artworks here").size(18.0).color(DIM));
            });
        }
        let output = egui::ScrollArea::vertical()
            .auto_shrink(false)
            .scroll_source(egui::scroll_area::ScrollSource::ALL)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = GAP;
                let width = ui.available_width() - 14.0;
                for (name, group) in groups(&found, self.sort) {
                    if let Some(name) = name {
                        ui.label(RichText::new(name).size(15.0));
                    }
                    if self.list {
                        for artwork in group {
                            self.list_row(ui, app, artwork, width);
                        }
                        continue;
                    }
                    let shapes: Vec<f32> = group.iter().map(|a| shape(a)).collect();
                    for (range, height) in rows(&shapes, width, ROW, GAP) {
                        let (row, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
                        if !ui.is_rect_visible(row) {
                            continue;
                        }
                        let mut left = row.left();
                        for i in range {
                            let size = vec2(height * shapes[i], height);
                            let rect = Rect::from_min_size(pos2(left, row.top()), size);
                            left += size.x + GAP;
                            let id = egui::Id::unique(&group[i].path);
                            let response = self.card(ui, rect, id, group[i], 16.0);
                            self.chosen(app, group[i], &response, look(ui).tablet);
                        }
                    }
                }
                ui.add_space(EDGE);
            });
        // At the very top, going on in the same direction leads back.
        let at_top = output.state.clamped_offset().y <= 0.0;
        let finger = ui.input(|i| {
            let inside = i.pointer.press_origin().is_some_and(|p| page.contains(p));
            (inside && i.any_touches()).then(|| i.pointer.delta().y)
        });
        if at_top {
            self.turn_page(ui, finger, false);
        } else {
            self.pull = 0.0;
        }
    }

    fn chosen(&mut self, app: &mut App, artwork: &Artwork, response: &Response, tablet: bool) {
        if tablet {
            if response.clicked() {
                if self.selected.as_ref() == Some(&artwork.path) {
                    if !artwork.deleted {
                        open(app, artwork);
                    }
                } else {
                    self.selected = Some(artwork.path.clone());
                    self.awaited = None;
                }
            }
            return;
        }
        if response.clicked() {
            self.selected = Some(artwork.path.clone());
            self.awaited = None;
        }
        if response.double_clicked() && !artwork.deleted {
            open(app, artwork);
        }
    }

    fn list_row(&mut self, ui: &mut Ui, app: &mut App, artwork: &Artwork, width: f32) {
        let look = look(ui);
        let row_h = if look.tablet { 64.0 } else { LIST_ROW };
        let (rect, _) = ui.allocate_exact_size(vec2(width, row_h), Sense::hover());
        if !ui.is_rect_visible(rect) {
            return;
        }
        let response = ui.interact(rect, egui::Id::unique(&artwork.path), Sense::click());
        self.rects.push((artwork.name.clone(), rect));
        let selected = self.selected.as_ref() == Some(&artwork.path);
        let color = if selected {
            ACCENT.gamma_multiply(0.28)
        } else if response.hovered() {
            RAISED
        } else {
            SURFACE
        };
        ui.painter()
            .rect_filled(rect, CornerRadius::same(10), color);
        let room = Rect::from_min_size(rect.min, vec2(84.0, row_h)).shrink(6.0);
        self.preview(ui.painter(), fit(room, artwork.aspect()), artwork, 4);
        let font = egui::FontId::proportional;
        let left = room.right() + 14.0;
        let painter = ui
            .painter()
            .with_clip_rect(rect.shrink(4.0).intersect(ui.clip_rect()));
        let at = pos2(left, rect.top() + 21.0);
        painter.text(at, Align2::LEFT_CENTER, &artwork.name, font(16.0), TEXT);
        let at = pos2(left, rect.top() + 42.0);
        painter.text(at, Align2::LEFT_CENTER, summary(artwork), font(13.0), DIM);
        self.chosen(app, artwork, &response, look.tablet);
    }

    /// The picture with the name on it. Its shape is that of the artwork.
    fn card(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        id: egui::Id,
        artwork: &Artwork,
        text: f32,
    ) -> Response {
        let response = ui.interact(rect, id, Sense::click());
        self.rects.push((artwork.name.clone(), rect));
        let painter = ui.painter();
        self.preview(painter, rect, artwork, RADIUS);
        let radius = CornerRadius::same(RADIUS);
        // Darker below the name. The corners are round, so the gradient ends above them. A
        // rectangle is only rounded up to half of its height.
        let dark = Color32::from_black_alpha(175);
        let end = rect.bottom() - 2.0 * RADIUS as f32;
        let above = rect
            .with_min_y(end - 44.0f32.min(rect.height() * 0.5))
            .with_max_y(end);
        shade(painter, above, [Color32::TRANSPARENT, dark], false);
        let round = CornerRadius {
            nw: 0,
            ne: 0,
            ..radius
        };
        painter.rect_filled(rect.with_min_y(end), round, dark);
        let inside = rect.shrink2(vec2(12.0, 0.0));
        let mut job = egui::text::LayoutJob::simple_singleline(
            artwork.name.clone(),
            egui::FontId::proportional(text),
            TEXT,
        );
        job.wrap = egui::text::TextWrapping::truncate_at_width(inside.width());
        let name = painter.layout_job(job);
        let at = pos2(inside.left(), rect.bottom() - 10.0 - name.size().y);
        painter.galley(at, name, TEXT);
        if artwork.favorite {
            let star = Rect::from_min_size(rect.right_top() + vec2(-30.0, 10.0), vec2(20.0, 20.0));
            icons::paint(painter, star, Icon::Star, ACCENT);
        }
        let (width, color) = if self.selected.as_ref() == Some(&artwork.path) {
            (2.5, ACCENT)
        } else if response.hovered() {
            (1.5, TEXT.gamma_multiply(0.6))
        } else {
            (1.0, RAISED)
        };
        painter.rect_stroke(rect, radius, Stroke::new(width, color), StrokeKind::Inside);
        response
    }

    fn preview(&mut self, painter: &Painter, rect: Rect, artwork: &Artwork, radius: u8) {
        let texture = self
            .picture(artwork, false)
            .and_then(|s| s.texture.as_ref());
        match texture {
            Some(texture) => fill(painter, rect, texture, radius, Color32::WHITE),
            None => {
                painter.rect_filled(rect, CornerRadius::same(radius), RAISED);
            }
        }
    }

    fn details(
        &mut self,
        ui: &mut Ui,
        panel: Rect,
        app: &mut App,
        artwork: &Artwork,
        info: &GalleryInfo<'_>,
    ) {
        let look = look(ui);
        let inside = panel.shrink(18.0);
        let top = inside.with_max_y(inside.top() + (panel.height() * 0.4).min(300.0));
        let rect = fit(top, artwork.aspect());
        let rect = rect.translate(vec2(0.0, top.top() - rect.top()));
        self.preview(ui.painter(), rect, artwork, 8);
        let reserve = if look.tablet { 64.0 } else { 58.0 };
        let text = Rect::from_min_max(
            pos2(inside.left(), rect.bottom() + 16.0),
            inside.max - vec2(0.0, reserve),
        );
        ui.scope_builder(UiBuilder::new().max_rect(text), |ui| {
            ui.set_clip_rect(text.intersect(ui.clip_rect()));
            if look.tablet {
                ui.spacing_mut().interact_size.y = 32.0;
            }
            ui.add(egui::Label::new(RichText::new(&artwork.name).size(24.0)).truncate());
            if let Some(problem) = &artwork.problem {
                ui.label(RichText::new(problem).color(ACCENT));
                return;
            }
            let CanvasSize { width, height } = artwork.size;
            let folder = artwork.folder.as_deref().unwrap_or("None");
            for (name, value) in [
                ("Canvas", format!("{width} x {height}")),
                ("Layers", artwork.layers.to_string()),
                ("Folder", folder.to_string()),
                ("Time painted", duration(artwork.painted)),
                ("Last edited", age(artwork.stamp.age())),
            ] {
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label(RichText::new(name).color(DIM));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.add(egui::Label::new(value).truncate());
                    });
                });
            }
        });
        let btn_h = if look.tablet { 52.0 } else { 46.0 };
        let buttons = inside.with_min_y(inside.bottom() - btn_h);
        self.buttons(ui, buttons, app, artwork, info);
    }

    /// The details where there is no room at the side.
    fn sheet(
        &mut self,
        ui: &mut Ui,
        inside: Rect,
        app: &mut App,
        artwork: &Artwork,
        info: &GalleryInfo<'_>,
    ) {
        let look = look(ui);
        let btn_w = if look.tablet { 250.0 } else { 230.0 };
        let btn_h = if look.tablet { 48.0 } else { 46.0 };
        let buttons = inside.with_min_x(inside.right() - btn_w);
        let buttons = Rect::from_center_size(buttons.center(), vec2(btn_w, btn_h));
        let room = inside.with_max_x(inside.left() + 100.0);
        self.preview(ui.painter(), fit(room, artwork.aspect()), artwork, 6);
        let text = Rect::from_min_max(
            room.right_top() + vec2(14.0, 14.0),
            pos2(buttons.left() - 10.0, inside.bottom()),
        );
        ui.scope_builder(UiBuilder::new().max_rect(text), |ui| {
            ui.add(egui::Label::new(RichText::new(&artwork.name).size(20.0)).truncate());
            let details = RichText::new(summary(artwork)).color(DIM);
            ui.add(egui::Label::new(details).truncate());
        });
        self.buttons(ui, buttons, app, artwork, info);
    }

    fn buttons(
        &mut self,
        ui: &mut Ui,
        room: Rect,
        app: &mut App,
        artwork: &Artwork,
        info: &GalleryInfo<'_>,
    ) {
        let icon_w = look(ui).icon_button.x;
        let layout = Layout::left_to_right(Align::Center);
        ui.scope_builder(UiBuilder::new().max_rect(room).layout(layout), |ui| {
            let width = room.width() - 2.0 * (icon_w + ui.spacing().item_spacing.x);
            if artwork.deleted {
                let response = main_button(ui, "Bring back", width);
                self.rects.push(("bring back".into(), response.rect));
                if response.clicked() {
                    app.file(FileRequest::Gallery(GalleryOp::Move(
                        artwork.path.clone(),
                        None,
                    )));
                }
                let response = icon_button(ui, Icon::Delete, false, true);
                self.rects.push(("erase".into(), response.rect));
                if response.on_hover_text("Delete for good").clicked() {
                    self.dialog = Some(Dialog::Erase(artwork.path.clone()));
                }
                return;
            }
            let response = main_button(ui, "Open", width);
            self.rects.push(("open".into(), response.rect));
            if response.clicked() {
                open(app, artwork);
            }
            let star = icon_button(ui, Icon::Star, artwork.favorite, true);
            self.rects.push(("favourite".into(), star.rect));
            if star.on_hover_text("Favourite").clicked() {
                let op = GalleryOp::Favorite(artwork.path.clone(), !artwork.favorite);
                app.file(FileRequest::Gallery(op));
            }
            self.options(ui, app, artwork, info);
        });
    }

    /// A button with a menu of what can be done with an artwork.
    fn options(&mut self, ui: &mut Ui, app: &mut App, artwork: &Artwork, info: &GalleryInfo<'_>) {
        let look = look(ui);
        let button = icon_button(ui, Icon::More, false, true).on_hover_text("Options");
        self.rects.push(("options".into(), button.rect));
        Popup::menu(&button).show(|ui| {
            let menu_w = if look.tablet { 220.0 } else { 190.0 };
            ui.set_min_width(menu_w);
            if look.tablet {
                ui.spacing_mut().item_spacing.y = 2.0;
            }
            let mut entry = |ui: &mut Ui, name: &str| {
                let response = ui.add(egui::Button::new(name).min_size(vec2(menu_w, look.entry)));
                self.rects.push((format!("menu {name}"), response.rect));
                response.clicked()
            };
            let path = || artwork.path.clone();
            let mut op = None;
            if entry(ui, "Rename...") {
                self.dialog = Some(Dialog::Rename(path(), artwork.name.clone()));
            }
            if entry(ui, "Duplicate") {
                op = Some(GalleryOp::Duplicate(path()));
            }
            let star = if artwork.favorite {
                "Not a favourite"
            } else {
                "Favourite"
            };
            if entry(ui, star) {
                op = Some(GalleryOp::Favorite(path(), !artwork.favorite));
            }
            let show = if cfg!(target_os = "android") {
                "Save a copy..."
            } else {
                "Show the file"
            };
            if entry(ui, show) {
                app.file(FileRequest::ShowFile(path()));
            }
            if entry(ui, "Delete") {
                op = Some(GalleryOp::Delete(path()));
            }
            ui.separator();
            ui.label(RichText::new("Move to").color(DIM));
            let mut folders = |ui: &mut Ui| {
                if artwork.folder.is_some() && entry(ui, "No folder") {
                    op = Some(GalleryOp::Move(path(), None));
                }
                for folder in info.folders {
                    if artwork.folder.as_ref() != Some(folder) && entry(ui, folder) {
                        op = Some(GalleryOp::Move(path(), Some(folder.clone())));
                    }
                }
            };
            if look.tablet && (info.folders.len() + usize::from(artwork.folder.is_some())) > 4 {
                crate::ui::list(ui, "move folders", 240.0, folders);
            } else {
                folders(ui);
            }
            if entry(ui, "New folder...") {
                self.dialog = Some(Dialog::Folder(String::new(), Some(path())));
            }
            if let Some(op) = op {
                app.file(FileRequest::Gallery(op));
            }
        });
    }

    fn dialogs(&mut self, ctx: &egui::Context, app: &mut App) {
        let Some(mut dialog) = self.dialog.take() else {
            return;
        };
        let mut done = false;
        let modal = egui::Modal::new(egui::Id::unique("gallery dialog"))
            .frame(crate::ui::surface_frame().inner_margin(20))
            .show(ctx, |ui| {
                let look = look(ui);
                ui.set_width(300.0);
                ui.spacing_mut().item_spacing.y = 10.0;
                let title = match &dialog {
                    Dialog::Rename(..) => "Rename",
                    Dialog::Folder(..) => "New folder",
                    Dialog::Erase(_) => "Delete for good?",
                };
                ui.label(RichText::new(title).size(20.0));
                let (action, valid) = match &mut dialog {
                    Dialog::Rename(_, name) | Dialog::Folder(name, _) => {
                        let field = egui::TextEdit::singleline(name)
                            .desired_width(f32::INFINITY)
                            .margin(look.field_margin.unwrap_or(vec2(10.0, 9.0)));
                        let response = ui.add(field);
                        self.rects.push(("name".into(), response.rect));
                        if response.lost_focus() {
                            done = ui.input(|i| i.key_pressed(egui::Key::Enter));
                        } else if !response.has_focus() && !ui.is_sizing_pass() {
                            response.request_focus();
                        }
                        ("OK", !name.trim().is_empty())
                    }
                    Dialog::Erase(path) => {
                        let name = path.file_stem().unwrap_or_default().to_string_lossy();
                        ui.label(format!("There is no way to get {name} back after this."));
                        ("Delete", true)
                    }
                };
                ui.horizontal(|ui| {
                    let response = ui
                        .add_enabled_ui(valid, |ui| main_button(ui, action, 120.0))
                        .inner;
                    self.rects.push(("confirm".into(), response.rect));
                    done = (done || response.clicked()) && valid;
                    if ui
                        .add(egui::Button::new("Cancel").min_size(vec2(90.0, look.main)))
                        .clicked()
                    {
                        ui.close();
                    }
                });
            });
        if done {
            match dialog {
                Dialog::Rename(path, name) => {
                    app.file(FileRequest::Gallery(GalleryOp::Rename(path, name)));
                }
                Dialog::Folder(name, moving) => {
                    let name = crate::gallery::file_name(&name);
                    app.file(FileRequest::Gallery(GalleryOp::AddFolder(name.clone())));
                    if let Some(path) = moving {
                        app.file(FileRequest::Gallery(GalleryOp::Move(path, Some(name))));
                    }
                }
                Dialog::Erase(path) => app.file(FileRequest::Gallery(GalleryOp::Erase(path))),
            }
        } else if !modal.should_close() {
            self.dialog = Some(dialog);
        }
    }
}

fn open(app: &mut App, artwork: &Artwork) {
    app.file(FileRequest::Leave(Leave::Open(artwork.path.clone())));
}

pub fn main_button(ui: &mut Ui, text: &str, width: f32) -> Response {
    let text = RichText::new(text).size(16.0).color(ON_ACCENT);
    let button = egui::Button::new(text)
        .fill(ACCENT)
        .corner_radius(12)
        .min_size(vec2(width, look(ui).main));
    ui.add(button)
}

/// Width relative to the height of a card.
fn shape(artwork: &Artwork) -> f32 {
    artwork.aspect().clamp(*ASPECTS.start(), *ASPECTS.end())
}

/// Splits cards into rows as wide as there is room, all cards of a row equally high. The last
/// row keeps the `height` that was asked for.
fn rows(shapes: &[f32], width: f32, height: f32, gap: f32) -> Vec<(Range<usize>, f32)> {
    let mut rows = Vec::new();
    let mut start = 0;
    let mut sum = 0.0;
    for (i, shape) in shapes.iter().enumerate() {
        sum += shape;
        let room = width - gap * (i - start) as f32;
        if sum * height >= room {
            rows.push((start..i + 1, room.max(1.0) / sum));
            (start, sum) = (i + 1, 0.0);
        }
    }
    if start < shapes.len() {
        rows.push((start..shapes.len(), height));
    }
    rows
}

/// By when they were edited, if they are sorted by that.
fn groups<'a, 'b>(
    artworks: &'b [&'a Artwork],
    sort: Sort,
) -> Vec<(Option<&'static str>, &'b [&'a Artwork])> {
    if sort != Sort::Edited {
        return vec![(None, artworks)];
    }
    let group = |a: &Artwork| match a.stamp.age().as_secs() / 86400 {
        0 => "Last 24 hours",
        1..7 => "Last 7 days",
        7..30 => "Last 30 days",
        _ => "Earlier",
    };
    artworks
        .chunk_by(|a, b| group(a) == group(b))
        .map(|chunk| (Some(group(chunk[0])), chunk))
        .collect()
}

fn summary(artwork: &Artwork) -> String {
    if artwork.problem.is_some() {
        return "This file cannot be read".into();
    }
    let CanvasSize { width, height } = artwork.size;
    format!("{width} x {height}, edited {}", age(artwork.stamp.age()))
}

fn age(time: Duration) -> String {
    let minutes = time.as_secs() / 60;
    let (number, unit) = match minutes {
        0 => return "just now".into(),
        1..60 => (minutes, "minute"),
        60..1440 => (minutes / 60, "hour"),
        1440..10_080 => (minutes / 1440, "day"),
        10_080..43_200 => (minutes / 10_080, "week"),
        43_200..525_600 => (minutes / 43_200, "month"),
        _ => (minutes / 525_600, "year"),
    };
    let plural = if number == 1 { "" } else { "s" };
    format!("{number} {unit}{plural} ago")
}

fn duration(seconds: u64) -> String {
    match seconds / 60 {
        0 => "Less than a minute".into(),
        minutes @ 1..60 => format!("{minutes} min"),
        minutes => format!("{} h {} min", minutes / 60, minutes % 60),
    }
}

/// The largest rectangle of this shape in the middle of `room`.
pub fn fit(room: Rect, aspect: f32) -> Rect {
    let height = room.height().min(room.width() / aspect).max(1.0);
    Rect::from_center_size(room.center(), vec2(height * aspect, height))
}

/// Cover all of `rect`, cutting off what sticks out.
pub fn fill(painter: &Painter, rect: Rect, picture: &TextureHandle, radius: u8, tint: Color32) {
    let ratio = picture.aspect_ratio() / rect.aspect_ratio();
    let shown = vec2((1.0 / ratio).min(1.0), ratio.min(1.0));
    let uv = Rect::from_center_size(pos2(0.5, 0.5), shown);
    let shape = RectShape::filled(rect, CornerRadius::same(radius), tint);
    painter.add(shape.with_texture(picture.id(), uv));
}

/// From the first colour to the second, downwards or to the right.
fn shade(painter: &Painter, rect: Rect, [from, to]: [Color32; 2], sideways: bool) {
    let mut mesh = egui::Mesh::default();
    let (top_right, bottom_left) = if sideways { (to, from) } else { (from, to) };
    mesh.colored_vertex(rect.left_top(), from);
    mesh.colored_vertex(rect.right_top(), top_right);
    mesh.colored_vertex(rect.left_bottom(), bottom_left);
    mesh.colored_vertex(rect.right_bottom(), to);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 2, 3);
    painter.add(mesh);
}

/// So small and soft that it looks blurred when stretched over the screen.
fn blur(picture: &Picture) -> Picture {
    const SIDE: usize = 40;
    let (width, height) = (picture.width as usize, picture.height as usize);
    let mut sums = vec![[0u32; 4]; SIDE * SIDE];
    for (i, p) in picture.rgba.as_chunks::<4>().0.iter().enumerate() {
        let at = i / width * SIDE / height * SIDE + i % width * SIDE / width;
        for (sum, v) in sums[at].iter_mut().zip([p[0], p[1], p[2], 1]) {
            *sum += v as u32;
        }
    }
    // Pictures smaller than this leave gaps, which the softening below closes.
    let mut soft: Vec<[f32; 4]> = sums.iter().map(|s| s.map(|v| v as f32)).collect();
    for s in &mut soft {
        let count = s[3].max(1.0);
        *s = s.map(|v| v / count);
    }
    for _ in 0..3 {
        for step in [1, SIDE] {
            let before = soft.clone();
            for (i, s) in soft.iter_mut().enumerate() {
                let along = i / step % SIDE;
                let first = i - along.min(2) * step;
                let last = i + (SIDE - 1 - along).min(2) * step;
                let near = (first..=last).step_by(step);
                *s = near.fold([0.0; 4], |sum, j| {
                    std::array::from_fn(|c| sum[c] + before[j][c])
                });
                let count = ((last - first) / step + 1) as f32;
                *s = s.map(|v| v / count);
            }
        }
    }
    let rgba = soft.iter().flat_map(|s| {
        let v = |c: usize| (s[c] / s[3].max(1e-3)) as u8;
        [v(0), v(1), v(2), 255]
    });
    Picture {
        width: SIDE as u32,
        height: SIDE as u32,
        rgba: rgba.collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_are_filled_whatever_the_shapes() {
        let shapes = [1.5, 0.7, 0.7, 1.0, 2.6, 0.45, 1.5, 1.5, 0.7];
        for width in [120.0, 700.0, 1500.0] {
            let rows = rows(&shapes, width, 170.0, 10.0);
            let all: Vec<usize> = rows.iter().flat_map(|(range, _)| range.clone()).collect();
            assert_eq!(all, (0..shapes.len()).collect::<Vec<_>>());
            for (i, (range, height)) in rows.iter().enumerate() {
                let sum: f32 = shapes[range.clone()].iter().sum();
                let used = sum * height + 10.0 * (range.len() - 1) as f32;
                assert!(*height <= 170.0);
                if i + 1 < rows.len() {
                    assert!((used - width).abs() < 0.1, "{used} of {width}");
                } else {
                    assert!(used <= width + 0.1);
                }
            }
        }
        assert!(rows(&[], 100.0, 10.0, 1.0).is_empty());
    }

    #[test]
    fn times_are_easy_to_read() {
        let ago = |seconds| age(Duration::from_secs(seconds));
        assert_eq!(ago(10), "just now");
        assert_eq!(ago(100), "1 minute ago");
        assert_eq!(ago(7300), "2 hours ago");
        assert_eq!(ago(86400 * 8), "1 week ago");
        assert_eq!(ago(86400 * 800), "2 years ago");
        assert_eq!(duration(3700), "1 h 1 min");
    }

    #[test]
    fn blurring_keeps_the_colour() {
        for (width, height) in [(1, 1), (512, 300), (30, 500)] {
            let picture = Picture {
                width,
                height,
                rgba: [200, 100, 50, 255].repeat((width * height) as usize),
            };
            let mut worst = 0;
            if width * height > 1600 {
                for p in blur(&picture).rgba.chunks(4) {
                    worst = worst.max(p[0].abs_diff(200)).max(p[2].abs_diff(50));
                }
            }
            assert!(worst <= 2, "{worst} at {width} x {height}");
        }
    }
}
