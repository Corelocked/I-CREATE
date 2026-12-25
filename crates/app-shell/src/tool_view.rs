//! Choosing tools, and what can be done with them. The same on desktop and tablet, apart from
//! the size.

use crate::adjust_view::adjust_bar;
use crate::gradient_view::gradient_bar;
use crate::guide_view::{guide_bar, guide_name, guide_settings, guides_tool, moving_guide};
use crate::icons::{self, Icon};
use crate::layer_view::mask_bar;
use crate::ui::{
    ACCENT, BUTTON, RAISED, TEXT, labelled_icon, look, percent, setting, surface, toggle_button,
    tray_slider,
};
use crate::{
    Action, App, Copying, CropShape, Handles, LayerOp, Placement, SelectionOp, Symmetry,
    SymmetryKind, ToolMode,
};
use brush_engine::WarpKind;
use core_engine::{Combine, Surface};
use egui::{Align2, CornerRadius, Rect, RichText, Sense, Ui, pos2, vec2};
use std::collections::HashMap;

type Rects = HashMap<&'static str, Rect>;

const SELECT: [ToolMode; 4] = [
    ToolMode::Lasso,
    ToolMode::Box,
    ToolMode::Wand,
    ToolMode::Move,
];
const PAINT: [ToolMode; 11] = [
    ToolMode::Smudge,
    ToolMode::Blur,
    ToolMode::Liquify,
    ToolMode::Adjust,
    ToolMode::Fill,
    ToolMode::LassoFill,
    ToolMode::Gradient,
    ToolMode::Line,
    ToolMode::Rectangle,
    ToolMode::Ellipse,
    ToolMode::Text,
];
const COLUMNS: usize = 5;
const GAP: f32 = 8.0;
/// For all that can be done while moving, large enough for fingers.
const LEAST_ONE_ROW: f32 = 530.0;

/// Picture, name, and what it is called in tests.
fn face(tool: ToolMode) -> (Icon, &'static str, &'static str) {
    match tool {
        ToolMode::Paint => (Icon::Brush, "Brush", "tool brush"),
        ToolMode::Erase => (Icon::Eraser, "Eraser", "tool eraser"),
        ToolMode::Smudge => (Icon::Smudge, "Smudge", "tool smudge"),
        ToolMode::Blur => (Icon::Blur, "Blur", "tool blur"),
        ToolMode::Liquify => (Icon::Liquify, "Liquify", "tool liquify"),
        ToolMode::Adjust => (Icon::Adjust, "Adjust", "tool adjust"),
        ToolMode::LassoFill => (Icon::LassoFill, "Lasso fill", "tool lasso fill"),
        ToolMode::Pick => (Icon::Picker, "Pick", "tool pick"),
        ToolMode::Lasso => (Icon::Lasso, "Lasso", "tool lasso"),
        ToolMode::Box => (Icon::Box, "Box", "tool box"),
        ToolMode::Wand => (Icon::Wand, "By colour", "tool wand"),
        ToolMode::Fill => (Icon::Fill, "Fill", "tool fill"),
        ToolMode::Gradient => (Icon::Gradient, "Gradient", "tool gradient"),
        ToolMode::Move => (Icon::Move, "Move", "tool move"),
        ToolMode::Line => (Icon::Line, "Line", "tool line"),
        ToolMode::Rectangle => (Icon::Rectangle, "Rectangle", "tool rectangle"),
        ToolMode::Ellipse => (Icon::Ellipse, "Ellipse", "tool ellipse"),
        ToolMode::Crop => (Icon::Crop, "Crop", "tool crop"),
        ToolMode::Text => (Icon::Text, "Text", "tool text"),
    }
}

/// For the button that opens the panel: the tool in use, if it is from there.
pub(crate) fn tools_face(app: &App) -> (Icon, &'static str, bool) {
    let mode = app.mode();
    if SELECT.contains(&mode) || PAINT.contains(&mode) || mode == ToolMode::Crop {
        let (icon, name, _) = face(mode);
        (icon, name, true)
    } else {
        (Icon::Tools, "Tools", false)
    }
}

