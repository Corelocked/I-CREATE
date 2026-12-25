//! The tablet interface: a tag in the corner, a thumb strip, and one panel at a time, all on
//! the free hand's side.

use crate::brush_list::{choose_brush, folder_choice, search};
use crate::gradient_view::gradient_panel;
use crate::icons::{self, Icon};
use crate::layer_view::layer_list;
use crate::tool_view::{tool_bar, tools, tools_face};
use crate::ui::{
    ACCENT, AppUi, Panel, RAISED, SURFACE, TEXT, brush_settings, color32, colors, files,
    icon_button, labelled_icon, layer_actions, layer_settings, list, look, maker_buttons, percent,
    surface, surface_frame, tip_settings, toggle_button,
};
use crate::{Action, App, FileRequest, FingerPaint, LayerOp, OwnBrush, ToolMode, UiInfo};
use brush_engine::Brush;
use egui::{
    Align, Align2, Color32, CornerRadius, Layout, Pos2, Rect, RichText, Sense, Stroke, StrokeKind,
    Ui, pos2, vec2,
};
use serde::{Deserialize, Serialize};
use std::time::Duration;

const EDGE: f32 = 16.0;
const PAD: f32 = 8.0;
/// Six cells, less if there is no room for them.
const TAG_WIDTH: f32 = 372.0;
const TAG_HEIGHT: f32 = 72.0;
const STRIP_WIDTH: f32 = 72.0;
const STRIP_HEIGHT: f32 = 416.0;
const COMPACT_STRIP_WIDTH: f32 = 64.0;
const COMPACT_STRIP_HEIGHT: f32 = 324.0;
const TINY_STRIP_HEIGHT: f32 = 168.0;
const PANEL_OUTER: f32 = 368.0;
const PANEL_TOP: f32 = 100.0;
const PANEL_MAX_HEIGHT: f32 = 720.0;
const LAYERS_MAX_HEIGHT: f32 = 960.0;
const NARROW_WIDTH: f32 = 488.0;
/// Beside the editor for texts, for the text to be seen.
const LEAST_TEXT_ROOM: f32 = 200.0;
/// Room for any tool bar, with some air.
const HIGHEST_BAR: f32 = 300.0;
/// Seven cells side by side, large enough for fingers.
const LEAST_BAR: f32 = 404.0;
/// For two rows of tabs, three of buttons and some brushes.
const LEAST_BRUSHES: f32 = 330.0;
/// All of the sliders for strokes, together with the room above them.
const LEAST_STROKE: f32 = 320.0;
/// The one for colours can be folded.
const LEAST_ADJUST_BAR: f32 = 168.0;
/// Below these there is no room for the whole strip under the tag.
const COMPACT_HEIGHT: f32 = PANEL_TOP + STRIP_HEIGHT + EDGE;
const TINY_HEIGHT: f32 = PANEL_TOP + COMPACT_STRIP_HEIGHT + EDGE;

/// Clear margin on the free side when fitting the canvas, in points (16 + 72).
const FIT_MARGIN: f32 = EDGE + STRIP_WIDTH;

/// Sliding parameters on the Size and Opacity tiles.
const SCRUB_DEAD_ZONE: f32 = 8.0;
const SIZE_POINTS_PER_DOUBLE: f32 = 56.0;
const OPACITY_POINTS_PER_PERCENT: f32 = 2.0;
/// Finer steps make no difference anyone could feel.
const STABILIZER_STEP: f32 = 0.05;
const STABILIZER_POINTS_PER_STEP: f32 = 10.0;
/// A non-mouse press held longer than this without moving clicks nothing.
pub(crate) const LONG_PRESS: Duration = Duration::from_secs(1);
/// A resting palm beside or below the nib on the tag or strip is rejected.
const PALM_ABOVE_TOLERANCE: f32 = 40.0;

const ON_ACCENT: Color32 = Color32::from_rgb(40, 24, 14);
const DIM: Color32 = Color32::from_rgb(158, 156, 152);
const SIZE_PRESETS: [f32; 6] = [2.0, 6.0, 12.0, 24.0, 60.0, 200.0];

/// Which hand holds the pen. Controls sit on the opposite ("free") side.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Hand {
    #[default]
    Right,
    Left,
}

/// Where the side strip sits along the free edge.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum StripHeight {
    High,
    #[default]
    Middle,
    Low,
}

impl StripHeight {
    fn share(self) -> f32 {
        match self {
            Self::High => 0.40,
            Self::Middle => 0.58,
            Self::Low => 0.72,
        }
    }
}

/// What the tablet interface remembers between runs.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TabletSettings {
    pub hand: Option<Hand>,
    pub strip: StripHeight,
    pub finger_paint: FingerPaint,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Dial {
    Size,
    Opacity,
    Stabilizer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum End {
    Up(Duration),
    Cancel,
}

pub(crate) struct Scrub {
    pub dial: Dial,
    pub origin: Pos2,
    pub pos: Pos2,
    pub since: Duration,
    pub from: Option<f32>,
    pub moved: bool,
    pub end: Option<End>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StripMode {
    Full,
    Compact,
    Tiny,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Places {
    tag: Rect,
    strip: Option<(Rect, StripMode)>,
    panel: Rect,
    /// Horizontal range left clear by an open panel (or the whole screen if none).
    free_x: egui::Rangef,
}

pub(crate) struct Tablet {
    pub settings: TabletSettings,
    pub changed: bool,
    pub pinned: bool,
    /// In Brushes panel: false = Choose, true = Adjust.
    pub adjust: bool,
    pub scrub: Option<Scrub>,
    pub on_canvas: bool,
    pub tag: Rect,
    pub strip: Rect,
    pub last_pen: Option<(Duration, Pos2)>,
    pub ignored: Vec<u64>,
}

impl Default for Tablet {
    fn default() -> Self {
        Self {
            settings: TabletSettings::default(),
            changed: false,
            pinned: false,
            adjust: false,
            scrub: None,
            on_canvas: false,
            tag: Rect::NOTHING,
            strip: Rect::NOTHING,
            last_pen: None,
            ignored: Vec::new(),
        }
    }
}

impl Tablet {
    pub fn hand(&self) -> Hand {
        self.settings.hand.unwrap_or(Hand::Right)
    }

    pub fn leave_canvas(&mut self) {
        self.on_canvas = false;
        self.tag = Rect::NOTHING;
        self.strip = Rect::NOTHING;
        self.scrub = None;
        self.pinned = false;
    }

    pub fn set_hand(&mut self, hand: Hand) {
        if self.settings.hand != Some(hand) {
            self.settings.hand = Some(hand);
            self.changed = true;
        }
    }
}

/// Whether a finger near the pen on the tag or strip is likely the drawing hand's palm.
pub(crate) fn is_palm(finger: Pos2, pen: Pos2, hand: Hand) -> bool {
    let beyond = match hand {
        Hand::Right => finger.x >= pen.x,
        Hand::Left => finger.x <= pen.x,
    };
    beyond && finger.y >= pen.y - PALM_ABOVE_TOLERANCE
}

fn place_from_free(screen: Rect, hand: Hand, from_edge: f32, width: f32) -> f32 {
    match hand {
        Hand::Right => screen.left() + from_edge,
        Hand::Left => screen.right() - from_edge - width,
    }
}

fn layout(screen: Rect, hand: Hand, height: StripHeight, panel_open: bool) -> Places {
    let tag_width = TAG_WIDTH.min((screen.width() - 2.0 * EDGE).max(1.0));
    let tag_x = place_from_free(screen, hand, EDGE, tag_width);
    let tag = Rect::from_min_size(
        pos2(tag_x, screen.top() + EDGE),
        vec2(tag_width, TAG_HEIGHT),
    );

    let narrow = screen.width() < NARROW_WIDTH;
    let strip = if narrow && panel_open {
        None
    } else {
        let (mode, w, h) = if screen.height() < TINY_HEIGHT {
            (StripMode::Tiny, COMPACT_STRIP_WIDTH, TINY_STRIP_HEIGHT)
        } else if screen.height() < COMPACT_HEIGHT {
            (
                StripMode::Compact,
                COMPACT_STRIP_WIDTH,
                COMPACT_STRIP_HEIGHT,
            )
        } else {
            (StripMode::Full, STRIP_WIDTH, STRIP_HEIGHT)
        };
        let min_top = screen.top() + PANEL_TOP;
        let max_top = (screen.bottom() - EDGE - h).max(min_top);
        let center_y = screen.top() + screen.height() * height.share();
        let top = (center_y - h * 0.5).clamp(min_top, max_top);
        let x = place_from_free(screen, hand, EDGE, w);
        Some((Rect::from_min_size(pos2(x, top), vec2(w, h)), mode))
    };

    let (panel_from_edge, panel_w) = if narrow {
        (EDGE, (screen.width() - 2.0 * EDGE).clamp(1.0, PANEL_OUTER))
    } else {
        (EDGE + STRIP_WIDTH + EDGE, PANEL_OUTER)
    };
    let panel_x = place_from_free(screen, hand, panel_from_edge, panel_w);
    let panel_h = (screen.height() - PANEL_TOP - EDGE).clamp(1.0, PANEL_MAX_HEIGHT);
    let panel = Rect::from_min_size(
        pos2(panel_x, screen.top() + PANEL_TOP),
        vec2(panel_w, panel_h),
    );

    let free_x = if panel_open && !narrow {
        match hand {
            Hand::Right => egui::Rangef::new(panel.right(), screen.right()),
            Hand::Left => egui::Rangef::new(screen.left(), panel.left()),
        }
    } else {
        screen.x_range()
    };

    Places {
        tag,
        strip,
        panel,
        free_x,
    }
}

fn format_size(size: f32) -> String {
    if size < 10.0 {
        format!("{size:.1} px")
    } else {
        format!("{size:.0} px")
    }
}

fn round_size(size: f32) -> f32 {
    let clamped = size.clamp(Brush::MIN_SIZE, Brush::MAX_SIZE);
    if clamped >= 10.0 {
        clamped.round()
    } else {
        (clamped * 10.0).round() / 10.0
    }
}

fn stabilizer_step(from: f32, steps: f32) -> f32 {
    let now = (from / STABILIZER_STEP).round() + steps;
    (now * STABILIZER_STEP).clamp(0.0, 1.0)
}

fn format_stabilizer(share: f32) -> String {
    if share < 0.005 {
        "Off".into()
    } else {
        percent(share)
    }
}

impl AppUi {
    pub fn set_tablet_settings(&mut self, settings: TabletSettings) {
        self.tablet.settings = settings;
        self.tablet.changed = false;
        self.invalidate();
    }

    pub fn take_tablet_changes(&mut self) -> Option<TabletSettings> {
        std::mem::take(&mut self.tablet.changed).then(|| self.tablet.settings.clone())
    }

    pub(crate) fn tablet_dial_at(&self, pos: Pos2) -> Option<Dial> {
        if !self.tablet.on_canvas {
            return None;
        }
        if self.rects.get("size").is_some_and(|r| r.contains(pos)) {
            Some(Dial::Size)
        } else if self.rects.get("opacity").is_some_and(|r| r.contains(pos)) {
            Some(Dial::Opacity)
        } else if self
            .rects
            .get("stabilizer")
            .is_some_and(|r| r.contains(pos))
        {
            Some(Dial::Stabilizer)
        } else {
            None
        }
    }

    pub(crate) fn show_tablet(&mut self, ctx: &egui::Context, app: &mut App, info: &UiInfo<'_>) {
        // Always consume painted so strokes while in the gallery or before opening panels don't linger.
        let painted = app.take_painted();

        if self.tablet.settings.finger_paint == FingerPaint::UntilPen && app.pen.last_seen.is_some()
        {
            self.tablet.settings.finger_paint = FingerPaint::Never;
            self.tablet.changed = true;
            self.notify("Pen found. Fingers now only move the canvas.");
        }
        app.finger_paint = self.tablet.settings.finger_paint;

        let on_canvas = info.gallery.is_none() || !app.in_gallery;
        self.tablet.on_canvas = on_canvas;

        if !on_canvas {
            self.tablet.leave_canvas();
            app.set_fit_inset([0.0; 4]);
            return;
        }

        if painted {
            if self.tablet.settings.hand.is_none() {
                self.tablet.set_hand(Hand::Right);
            }
            if !self.tablet.pinned {
                self.open = None;
            }
        }

        self.apply_scrub(app);

        let screen = ctx.content_rect();
        let hand = self.tablet.hand();
        let inset_px = if screen.width() >= NARROW_WIDTH {
            FIT_MARGIN * ctx.pixels_per_point()
        } else {
            0.0
        };
        app.set_fit_inset(match hand {
            Hand::Right => [inset_px, 0.0, 0.0, 0.0],
            Hand::Left => [0.0, 0.0, inset_px, 0.0],
        });

        let writes = app.texting().is_some() && self.open.is_none();
        let mut places = layout(
            screen,
            hand,
            self.tablet.settings.strip,
            self.open.is_some() || writes,
        );
        if self.open == Some(Panel::Layers) {
            // More layers on upright screens, but not at the cost of the bar below.
            let room = screen.height() - PANEL_TOP - HIGHEST_BAR;
            let height = room.clamp(
                places.panel.height(),
                LAYERS_MAX_HEIGHT.max(places.panel.height()),
            );
            places.panel.set_height(height);
        }
        self.tablet.tag = places.tag;
        self.tablet.strip = places.strip.map_or(Rect::NOTHING, |(r, _)| r);

        self.tablet_tag(ctx, app, places.tag, hand);
        if let Some((strip_rect, mode)) = places.strip {
            self.tablet_strip(ctx, app, info, strip_rect, mode);
            self.tablet_bubble(ctx, app, strip_rect, screen, hand);
        }
        self.tablet_panel(ctx, app, info, places.panel);
        if writes {
            self.tablet_text(ctx, app, places);
        }
        // Beside an open panel, or below it. If there is no room, it waits for the panel to close.
        let below = screen.bottom() - places.panel.bottom() >= HIGHEST_BAR;
        let bar_x = if below {
            screen.x_range()
        } else {
            places.free_x
        };
        let least = if app.mode() == ToolMode::Adjust {
            LEAST_ADJUST_BAR
        } else {
            LEAST_BAR
        };
        let beside = screen.width() >= NARROW_WIDTH && bar_x.span() >= least;
        let center = bar_x.center() - screen.center().x;
        if ((self.open.is_none() && !writes) || below || beside)
            && tool_bar(ctx, app, center, bar_x.span(), &mut self.rects)
        {
            self.open = Some(Panel::Brushes);
            self.tablet.adjust = false;
        }

        if self.tablet.settings.hand.is_none() {
            self.hand_card(ctx, screen);
        }

        if let Some(stats) = &info.stats {
            let (align, offset) = match hand {
                Hand::Right => (Align2::RIGHT_BOTTOM, vec2(-EDGE, -EDGE)),
                Hand::Left => (Align2::LEFT_BOTTOM, vec2(EDGE, -EDGE)),
            };
            egui::Area::new(egui::Id::unique("tablet stats"))
                .anchor(align, offset)
                .order(egui::Order::Foreground)
                .fade_in(false)
                .show(ctx, |ui| {
                    surface(ui).show(ui, |ui| crate::ui::show_stats(ui, app, info, stats));
                });
        }

        if let Some(text) = self.notice_text() {
            let max_w = (places.free_x.span() - 32.0).max(160.0);
            let offset_x = places.free_x.center() - screen.center().x;
            egui::Area::new(egui::Id::unique("tablet notice"))
                .anchor(Align2::CENTER_TOP, vec2(offset_x, PANEL_TOP))
                .order(egui::Order::Tooltip)
                .interactable(false)
                .fade_in(false)
                .show(ctx, |ui| {
                    surface(ui).show(ui, |ui| {
                        ui.set_max_width((max_w - 16.0).max(120.0));
                        ui.label(text);
                    });
                });
        }
    }

    fn apply_scrub(&mut self, app: &mut App) {
        let Some(scrub) = &mut self.tablet.scrub else {
            return;
        };
        let from = *scrub.from.get_or_insert(match scrub.dial {
            Dial::Size => app.active_brush().size,
            Dial::Opacity => app.active_brush().opacity,
            Dial::Stabilizer => app.stabilizer,
        });
        let dy = scrub.origin.y - scrub.pos.y;
        if dy.abs() >= SCRUB_DEAD_ZONE {
            scrub.moved = true;
        }
        if scrub.moved {
            let eff = dy.signum() * (dy.abs() - SCRUB_DEAD_ZONE).max(0.0);
            match scrub.dial {
                Dial::Size => {
                    app.active_brush_mut().size =
                        round_size(from * 2.0f32.powf(eff / SIZE_POINTS_PER_DOUBLE));
                }
                Dial::Opacity => {
                    let pct = ((from * 100.0).round() + (eff / OPACITY_POINTS_PER_PERCENT).round())
                        .clamp(1.0, 100.0);
                    app.active_brush_mut().opacity = pct / 100.0;
                }
                Dial::Stabilizer => {
                    let steps = (eff / STABILIZER_POINTS_PER_STEP).round();
                    app.stabilizer = stabilizer_step(from, steps);
                }
            }
        }
        match scrub.end {
            Some(End::Cancel) => {
                match scrub.dial {
                    Dial::Size => app.active_brush_mut().size = from,
                    Dial::Opacity => app.active_brush_mut().opacity = from,
                    Dial::Stabilizer => app.stabilizer = from,
                }
                self.tablet.scrub = None;
            }
            Some(End::Up(up_time)) => {
                let is_tap = !scrub.moved && up_time.saturating_sub(scrub.since) <= LONG_PRESS;
                self.tablet.scrub = None;
                if is_tap {
                    self.toggle_panel(Panel::Stroke);
                }
            }
            None => {}
        }
    }

    fn toggle_panel(&mut self, panel: Panel) {
        if self.open == Some(panel) {
            self.open = None;
            self.tablet.pinned = false;
        } else {
            self.open = Some(panel);
            self.tablet.pinned = false;
        }
    }

    fn tablet_tag(&mut self, ctx: &egui::Context, app: &mut App, rect: Rect, hand: Hand) {
        #[derive(Clone, Copy)]
        enum Cell {
            Menu,
            Brush,
            Tools,
            Color,
            Layers,
            Pick,
        }
        let mut cells = [
            Cell::Menu,
            Cell::Brush,
            Cell::Tools,
            Cell::Color,
            Cell::Layers,
            Cell::Pick,
        ];
        if hand == Hand::Left {
            cells.reverse();
        }
        let mut toggled = None;
        egui::Area::new(egui::Id::unique("tablet tag"))
            .fixed_pos(rect.min)
            .movable(false)
            .fade_in(false)
            .order(egui::Order::Middle)
            .show(ctx, |ui| {
                surface_frame().show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let width = (rect.width() - 2.0 * PAD - 5.0 * 4.0) / 6.0;
                        let cell_size = vec2(width, 56.0);
                        for cell in cells {
                            match cell {
                                Cell::Menu => {
                                    let on = self.open == Some(Panel::File);
                                    let r =
                                        labelled_icon(ui, Icon::Menu, "Menu", cell_size, on, true);
                                    self.rects.insert("menu", r.rect);
                                    if r.clicked() {
                                        toggled = Some(Panel::File);
                                    }
                                }
                                Cell::Brush => {
                                    let painting = app.mode() == ToolMode::Paint;
                                    let r = labelled_icon(
                                        ui,
                                        Icon::Brush,
                                        "Brush",
                                        cell_size,
                                        painting,
                                        true,
                                    );
                                    self.rects.insert("brush", r.rect);
                                    if r.clicked() {
                                        if painting {
                                            toggled = Some(Panel::Brushes);
                                        } else {
                                            app.set_mode(ToolMode::Paint);
                                        }
                                    }
                                }
                                Cell::Tools => {
                                    let (icon, word, on) = tools_face(app);
                                    let r = labelled_icon(ui, icon, word, cell_size, on, true);
                                    self.rects.insert("tools", r.rect);
                                    if r.clicked() {
                                        toggled = Some(Panel::Tools);
                                    }
                                }
                                Cell::Color => {
                                    let on = self.open == Some(Panel::Color);
                                    let r = tablet_color_cell(ui, app.color(), cell_size, on);
                                    self.rects.insert("color", r.rect);
                                    if r.clicked() {
                                        toggled = Some(Panel::Color);
                                    }
                                }
                                Cell::Layers => {
                                    let on = self.open == Some(Panel::Layers);
                                    let icon = if app.layer_visible {
                                        Icon::Layers
                                    } else {
                                        Icon::Hidden
                                    };
                                    let r = labelled_icon(ui, icon, "Layers", cell_size, on, true);
                                    self.rects.insert("layers", r.rect);
                                    if r.clicked() {
                                        toggled = Some(Panel::Layers);
                                    }
                                }
                                Cell::Pick => {
                                    let picking = app.mode() == ToolMode::Pick;
                                    let r = labelled_icon(
                                        ui,
                                        Icon::Picker,
                                        "Pick",
                                        cell_size,
                                        picking,
                                        true,
                                    );
                                    self.rects.insert("picker", r.rect);
                                    if r.clicked() {
                                        let next = if picking {
                                            ToolMode::Paint
                                        } else {
                                            ToolMode::Pick
                                        };
                                        app.set_mode(next);
                                    }
                                }
                            }
                        }
                    });
                });
            });
        if let Some(panel) = toggled {
            self.toggle_panel(panel);
        }
    }

    fn tablet_strip(
        &mut self,
        ctx: &egui::Context,
        app: &mut App,
        info: &UiInfo<'_>,
        rect: Rect,
        mode: StripMode,
    ) {
        let compact = mode != StripMode::Full;
        let cell_w = if compact { 48.0 } else { 56.0 };
        let btn_h = if compact { 48.0 } else { 56.0 };
        let tile_h = if compact { 48.0 } else { 64.0 };
        let gap = if compact { 4.0 } else { 8.0 };

        egui::Area::new(egui::Id::unique("tablet strip"))
            .fixed_pos(rect.min)
            .movable(false)
            .fade_in(false)
            .order(egui::Order::Middle)
            .show(ctx, |ui| {
                surface_frame().show(ui, |ui| {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = gap;
                        let erasing = app.mode() == ToolMode::Erase;
                        let word = if compact { "" } else { "Eraser" };
                        let r = labelled_icon(
                            ui,
                            Icon::Eraser,
                            word,
                            vec2(cell_w, btn_h),
                            erasing,
                            true,
                        );
                        self.rects.insert("eraser", r.rect);
                        if r.clicked() {
                            app.set_mode(if erasing {
                                ToolMode::Paint
                            } else {
                                ToolMode::Erase
                            });
                        }

                        let brush = app.active_brush();
                        let size_r = size_tile(
                            ui,
                            brush.size,
                            erasing,
                            vec2(cell_w, tile_h),
                            !compact,
                            self.open == Some(Panel::Stroke),
                        );
                        self.rects.insert("size", size_r.rect);

                        if mode != StripMode::Tiny {
                            let op_r = opacity_tile(
                                ui,
                                brush.opacity,
                                vec2(cell_w, tile_h),
                                !compact,
                                self.open == Some(Panel::Stroke),
                            );
                            self.rects.insert("opacity", op_r.rect);

                            let r = stabilizer_tile(
                                ui,
                                app.stabilizer,
                                vec2(cell_w, tile_h),
                                !compact,
                                self.open == Some(Panel::Stroke),
                            );
                            self.rects.insert("stabilizer", r.rect);
                        }

                        let word = if compact { "" } else { "Undo" };
                        let r = labelled_icon(
                            ui,
                            Icon::Undo,
                            word,
                            vec2(cell_w, btn_h),
                            false,
                            info.undo_steps > 0 || app.can_abandon(),
                        );
                        self.rects.insert("undo", r.rect);
                        if r.clicked() {
                            app.act(Action::Undo);
                        }

                        if mode != StripMode::Tiny {
                            let word = if compact { "" } else { "Redo" };
                            let r = labelled_icon(
                                ui,
                                Icon::Redo,
                                word,
                                vec2(cell_w, btn_h),
                                false,
                                info.redo_steps > 0,
                            );
                            self.rects.insert("redo", r.rect);
                            if r.clicked() {
                                app.act(Action::Redo);
                            }
                        }
                    });
                });
            });
    }

    fn tablet_bubble(&self, ctx: &egui::Context, app: &App, strip: Rect, screen: Rect, hand: Hand) {
        let Some(scrub) = &self.tablet.scrub else {
            return;
        };
        if !scrub.moved || scrub.end.is_some() {
            return;
        }
        let tile = match scrub.dial {
            Dial::Size => self.rects.get("size"),
            Dial::Opacity => self.rects.get("opacity"),
            Dial::Stabilizer => self.rects.get("stabilizer"),
        };
        let center_y = tile.map_or(strip.center().y, |r| r.center().y);
        let size = vec2(132.0, 160.0);
        let x = match hand {
            Hand::Right => strip.right() + 12.0,
            Hand::Left => strip.left() - 12.0 - size.x,
        };
        let y =
            (center_y - size.y * 0.5).clamp(screen.top() + EDGE, screen.bottom() - EDGE - size.y);
        let brush = app.active_brush();
        let ppp = ctx.pixels_per_point();
        egui::Area::new(egui::Id::unique("tablet bubble"))
            .fixed_pos(pos2(x, y))
            .movable(false)
            .fade_in(false)
            .interactable(false)
            .order(egui::Order::Tooltip)
            .show(ctx, |ui| {
                surface(ui).inner_margin(0).show(ui, |ui| {
                    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                    let painter = ui.painter();
                    let visual_center = pos2(rect.center().x, rect.top() + 64.0);
                    match scrub.dial {
                        Dial::Size => {
                            let screen_d = brush.size * app.view.zoom / ppp;
                            let clipped = screen_d > 112.0;
                            let d = screen_d.clamp(2.0, 112.0);
                            if app.mode() == ToolMode::Erase {
                                painter.circle_stroke(
                                    visual_center,
                                    d * 0.5,
                                    Stroke::new(2.0, TEXT),
                                );
                            } else {
                                painter.circle_filled(visual_center, d * 0.5, TEXT);
                            }
                            if clipped {
                                painter.text(
                                    pos2(rect.center().x, rect.bottom() - 40.0),
                                    Align2::CENTER_CENTER,
                                    "larger than shown",
                                    egui::FontId::proportional(11.0),
                                    DIM,
                                );
                            }
                            painter.text(
                                pos2(rect.center().x, rect.bottom() - 20.0),
                                Align2::CENTER_CENTER,
                                format_size(brush.size),
                                egui::FontId::proportional(20.0),
                                TEXT,
                            );
                        }
                        Dial::Opacity => {
                            let r = 48.0;
                            let disc_rect = Rect::from_center_size(visual_center, vec2(96.0, 96.0));
                            paint_checker_disc(painter, disc_rect, r);
                            let [cr, cg, cb] = app.color().map(|v| (v * 255.0).round() as u8);
                            let alpha = (brush.opacity * 255.0).round() as u8;
                            painter.circle_filled(
                                visual_center,
                                r,
                                Color32::from_rgba_unmultiplied(cr, cg, cb, alpha),
                            );
                            painter.circle_stroke(visual_center, r, Stroke::new(1.0, RAISED));
                            painter.text(
                                pos2(rect.center().x, rect.bottom() - 20.0),
                                Align2::CENTER_CENTER,
                                percent(brush.opacity),
                                egui::FontId::proportional(20.0),
                                TEXT,
                            );
                        }
                        Dial::Stabilizer => {
                            painter.text(
                                pos2(rect.center().x, rect.top() + 22.0),
                                Align2::CENTER_CENTER,
                                "Stabilizer",
                                egui::FontId::proportional(14.0),
                                DIM,
                            );
                            let room = Rect::from_center_size(rect.center(), vec2(100.0, 40.0));
                            paint_steadied_line(painter, room, app.stabilizer, 3.0);
                            painter.text(
                                pos2(rect.center().x, rect.bottom() - 20.0),
                                Align2::CENTER_CENTER,
                                format_stabilizer(app.stabilizer),
                                egui::FontId::proportional(20.0),
                                TEXT,
                            );
                        }
                    }
                });
            });
    }

    /// Where a text is typed, at the place of the panels.
    fn tablet_text(&mut self, ctx: &egui::Context, app: &mut App, places: Places) {
        let screen = ctx.content_rect();
        let (rect, room) = (places.panel, places.free_x);
        if room.span() >= LEAST_TEXT_ROOM && screen.width() >= NARROW_WIDTH {
            // Above where the keyboard may be.
            let bottom = screen.top() + (screen.height() * 0.45).max(PANEL_TOP + 80.0);
            let scale = ctx.pixels_per_point();
            app.show_text(
                glam::vec2(room.min + 40.0, screen.top() + PANEL_TOP + 40.0) * scale,
                glam::vec2(room.max - 40.0, bottom) * scale,
            );
        }
        let inside = rect.size() - vec2(2.0 * PAD, 2.0 * PAD);
        let mut color = false;
        egui::Area::new(egui::Id::unique("tablet text"))
            .fixed_pos(rect.min)
            .constrain(false)
            .movable(false)
            .fade_in(false)
            .order(egui::Order::Middle)
            .show(ctx, |ui| {
                surface(ui).show(ui, |ui| {
                    ui.set_width(inside.x);
                    color = self.text_editor(ui, app, inside.x, inside.y);
                });
            });
        if color {
            self.open = Some(Panel::Color);
        }
    }

    fn tablet_panel(&mut self, ctx: &egui::Context, app: &mut App, info: &UiInfo<'_>, rect: Rect) {
        let Some(panel) = self.open else {
            return;
        };
        let (area_name, title, pinnable, fixed_height) = match panel {
            Panel::File => ("tablet menu", "Menu", false, true),
            Panel::Brushes => ("tablet brushes", "Brushes", true, true),
            Panel::Color => ("tablet colors", "Colour", true, true),
            Panel::Layers => ("tablet layers", "Layers", true, true),
            Panel::Stroke => ("tablet stroke", "Stroke", false, false),
            Panel::Tools => ("tablet tools", "Tools", false, false),
            Panel::Gradient => ("tablet gradient", "Gradient colours", true, true),
        };
        let inside_w = (rect.width() - 2.0 * PAD).max(1.0);
        let inside_h = (rect.height() - 2.0 * PAD).max(1.0);
        // The sliders for strokes rather cover the tag, unless not even that is enough.
        let scrolls = panel != Panel::Stroke || inside_h < LEAST_STROKE;
        let mut close = false;
        let mut toggle_pin = false;
        let mut menu_done = false;
        let mut pinned_now = self.tablet.pinned;

        egui::Area::new(egui::Id::unique(area_name))
            .fixed_pos(rect.min)
            // Lists would be moved up while they are measured, and only slowly come down again.
            .constrain(!scrolls)
            .movable(false)
            .fade_in(false)
            .order(egui::Order::Middle)
            .show(ctx, |ui| {
                surface(ui).show(ui, |ui| {
                    ui.set_width(inside_w);
                    if fixed_height {
                        ui.set_min_height(inside_h);
                        ui.set_max_height(inside_h);
                    }
                    // Header: 48 high, title 18 left, Pin + Close 48x48 right.
                    ui.allocate_ui_with_layout(
                        vec2(inside_w, 48.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.label(RichText::new(title).size(18.0).strong());
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let r = icon_button(ui, Icon::Close, false, true);
                                self.rects.insert("close panel", r.rect);
                                if r.clicked() {
                                    close = true;
                                }
                                if pinnable {
                                    let r = icon_button(ui, Icon::Pin, pinned_now, true);
                                    self.rects.insert("pin", r.rect);
                                    if r.clicked() {
                                        toggle_pin = true;
                                    }
                                }
                            });
                        },
                    );
                    ui.separator();

                    let content_top = ui.cursor().top();
                    let panel_bottom = rect.top() + PAD + inside_h;
                    let room = (panel_bottom - content_top).max(64.0);

                    match panel {
                        Panel::Tools => {
                            list(ui, "tablet tools body", room, |ui| {
                                menu_done = tools(ui, app, inside_w, &mut self.rects);
                            });
                        }
                        Panel::Stroke if scrolls => {
                            list(ui, "tablet stroke body", room, |ui| {
                                self.stroke_panel(ui, app, inside_w);
                            });
                        }
                        Panel::Stroke => self.stroke_panel(ui, app, inside_w),
                        Panel::Brushes => {
                            self.tablet_brushes(ui, app, info, inside_w, room);
                        }
                        Panel::Gradient => {
                            list(ui, "tablet gradient body", room, |ui| {
                                gradient_panel(ui, app, &mut self.rects);
                            });
                        }
                        Panel::Color => {
                            list(ui, "tablet color body", room, |ui| {
                                colors(ui, app);
                            });
                        }
                        Panel::Layers => {
                            self.tablet_layers(ui, app, info, room);
                        }
                        Panel::File => {
                            list(ui, "tablet menu body", room, |ui| {
                                menu_done = self.tablet_menu(ui, app, info, inside_w);
                            });
                        }
                    }
                });
            });

        if toggle_pin {
            pinned_now = !pinned_now;
            self.tablet.pinned = pinned_now;
            if pinned_now {
                self.notify("Stays open while you paint");
            }
        }
        if close || menu_done {
            self.open = None;
            self.tablet.pinned = false;
        }
    }

    fn stroke_panel(&mut self, ui: &mut Ui, app: &mut App, width: f32) {
        let slider_w = (width - 2.0 * 48.0 - 16.0).max(80.0);

        if let Some(tool) = app.mode().chosen_brush() {
            let does = match tool {
                OwnBrush::Eraser => "Erases",
                OwnBrush::Smudge => "Smudges",
                OwnBrush::Blur => "Blurs",
                OwnBrush::Liquify => "Moves",
            };
            let text = format!("{does} like: {}", app.active_brush().name);
            let r = ui.add(egui::Button::new(text).min_size(vec2(width, 48.0)));
            self.rects.insert("eraser brush", r.rect);
            if r.clicked() {
                self.open = Some(Panel::Brushes);
                self.tablet.adjust = false;
            }
        }
        // Size block
        let size = app.active_brush().size;
        stroke_heading(ui, "Size", &format_size(size));
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let less = icon_button(ui, Icon::Minus, false, true);
            self.rects.insert("size less", less.rect);
            if less.clicked() {
                app.act(Action::SmallerBrush);
            }
            let mut log_size = app.active_brush().size.ln();
            let range = Brush::MIN_SIZE.ln()..=Brush::MAX_SIZE.ln();
            let slider = tablet_wide_slider(ui, "size slider", &mut log_size, range, slider_w);
            self.rects.insert("size slider", slider.rect);
            if slider.changed() {
                app.active_brush_mut().size = round_size(log_size.exp());
            }
            let more = icon_button(ui, Icon::Add, false, true);
            self.rects.insert("size more", more.rect);
            if more.clicked() {
                app.act(Action::BiggerBrush);
            }
        });
        // Six size presets: 2, 6, 12, 24, 60, 200
        ui.horizontal(|ui| {
            // "200" is a little wider.
            let gap = ((width - 6.0 * 48.0 - 8.0) / 5.0).max(4.0);
            ui.spacing_mut().item_spacing.x = gap;
            let current = app.active_brush().size;
            for preset in SIZE_PRESETS {
                let on = (current - preset).abs() < 0.05;
                let label = format!("{preset:.0}");
                let r = toggle_button(ui, on, label, vec2(48.0, 48.0));
                if r.clicked() {
                    app.active_brush_mut().size = preset;
                }
            }
        });

        ui.add_space(4.0);
        // Opacity block
        let opacity = app.active_brush().opacity;
        stroke_heading(ui, app.opacity_name(), &percent(opacity));
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let less = icon_button(ui, Icon::Minus, false, true);
            self.rects.insert("opacity less", less.rect);
            if less.clicked() {
                let b = app.active_brush_mut();
                b.opacity = (b.opacity - 0.05).clamp(0.01, 1.0);
            }
            let slider = tablet_wide_slider(
                ui,
                "opacity slider",
                &mut app.active_brush_mut().opacity,
                0.01..=1.0,
                slider_w,
            );
            self.rects.insert("opacity slider", slider.rect);
            let more = icon_button(ui, Icon::Add, false, true);
            self.rects.insert("opacity more", more.rect);
            if more.clicked() {
                let b = app.active_brush_mut();
                b.opacity = (b.opacity + 0.05).clamp(0.01, 1.0);
            }
        });

        ui.add_space(4.0);
        // Stabilizer block
        stroke_heading(ui, "Stabilizer", &format_stabilizer(app.stabilizer));
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let less = icon_button(ui, Icon::Minus, false, true);
            self.rects.insert("stabilizer less", less.rect);
            if less.clicked() {
                app.stabilizer = stabilizer_step(app.stabilizer, -1.0);
            }
            let slider = tablet_wide_slider(
                ui,
                "stabilizer slider",
                &mut app.stabilizer,
                0.0..=1.0,
                slider_w,
            );
            self.rects.insert("stabilizer slider", slider.rect);
            let more = icon_button(ui, Icon::Add, false, true);
            self.rects.insert("stabilizer more", more.rect);
            if more.clicked() {
                app.stabilizer = stabilizer_step(app.stabilizer, 1.0);
            }
        });
        let own = app.active_brush().stabilizer;
        let note = if own > app.stabilizer {
            format!("This brush always uses at least {}.", percent(own))
        } else {
            "Calms shaky lines, with every brush.".into()
        };
        ui.label(RichText::new(note).size(13.0).color(DIM));
    }

    fn tablet_brushes(
        &mut self,
        ui: &mut Ui,
        app: &mut App,
        info: &UiInfo<'_>,
        width: f32,
        room: f32,
    ) {
        if room >= LEAST_BRUSHES {
            self.brushes_body(ui, app, info, width, Some(room));
        } else {
            list(ui, "tablet brushes body", room, |ui| {
                self.brushes_body(ui, app, info, width, None);
            });
        }
    }

    /// Without any `room` of its own, all of it scrolls together.
    fn brushes_body(
        &mut self,
        ui: &mut Ui,
        app: &mut App,
        info: &UiInfo<'_>,
        width: f32,
        room: Option<f32>,
    ) {
        let tab_w = ((width - 8.0) * 0.5).max(48.0);
        let current = app.mode();
        let own = current.chosen_brush();
        let other = match own {
            Some(OwnBrush::Smudge) => (current, "smudge tab", "To smudge"),
            Some(OwnBrush::Blur) => (current, "blur tab", "To blur"),
            _ => (ToolMode::Erase, "erase tab", "To erase"),
        };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            for (mode, name, text) in [(ToolMode::Paint, "paint tab", "To paint"), other] {
                let on = own.is_some() == mode.chosen_brush().is_some();
                let r = toggle_button(ui, on, text, vec2(tab_w, 48.0));
                self.rects.insert(name, r.rect);
                if r.clicked() {
                    app.set_mode(mode);
                }
            }
        });
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let choose = toggle_button(ui, !self.tablet.adjust, "Choose", vec2(tab_w, 48.0));
            self.rects.insert("choose tab", choose.rect);
            if choose.clicked() {
                self.tablet.adjust = false;
            }
            let adjust = toggle_button(ui, self.tablet.adjust, "Adjust", vec2(tab_w, 48.0));
            self.rects.insert("adjust tab", adjust.rect);
            if adjust.clicked() {
                self.tablet.adjust = true;
            }
        });

        let low = room.is_none();
        let left_h = room.map_or(0.0, |room| room - 2.0 * 56.0).max(64.0);
        if !self.tablet.adjust {
            let mut left_h = left_h;
            if own.is_none() {
                maker_buttons(ui, app, width, 48.0, &mut self.rects);
                left_h -= 56.0;
            }
            let mut list_h = (left_h - 48.0 - 8.0).max(64.0);
            // It scrolls with the list where that is low.
            let stays = list_h > 250.0;
            if stays && search(ui, app, &mut self.rects) {
                list_h -= 56.0;
            }
            let mut strokes = std::mem::take(&mut self.gallery.brushes.strokes);
            let content = |ui: &mut Ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                if !stays {
                    search(ui, app, &mut self.rects);
                }
                choose_brush(ui, app, &mut strokes, &mut self.rects);
            };
            if low {
                ui.scope(content);
            } else {
                egui::ScrollArea::vertical()
                    .id_salt("tablet brush list")
                    .scroll_source(egui::scroll_area::ScrollSource::ALL)
                    .min_scrolled_height(list_h)
                    .max_height(list_h)
                    .auto_shrink(false)
                    .show(ui, content);
            }
            self.gallery.brushes.strokes = strokes;
            if info.gallery.is_some() {
                let r = ui.add(
                    egui::Button::new("All brushes and import...").min_size(vec2(width, 48.0)),
                );
                self.rects.insert("all brushes", r.rect);
                if r.clicked() {
                    app.file(FileRequest::ShowBrushes);
                }
            } else {
                let r = ui.add(egui::Button::new("Import...").min_size(vec2(width, 48.0)));
                self.rects.insert("import", r.rect);
                if r.clicked() {
                    app.file(FileRequest::Import);
                }
            }
        } else {
            let mut content = |ui: &mut Ui| {
                if own.is_none() {
                    folder_choice(ui, app, &mut self.rects);
                    tip_settings(ui, app, &mut self.rects);
                }
                brush_settings(ui, app.listed_brush_mut(), &mut self.rects);
                crate::maker::panel_settings(ui, app, &mut self.rects);
            };
            if low {
                content(ui);
            } else {
                list(ui, "tablet brush settings", left_h, content);
            }
        }
    }

    fn tablet_layers(&mut self, ui: &mut Ui, app: &mut App, info: &UiInfo<'_>, room: f32) {
        // Two rows of buttons and a separator above, 190 for the settings and one below.
        let above = 2.0 * 56.0 + 8.0 + 16.0;
        let list_h = room - above - 190.0 - 16.0;
        if list_h >= 120.0 {
            self.layers_and_settings(ui, app, info, list_h);
        } else {
            // On low screens the settings start at the bottom, and the rest can be scrolled to.
            let list_h = (room - above - 64.0).max(64.0);
            list(ui, "tablet layers body", room, |ui| {
                self.layers_and_settings(ui, app, info, list_h);
            });
        }
    }

    fn layers_and_settings(&mut self, ui: &mut Ui, app: &mut App, info: &UiInfo<'_>, list_h: f32) {
        layer_actions(ui, app, info.layers, &mut self.rects);
        ui.separator();
        let mut finished = layer_list(
            ui,
            app,
            info.layers,
            list_h,
            &mut self.layer_pictures,
            &mut self.rects,
        );
        ui.separator();
        finished |= layer_settings(ui, app, info.layers, &mut self.rects);
        if finished {
            app.layer(LayerOp::Commit);
        }
    }

    fn tablet_menu(&mut self, ui: &mut Ui, app: &mut App, info: &UiInfo<'_>, width: f32) -> bool {
        let mut done = false;
        let full = vec2(width, 48.0);
        if info.gallery.is_some() {
            let r = ui.add(egui::Button::new("Gallery").min_size(full));
            self.rects.insert("gallery", r.rect);
            if r.clicked() {
                app.file(FileRequest::ShowGallery);
                done = true;
            }
        }
        let third_w = ((width - 16.0) / 3.0).floor().max(48.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            for (name, text, action) in [
                ("fit view", "Show all", Action::FitView),
                ("actual size", "100 %", Action::ActualSize),
                ("straighten", "Straighten", Action::ResetRotation),
            ] {
                let r = ui.add(egui::Button::new(text).min_size(vec2(third_w, 48.0)));
                self.rects.insert(name, r.rect);
                if r.clicked() {
                    app.act(action);
                }
            }
        });
        ui.separator();
        let mut form = std::mem::take(&mut self.new_canvas);
        done |= files(ui, app, info, &mut form, &mut self.rects);
        self.new_canvas = form;

        ui.separator();
        ui.label("I draw with my");
        let half_w = ((width - 8.0) * 0.5).floor().max(48.0);
        let hand = self.tablet.hand();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            for (h, name, text) in [
                (Hand::Left, "left hand", "Left hand"),
                (Hand::Right, "right hand", "Right hand"),
            ] {
                let r = toggle_button(ui, hand == h, text, vec2(half_w, 48.0));
                self.rects.insert(name, r.rect);
                if r.clicked() {
                    self.tablet.set_hand(h);
                }
            }
        });

        ui.label("Side buttons");
        let strip = self.tablet.settings.strip;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            for (s, name, text) in [
                (StripHeight::High, "strip high", "High"),
                (StripHeight::Middle, "strip middle", "Middle"),
                (StripHeight::Low, "strip low", "Low"),
            ] {
                let r = toggle_button(ui, strip == s, text, vec2(third_w, 48.0));
                self.rects.insert(name, r.rect);
                if r.clicked() && self.tablet.settings.strip != s {
                    self.tablet.settings.strip = s;
                    self.tablet.changed = true;
                }
            }
        });

        let finger_on = self.tablet.settings.finger_paint == FingerPaint::Always;
        let r = toggle_button(ui, finger_on, "Paint with fingers", full);
        self.rects.insert("paint with fingers", r.rect);
        if r.clicked() {
            self.tablet.settings.finger_paint = if finger_on {
                FingerPaint::Never
            } else {
                FingerPaint::Always
            };
            self.tablet.changed = true;
        }

        let r = toggle_button(ui, app.show_stats, "Show speed", full);
        self.rects.insert("show speed", r.rect);
        if r.clicked() {
            app.act(Action::ToggleStats);
        }

        ui.label(
            RichText::new(
                "Two fingers: move, zoom, turn. Tap with two: undo. Tap with three: redo.",
            )
            .size(13.0)
            .color(DIM),
        );
        done
    }

    fn hand_card(&mut self, ctx: &egui::Context, screen: Rect) {
        let width = 440.0f32.min(screen.width() - 32.0);
        let btn_w = ((width - 40.0 - 8.0) * 0.5).max(48.0);
        let mut chosen = None;
        egui::Area::new(egui::Id::unique("hand card"))
            .anchor(Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .order(egui::Order::Foreground)
            .fade_in(false)
            .show(ctx, |ui| {
                surface(ui).inner_margin(20).show(ui, |ui| {
                    ui.set_width((width - 40.0).max(120.0));
                    ui.spacing_mut().item_spacing.y = 12.0;
                    ui.label(RichText::new("Which hand do you draw with?").size(20.0));
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        let left = ui.add(
                            egui::Button::new(RichText::new("Left").size(18.0))
                                .min_size(vec2(btn_w, 72.0)),
                        );
                        self.rects.insert("left hand", left.rect);
                        if left.clicked() {
                            chosen = Some(Hand::Left);
                        }
                        let right = ui.add(
                            egui::Button::new(RichText::new("Right").size(18.0))
                                .min_size(vec2(btn_w, 72.0)),
                        );
                        self.rects.insert("right hand", right.rect);
                        if right.clicked() {
                            chosen = Some(Hand::Right);
                        }
                    });
                    for line in [
                        "Drag Size, Opacity or Stabilizer up and down, or tap for sliders.",
                        "Tap with two fingers to undo, with three to redo.",
                        "Everything else is under Menu.",
                    ] {
                        ui.label(RichText::new(line).size(14.0).color(DIM));
                    }
                });
            });
        if let Some(hand) = chosen {
            self.tablet.set_hand(hand);
        }
    }
}