/// Returns whether a tool was chosen.
pub(crate) fn tools(ui: &mut Ui, app: &mut App, width: f32, rects: &mut Rects) -> bool {
    let columns = COLUMNS as f32;
    let cell = vec2(((width - GAP * (columns - 1.0)) / columns).floor(), 56.0);
    let mut chosen = false;
    ui.spacing_mut().item_spacing = vec2(GAP, 6.0);
    for (heading, tools) in [("Select and move", &SELECT[..]), ("Draw", &PAINT[..])] {
        ui.label(RichText::new(heading).strong());
        for row in tools.chunks(COLUMNS) {
            ui.horizontal(|ui| {
                for &tool in row {
                    let (icon, word, name) = face(tool);
                    let on = app.mode() == tool;
                    let response = labelled_icon(ui, icon, word, cell, on, true);
                    rects.insert(name, response.rect);
                    if response.clicked() {
                        app.set_mode(tool);
                        chosen = true;
                    }
                }
            });
        }
    }
    let state = symmetry_name(app.symmetry.kind);
    let on = app.symmetry.is_on();
    if section(ui, "symmetry section", "Symmetry", state, on, width, rects) {
        symmetry(ui, app, width, rects);
    }
    let on = app.guides.is_on();
    if section(
        ui,
        "guides section",
        "Guides",
        guide_name(app),
        on,
        width,
        rects,
    ) {
        chosen |= guide_settings(ui, app, width, rects);
    }
    let on = app.view.mirrored;
    let state = if on { "Mirrored view" } else { "" };
    if section(
        ui,
        "canvas section",
        "Whole canvas",
        state,
        on,
        width,
        rects,
    ) {
        chosen |= whole_canvas(ui, app, width, rects);
    }
    chosen
}

/// The heading of a part of the panel that can be folded, with what is chosen there. Returns
/// whether to show the rest. Until the user decides, that depends on whether anything is `on`.
fn section(
    ui: &mut Ui,
    name: &'static str,
    title: &str,
    state: &str,
    on: bool,
    width: f32,
    rects: &mut Rects,
) -> bool {
    ui.separator();
    // Remembered for as long as the app runs.
    let id = egui::Id::unique(("tools panel", name));
    let mut open = ui.data(|d| d.get_temp(id)).unwrap_or(on);
    let height = look(ui).touch.max(BUTTON);
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    rects.insert(name, rect);
    if response.clicked() {
        open = !open;
        ui.data_mut(|d| d.insert_temp(id, open));
        if open {
            // What is in it may be further down than there is room for.
            response.scroll_to_me(Some(egui::Align::TOP));
        }
    }
    if response.hovered() {
        let corners = CornerRadius::same(10);
        ui.painter().rect_filled(rect, corners, RAISED);
    }
    let mut text = egui::text::LayoutJob::default();
    let strong = ui.visuals().strong_text_color();
    let font = egui::TextStyle::Body.resolve(ui.style());
    let state_color = if on { ACCENT } else { TEXT };
    let title = if state.is_empty() {
        title.to_owned()
    } else {
        format!("{title}:  ")
    };
    for (text_part, color) in [(title.as_str(), strong), (state, state_color)] {
        let format = egui::TextFormat::simple(font.clone(), color);
        text.append(text_part, 0.0, format);
    }
    let text = ui.painter().layout_job(text);
    let at = pos2(rect.left() + 4.0, rect.center().y - text.size().y * 0.5);
    ui.painter().galley(at, text, TEXT);
    let arrow = Rect::from_center_size(rect.right_center() - vec2(16.0, 0.0), vec2(18.0, 18.0));
    let icon = if open { Icon::Up } else { Icon::Down };
    icons::paint(ui.painter(), arrow, icon, TEXT);
    open
}