fn stroke_heading(ui: &mut Ui, name: &str, value: &str) {
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), 20.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.label(name);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(value);
            });
        },
    );
}

pub(crate) fn tablet_wide_slider(
    ui: &mut Ui,
    id: &str,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    width: f32,
) -> egui::Response {
    let look = look(ui);
    let (rect, _) = ui.allocate_exact_size(vec2(width, look.touch), Sense::hover());
    let slider_rect = Rect::from_center_size(rect.center(), vec2(width, look.slider_height));
    ui.scope_builder(egui::UiBuilder::new().max_rect(slider_rect), |ui| {
        ui.spacing_mut().slider_width = width;
        ui.spacing_mut().interact_size.y = look.slider_height;
        ui.add(
            egui::Slider::new(value, range.clone())
                .clamping(egui::SliderClamping::Edits)
                .show_value(false)
                .trailing_fill(true),
        );
    });
    let mut response = ui.interact(
        rect,
        egui::Id::unique(("tablet slider", id)),
        Sense::click_and_drag(),
    );
    if (response.is_pointer_button_down_on() || response.clicked())
        && let Some(pos) = response.interact_pointer_pos()
    {
        let ends = slider_rect.x_range().shrink(slider_rect.height() * 0.3);
        let new = egui::remap_clamp(pos.x, ends, range);
        if new != *value {
            *value = new;
            response.mark_changed();
            ui.ctx().request_repaint();
        }
    }
    response
}