/// Returns whether the panel is in the way now.
fn whole_canvas(ui: &mut Ui, app: &mut App, width: f32, rects: &mut Rects) -> bool {
    let mut chosen = false;
    let height = look(ui).touch.max(36.0);
    let half = vec2(((width - GAP) * 0.5).floor(), height);
    ui.horizontal(|ui| {
        for (name, text, vertical) in [
            ("flip canvas", "Flip left-right", false),
            ("flip canvas over", "Flip up-down", true),
        ] {
            let response = ui.add(egui::Button::new(text).min_size(half));
            rects.insert(name, response.rect);
            if response.clicked() {
                app.layer(LayerOp::Flip { vertical });
            }
        }
    });
    ui.horizontal(|ui| {
        for (name, text, hint) in [
            (
                "crop canvas",
                "Crop...",
                "Cut something off, or add room around the picture",
            ),
            (
                "resize canvas",
                "Resize...",
                "Make the whole picture larger or smaller",
            ),
        ] {
            let button = egui::Button::new(text).min_size(half);
            let response = ui.add(button).on_hover_text(hint);
            rects.insert(name, response.rect);
            if response.clicked() {
                if name == "crop canvas" {
                    app.set_mode(ToolMode::Crop);
                } else {
                    app.set_mode(ToolMode::Paint);
                    app.asks_for_size = true;
                }
                chosen = true;
            }
        }
    });
    let text = "Mirror the view only";
    let response = toggle_button(ui, app.view.mirrored, text, vec2(width, height))
        .on_hover_text("To check a drawing. The picture stays as it is");
    rects.insert("mirror view", response.rect);
    if response.clicked() {
        app.act(Action::MirrorView);
    }
    chosen
}

const SYMMETRIES: [(SymmetryKind, &str, &str); 5] = [
    (SymmetryKind::Off, "symmetry off", "Off"),
    (SymmetryKind::LeftRight, "symmetry left", "Left-right"),
    (SymmetryKind::UpDown, "symmetry up", "Up-down"),
    (SymmetryKind::Four, "symmetry four", "Four"),
    (SymmetryKind::Around, "symmetry around", "Around"),
];

fn symmetry_name(kind: SymmetryKind) -> &'static str {
    let found = SYMMETRIES.iter().find(|(k, ..)| *k == kind);
    found.map_or("Off", |(.., name)| name)
}

fn symmetry(ui: &mut Ui, app: &mut App, width: f32, rects: &mut Rects) {
    let height = look(ui).touch.max(32.0);
    let third = ((width - GAP * 2.0) / 3.0).floor();
    for row in SYMMETRIES.chunks(3) {
        ui.horizontal(|ui| {
            // The names just fit.
            ui.spacing_mut().button_padding.x = 4.0;
            for &(kind, name, text) in row {
                let on = app.symmetry.kind == kind;
                let response = toggle_button(ui, on, text, vec2(third, height));
                rects.insert(name, response.rect);
                if response.clicked() {
                    app.symmetry.kind = kind;
                    app.placing_center = false;
                }
            }
        });
    }
    if app.symmetry.kind == SymmetryKind::Around {
        let mut count = app.symmetry.count as f32;
        let (least, most) = (*Symmetry::COUNTS.start(), *Symmetry::COUNTS.end());
        let range = least as f32..=most as f32;
        let response = setting(ui, "Copies", &mut count, range, |v| format!("{v:.0}"));
        rects.insert("symmetry count", response.rect);
        app.symmetry.count = count.round() as u32;
        let text = "Mirror every copy";
        let response = toggle_button(ui, app.symmetry.mirrored, text, vec2(width, height));
        rects.insert("symmetry mirrored", response.rect);
        if response.clicked() {
            app.symmetry.mirrored = !app.symmetry.mirrored;
        }
    }
    if app.symmetry.is_on() {
        let half = vec2(((width - GAP) * 0.5).floor(), height);
        ui.horizontal(|ui| {
            let text = if app.placing_center {
                "Tap the canvas"
            } else {
                "Move the centre"
            };
            let response = toggle_button(ui, app.placing_center, text, half);
            rects.insert("symmetry centre", response.rect);
            if response.clicked() {
                app.leave_guide(true);
                app.placing_center = !app.placing_center;
            }
            let response = ui.add(egui::Button::new("To the middle").min_size(half));
            rects.insert("symmetry middle", response.rect);
            if response.clicked() {
                app.symmetry.center = Symmetry::new(app.canvas).center;
                app.placing_center = false;
            }
        });
    }
}