fn tablet_color_cell(ui: &mut Ui, color: [f32; 3], size: egui::Vec2, open: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let painter = ui.painter();
    if response.is_pointer_button_down_on() || response.hovered() {
        painter.rect_filled(rect, CornerRadius::same(10), RAISED);
    }
    if open {
        painter.rect_stroke(
            rect,
            CornerRadius::same(10),
            Stroke::new(2.0, ACCENT),
            StrokeKind::Inside,
        );
    }
    let swatch_rect =
        Rect::from_center_size(pos2(rect.center().x, rect.top() + 20.0), vec2(36.0, 26.0));
    let outline = if open {
        ACCENT
    } else {
        Color32::from_rgb(110, 110, 120)
    };
    painter.rect(
        swatch_rect,
        CornerRadius::same(7),
        color32(color),
        Stroke::new(1.5, outline),
        StrokeKind::Outside,
    );
    painter.text(
        pos2(rect.center().x, rect.top() + 44.0),
        Align2::CENTER_CENTER,
        "Colour",
        egui::FontId::proportional(11.0),
        TEXT,
    );
    response
}

fn size_tile(
    ui: &mut Ui,
    size: f32,
    erasing: bool,
    cell: egui::Vec2,
    show_word: bool,
    open: bool,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(cell, Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(10), RAISED);
    if open {
        painter.rect_stroke(
            rect,
            CornerRadius::same(10),
            Stroke::new(1.5, ACCENT),
            StrokeKind::Inside,
        );
    }
    let t = (size.ln() - Brush::MIN_SIZE.ln()) / (Brush::MAX_SIZE.ln() - Brush::MIN_SIZE.ln());
    let diameter = egui::lerp(4.0..=32.0, t.clamp(0.0, 1.0));
    let center = if show_word {
        pos2(rect.center().x, rect.top() + 24.0)
    } else {
        rect.center()
    };
    if erasing {
        painter.circle_stroke(center, diameter * 0.5, Stroke::new(1.8, TEXT));
    } else {
        painter.circle_filled(center, diameter * 0.5, TEXT);
    }
    if show_word {
        painter.text(
            pos2(rect.center().x, rect.bottom() - 12.0),
            Align2::CENTER_CENTER,
            format_size(size),
            egui::FontId::proportional(12.5),
            TEXT,
        );
    }
    response
}