/// Not while something else has to be decided first.
fn shows_mask_bar(app: &App) -> bool {
    // Texts get a layer of their own.
    let elsewhere = matches!(
        app.mode(),
        ToolMode::Move | ToolMode::Adjust | ToolMode::Text
    );
    let busy = elsewhere || app.gradient().is_some();
    app.surface == Surface::Mask && !busy && app.crop().is_none()
}

/// The tool for texts waits for a place to write.
fn writes_soon(app: &App) -> bool {
    app.mode() == ToolMode::Text && app.texting().is_none()
}

/// Whether there is anything to show in the bar.
pub(crate) fn has_tool_bar(app: &App) -> bool {
    let mode = app.mode();
    app.has_selection
        || app.is_moving_guide()
        || guides_tool(app)
        || app.crop().is_some()
        || shows_mask_bar(app)
        || writes_soon(app)
        || mode.selects()
        || mode.smears().is_some()
        || matches!(
            mode,
            ToolMode::Move
                | ToolMode::Adjust
                | ToolMode::Fill
                | ToolMode::LassoFill
                | ToolMode::Gradient
                | ToolMode::Liquify
        )
}

/// What can be done with the tool and the selection, at the bottom of the screen. `center` is
/// where its middle should be, counted from that of the screen. Returns whether the user wants
/// to choose what the tool looks like.
pub(crate) fn tool_bar(
    ctx: &egui::Context,
    app: &mut App,
    center: f32,
    width: f32,
    rects: &mut Rects,
) -> bool {
    if !has_tool_bar(app) {
        return false;
    }
    let mut choose = false;
    let mode = app.mode();
    // Different contents have different sizes, which egui remembers by id.
    // It would also stay as wide as it was before a panel took some of the room, or with the name
    // of another brush.
    let brush = mode.smears().map(|_| app.active_brush().name.clone());
    let kind = (
        mode,
        app.has_selection,
        app.crop().is_some(),
        shows_mask_bar(app).then_some(app.mask_is_off),
        brush,
        (app.is_moving_guide(), app.guides.kind, app.guides.vanishing),
        width.to_bits(),
    );
    let shown = egui::Area::new(egui::Id::unique(("tool bar", kind)))
        .anchor(Align2::CENTER_BOTTOM, vec2(center, -12.0))
        .order(egui::Order::Middle)
        .fade_in(false)
        .show(ctx, |ui| {
            surface(ui).show(ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(4.0, 6.0);
                let room = width - 40.0;
                if app.is_moving_guide() {
                    moving_guide(ui, app, rects);
                    return;
                }
                if app.crop().is_some() {
                    cropping(ui, app, room, rects);
                    return;
                }
                if mode == ToolMode::Move {
                    moving(ui, app, room, rects);
                    return;
                }
                if mode == ToolMode::Adjust {
                    adjust_bar(ui, app, width, rects);
                    return;
                }
                ui.vertical_centered(|ui| {
                    if shows_mask_bar(app) {
                        ui.horizontal(|ui| mask_bar(ui, app, rects));
                    }
                    if mode.selects() {
                        ui.horizontal(|ui| combining(ui, app, mode, rects));
                    } else if mode.smears().is_some() {
                        let (_, word, _) = face(mode);
                        let text = format!("{word} like: {}", app.active_brush().name);
                        let height = look(ui).touch.max(32.0);
                        let button = egui::Button::new(text).truncate();
                        let response = ui.add(button.min_size(vec2(180.0, height)));
                        rects.insert("smear brush", response.rect);
                        choose = response.clicked();
                    } else if mode == ToolMode::Liquify {
                        liquify(ui, app, room, rects);
                    } else if mode == ToolMode::Gradient {
                        ui.vertical(|ui| gradient_bar(ui, app, room, rects));
                    } else if mode == ToolMode::LassoFill {
                        ui.horizontal(|ui| lasso_fills(ui, app, rects));
                    } else if writes_soon(app) {
                        let text = "Tap the canvas to write there, or a text to change it";
                        let hint = ui.horizontal(|ui| {
                            ui.set_min_height(look(ui).touch);
                            ui.label(text);
                        });
                        rects.insert("text hint", hint.response.rect);
                    } else if mode == ToolMode::Fill {
                        ui.horizontal(|ui| tolerance(ui, app, rects));
                    }
                    // Side by side, if they fit.
                    let guides = guides_tool(app);
                    let beside = guides && app.has_selection && room >= 620.0;
                    if app.has_selection {
                        ui.horizontal(|ui| {
                            selected(ui, app, mode, room, rects);
                            if beside {
                                ui.separator();
                                guide_bar(ui, app, rects);
                            }
                        });
                    }
                    if guides && !beside {
                        ui.horizontal(|ui| guide_bar(ui, app, rects));
                    }
                    if app.has_selection && mode.selects() {
                        ui.horizontal(|ui| clipboard(ui, app, rects));
                    }
                });
            });
        });
    // So that messages stay above it, however high it is.
    rects.insert("tool bar", shown.response.rect);
    choose
}