fn opacity_tile(
    ui: &mut Ui,
    opacity: f32,
    cell: egui::Vec2,
    show_word: bool,
    open: bool,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(cell, Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(10), RAISED);
    if open {
        painter.rect_stroke(
            rect,
            CornerRadius::same(10),
            Stroke::new(1.5, ACCENT),
            StrokeKind::Inside,
        );
    }
    let center = if show_word {
        pos2(rect.center().x, rect.top() + 24.0)
    } else {
        rect.center()
    };
    let r = 14.0;
    paint_checker_disc(painter, Rect::from_center_size(center, vec2(28.0, 28.0)), r);
    let alpha = (opacity * 255.0).round() as u8;
    let fill = Color32::from_rgba_unmultiplied(TEXT.r(), TEXT.g(), TEXT.b(), alpha);
    painter.circle_filled(center, r, fill);
    painter.circle_stroke(center, r, Stroke::new(1.0, SURFACE));
    if show_word {
        painter.text(
            pos2(rect.center().x, rect.bottom() - 12.0),
            Align2::CENTER_CENTER,
            percent(opacity),
            egui::FontId::proportional(12.5),
            TEXT,
        );
    }
    response
}

/// Looks like the settings above it, with a line that gets calmer.
fn stabilizer_tile(
    ui: &mut Ui,
    share: f32,
    cell: egui::Vec2,
    show_word: bool,
    open: bool,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(cell, Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(10), RAISED);
    if open {
        painter.rect_stroke(
            rect,
            CornerRadius::same(10),
            Stroke::new(1.5, ACCENT),
            StrokeKind::Inside,
        );
    }
    let text = |y, text: String, size, color| {
        let font = egui::FontId::proportional(size);
        painter.text(
            pos2(rect.center().x, y),
            Align2::CENTER_CENTER,
            text,
            font,
            color,
        );
    };
    let center = if show_word {
        text(rect.bottom() - 25.0, "Stabilizer".into(), 11.0, DIM);
        text(rect.bottom() - 11.0, format_stabilizer(share), 12.5, TEXT);
        pos2(rect.center().x, rect.top() + 16.0)
    } else {
        rect.center()
    };
    paint_steadied_line(
        painter,
        Rect::from_center_size(center, vec2(38.0, 16.0)),
        share,
        2.0,
    );
    response
}

/// What the stabilizer does: shaky at 0, smooth at 1.
fn paint_steadied_line(painter: &egui::Painter, room: Rect, share: f32, width: f32) {
    let points = (0..=48).map(|i| {
        let t = i as f32 / 48.0;
        let sweep = (t * std::f32::consts::TAU).sin() * 0.28;
        let shake = (t * 41.0).sin() * 0.14 + (t * 67.0).sin() * 0.08;
        let y = sweep + shake * (1.0 - share.clamp(0.0, 1.0));
        pos2(
            egui::lerp(room.x_range(), t),
            room.center().y - y * room.height(),
        )
    });
    painter.add(egui::Shape::line(
        points.collect(),
        Stroke::new(width, TEXT),
    ));
}

fn paint_checker_disc(painter: &egui::Painter, rect: Rect, radius: f32) {
    let center = rect.center();
    painter.circle_filled(center, radius, Color32::from_gray(72));
    let cell = (radius * 0.45).clamp(5.0, 12.0);
    let cols = (rect.width() / cell).ceil() as i32;
    let rows = (rect.height() / cell).ceil() as i32;
    for row in 0..rows {
        for col in 0..cols {
            if (row + col) % 2 != 0 {
                continue;
            }
            let min = rect.min + vec2(col as f32 * cell, row as f32 * cell);
            let sq = Rect::from_min_size(min, vec2(cell, cell));
            if sq.center().distance(center) + cell * 0.45 <= radius {
                painter.rect_filled(sq, 0.0, Color32::from_gray(112));
            }
        }
    }
}