fn liquify(ui: &mut Ui, app: &mut App, room: f32, rects: &mut Rects) {
    let size = cell(room, 6.0);
    ui.horizontal(|ui| {
        for (kind, name, icon, word) in [
            (WarpKind::Push, "liquify push", Icon::Liquify, "Push"),
            (
                WarpKind::TwirlLeft,
                "liquify left",
                Icon::TwirlLeft,
                "Twirl",
            ),
            (
                WarpKind::TwirlRight,
                "liquify right",
                Icon::TwirlRight,
                "Twirl",
            ),
            (WarpKind::Grow, "liquify grow", Icon::Grow, "Grow"),
            (WarpKind::Shrink, "liquify shrink", Icon::Shrink, "Shrink"),
            (WarpKind::PutBack, "liquify back", Icon::PutBack, "Put back"),
        ] {
            let response = labelled_icon(ui, icon, word, size, app.liquify == kind, true);
            rects.insert(name, response.rect);
            if response.clicked() {
                app.liquify = kind;
            }
        }
    });
}

fn lasso_fills(ui: &mut Ui, app: &mut App, rects: &mut Rects) {
    let height = look(ui).touch.max(32.0);
    for (erases, name, text) in [
        (false, "lasso paints", "Paint"),
        (true, "lasso erases", "Erase"),
    ] {
        let response = toggle_button(ui, app.lasso_erases == erases, text, vec2(90.0, height));
        rects.insert(name, response.rect);
        if response.clicked() {
            app.lasso_erases = erases;
        }
    }
}

pub(crate) fn cell(room: f32, count: f32) -> egui::Vec2 {
    vec2(((room - 4.0 * count) / count).clamp(36.0, 62.0), 56.0)
}

fn moving(ui: &mut Ui, app: &mut App, room: f32, rects: &mut Rects) {
    const HANDLES: [(Handles, &str, Icon, &str); 3] = [
        (Handles::Move, "handles move", Icon::Move, "Move"),
        (
            Handles::Distort,
            "handles distort",
            Icon::Distort,
            "Distort",
        ),
        (Handles::Warp, "handles warp", Icon::Warp, "Warp"),
    ];
    let handles = app.moving().map(Placement::handles);
    let mut chosen = None;
    if room >= LEAST_ONE_ROW {
        ui.horizontal(|ui| {
            // As much as the line between the two groups takes.
            let size = cell(room - 14.0, 9.0);
            for (kind, name, icon, word) in HANDLES {
                let response = labelled_icon(ui, icon, word, size, handles == Some(kind), true);
                rects.insert(name, response.rect);
                if response.clicked() {
                    chosen = Some(kind);
                }
            }
            ui.separator();
            move_buttons(ui, app, size, rects);
        });
    } else {
        let size = cell(room, 6.0);
        let third = vec2(size.x * 2.0 + 4.0, look(ui).touch.max(32.0));
        ui.horizontal(|ui| {
            for (kind, name, _, word) in HANDLES {
                let response = toggle_button(ui, handles == Some(kind), word, third);
                rects.insert(name, response.rect);
                if response.clicked() {
                    chosen = Some(kind);
                }
            }
        });
        ui.horizontal(|ui| move_buttons(ui, app, size, rects));
    }
    if let (Some(kind), Some(moving)) = (chosen, app.moving_mut()) {
        moving.set_handles(kind);
    }
}

fn move_buttons(ui: &mut Ui, app: &mut App, size: egui::Vec2, rects: &mut Rects) {
    let mut button = |ui: &mut Ui, name, icon, word, on, enabled| {
        let response = labelled_icon(ui, icon, word, size, on, enabled);
        rects.insert(name, response.rect);
        response.clicked() && enabled
    };
    let changed = app.moving().is_some_and(Placement::is_changed);
    let flip = button(ui, "flip", Icon::Flip, "Flip", false, true);
    let over = button(ui, "flip over", Icon::UpsideDown, "Flip over", false, true);
    let turn = button(ui, "turn", Icon::Turn, "Turn 90\u{b0}", false, true);
    let reset = button(ui, "reset move", Icon::PutBack, "Reset", false, changed);
    if let Some(moving) = app.moving_mut() {
        if flip || over {
            moving.flip(over);
        }
        if turn {
            moving.turn();
        }
        if reset {
            moving.reset();
        }
    }
    if button(ui, "abandon", Icon::Close, "Cancel", false, true) {
        app.act(Action::Abandon);
    }
    if button(ui, "confirm", Icon::Done, "Done", true, true) {
        app.act(Action::Confirm);
    }
}

fn cropping(ui: &mut Ui, app: &mut App, room: f32, rects: &mut Rects) {
    const SHAPES: [(CropShape, &str, &str); 7] = [
        (CropShape::Free, "crop free", "Free"),
        (CropShape::Original, "crop original", "Original"),
        (CropShape::Sides(1, 1), "crop square", "Square"),
        (CropShape::Sides(4, 3), "crop 4:3", "4:3"),
        (CropShape::Sides(3, 4), "crop 3:4", "3:4"),
        (CropShape::Sides(16, 9), "crop 16:9", "16:9"),
        (CropShape::Sides(9, 16), "crop 9:16", "9:16"),
    ];
    let has_selection = app.has_selection;
    let (canvas, Some(crop)) = (app.canvas, app.crop_mut()) else {
        return;
    };
    let count = SHAPES.len() as f32;
    let width = ((room - 4.0 * (count - 1.0)) / count).clamp(48.0, 72.0);
    let height = look(ui).touch.max(32.0);
    let row = width * count + 4.0 * (count - 1.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().button_padding.x = 2.0;
        for (shape, name, text) in SHAPES {
            let on = crop.shape() == shape;
            let response = toggle_button(ui, on, text, vec2(width, height));
            rects.insert(name, response.rect);
            if response.clicked() {
                crop.set_shape(shape);
            }
        }
    });
    let size = crop.size();
    let hint = if crop.adds_room() {
        "With empty room around the picture"
    } else {
        "Drag beyond the picture to add room"
    };
    let text = |ui: &mut Ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        let size = format!("{} x {} pixels", size.width, size.height);
        ui.label(RichText::new(size).strong());
        ui.label(RichText::new(hint).size(12.5));
    };
    let buttons = if has_selection { 4.0 } else { 3.0 };
    // Beside the buttons if there is room for it.
    let beside = row - buttons * 66.0;
    if beside < 230.0 {
        ui.vertical_centered(text);
    }
    let (mut frame, mut answer) = (false, None);
    ui.horizontal(|ui| {
        let mut across = row / buttons - 4.0;
        if beside >= 230.0 {
            ui.allocate_ui(vec2(beside, 56.0), |ui| {
                ui.vertical(|ui| {
                    ui.set_width(beside - 4.0);
                    ui.add_space(8.0);
                    text(ui);
                });
            });
            across = 62.0;
        }
        let cell = vec2(across.min(90.0), 56.0);
        let mut button = |ui: &mut Ui, name, icon, word, on, enabled| {
            let response = labelled_icon(ui, icon, word, cell, on, enabled);
            rects.insert(name, response.rect);
            response.clicked() && enabled
        };
        if has_selection {
            frame = button(ui, "crop selection", Icon::Box, "Selected", false, true);
        }
        let changed = crop.is_changed();
        if button(ui, "crop reset", Icon::PutBack, "Reset", false, changed) {
            *crop = crate::Crop::new(canvas);
        }
        if button(ui, "abandon", Icon::Close, "Cancel", false, true) {
            answer = Some(Action::Abandon);
        }
        if button(ui, "confirm", Icon::Done, "Done", true, true) {
            answer = Some(Action::Confirm);
        }
    });
    if frame {
        app.frame_selection();
    }
    answer.into_iter().for_each(|action| app.act(action));
}