pub(crate) fn paint_labelled_icon(
    ui: &mut Ui,
    icon: Icon,
    word: &str,
    size: egui::Vec2,
    on: bool,
    enabled: bool,
) -> egui::Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    let painter = ui.painter();
    if on {
        painter.rect_filled(rect, CornerRadius::same(10), ACCENT);
    } else if enabled && (response.is_pointer_button_down_on() || response.hovered()) {
        painter.rect_filled(rect, CornerRadius::same(10), RAISED);
    }
    let color = match (on, enabled) {
        (true, _) => ON_ACCENT,
        (_, true) => TEXT,
        _ => TEXT.gamma_multiply(0.3),
    };
    let icon_center = if word.is_empty() {
        rect.center()
    } else {
        pos2(rect.center().x, rect.top() + 20.0)
    };
    let icon_rect = Rect::from_center_size(icon_center, vec2(22.0, 22.0));
    icons::paint(painter, icon_rect, icon, color);
    if !word.is_empty() {
        painter.text(
            pos2(rect.center().x, rect.top() + 44.0),
            Align2::CENTER_CENTER,
            word,
            egui::FontId::proportional(11.0),
            color,
        );
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_fits_and_never_overlaps() {
        for (w, h) in [
            (1280.0, 800.0),
            (800.0, 1280.0),
            (1400.0, 900.0),
            (640.0, 420.0),
            (400.0, 800.0),
        ] {
            let screen = Rect::from_min_size(Pos2::ZERO, vec2(w, h));
            for hand in [Hand::Right, Hand::Left] {
                for height in [StripHeight::High, StripHeight::Middle, StripHeight::Low] {
                    for panel_open in [false, true] {
                        let p = layout(screen, hand, height, panel_open);
                        assert!(
                            screen.contains_rect(p.tag),
                            "tag outside {w}x{h} {hand:?}: {:?}",
                            p.tag
                        );
                        if let Some((strip, _)) = p.strip {
                            assert!(
                                screen.contains_rect(strip),
                                "strip outside {w}x{h} {hand:?} {height:?}: {strip:?}"
                            );
                            assert!(!p.tag.intersects(strip), "tag overlaps strip at {w}x{h}");
                            if panel_open {
                                assert!(
                                    !strip.intersects(p.panel),
                                    "strip overlaps panel at {w}x{h}"
                                );
                            }
                        }
                        if panel_open {
                            assert!(
                                screen.contains_rect(p.panel),
                                "panel outside {w}x{h} {hand:?}: {:?}",
                                p.panel
                            );
                            assert!(!p.tag.intersects(p.panel), "tag overlaps panel at {w}x{h}");
                        }
                    }
                }
            }
        }
    }
}