fn combining(ui: &mut Ui, app: &mut App, mode: ToolMode, rects: &mut Rects) {
    let height = look(ui).touch.max(32.0);
    for (how, name, text) in [
        (Combine::Replace, "select new", "New"),
        (Combine::Add, "select more", "Add"),
        (Combine::Subtract, "select less", "Remove"),
    ] {
        let response = toggle_button(ui, app.combine == how, text, vec2(72.0, height));
        rects.insert(name, response.rect);
        if response.clicked() {
            app.combine = how;
        }
    }
    if mode == ToolMode::Wand {
        ui.add_space(8.0);
        tolerance(ui, app, rects);
    }
}

fn tolerance(ui: &mut Ui, app: &mut App, rects: &mut Rects) {
    let before = ui.cursor().min;
    tray_slider(
        ui,
        "Tolerance",
        &mut app.tolerance,
        0.0..=0.6,
        false,
        percent,
    );
    let size = vec2(130.0, look(ui).touch);
    rects.insert("tolerance", Rect::from_min_size(before, size));
}

fn selected(ui: &mut Ui, app: &mut App, mode: ToolMode, room: f32, rects: &mut Rects) {
    if !mode.selects() {
        // It should not take room away from painting.
        let height = look(ui).touch.max(32.0);
        for (name, text) in [("edit selection", "Selection..."), ("deselect", "Deselect")] {
            let response = ui.add(egui::Button::new(text).min_size(vec2(100.0, height)));
            rects.insert(name, response.rect);
            if response.clicked() {
                if name == "deselect" {
                    app.selection(SelectionOp::Nothing);
                } else {
                    app.set_mode(ToolMode::Lasso);
                }
            }
        }
        return;
    }
    let size = cell(room, 7.0);
    for (name, icon, word, op) in [
        ("fill selected", Icon::Fill, "Fill", Some(SelectionOp::Fill)),
        (
            "delete selected",
            Icon::Delete,
            "Delete",
            Some(SelectionOp::Erase),
        ),
        (
            "copy selected",
            Icon::Duplicate,
            "Copy",
            Some(SelectionOp::Copy),
        ),
        ("cut selected", Icon::Cut, "Cut", Some(SelectionOp::Cut)),
        ("move selected", Icon::Move, "Move", None),
        ("invert", Icon::Invert, "Invert", Some(SelectionOp::Invert)),
        (
            "deselect",
            Icon::Deselect,
            "Deselect",
            Some(SelectionOp::Nothing),
        ),
    ] {
        let response = labelled_icon(ui, icon, word, size, false, true);
        rects.insert(name, response.rect);
        if response.clicked() {
            match op {
                Some(op) => app.selection(op),
                None => app.set_mode(ToolMode::Move),
            }
        }
    }
}

/// What is selected, for other apps. Beside the ones above, which make a layer of it.
fn clipboard(ui: &mut Ui, app: &mut App, rects: &mut Rects) {
    let height = look(ui).touch.max(32.0);
    for (name, text, what) in [
        (
            "clipboard copy selected",
            "Copy to clipboard",
            Copying::Layer,
        ),
        ("clipboard cut selected", "Cut to clipboard", Copying::Cut),
    ] {
        let response = ui.add(egui::Button::new(text).min_size(vec2(160.0, height)));
        rects.insert(name, response.rect);
        if response.clicked() {
            app.act(Action::Copy(what));
        }
    }
}
