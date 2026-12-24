//! Choosing tools, and what can be done with them. The same on desktop and tablet, apart from
//! the size.

use crate::adjust_view::adjust_bar;
use crate::icons::Icon;
use crate::ui::{labelled_icon, look, percent, setting, surface, toggle_button, tray_slider};
use crate::{Action, App, CropShape, LayerOp, SelectionOp, Symmetry, SymmetryKind, ToolMode};
use brush_engine::WarpKind;
use core_engine::Combine;
use egui::{Align2, Rect, RichText, Ui, vec2};
use std::collections::HashMap;

type Rects = HashMap<&'static str, Rect>;

const SELECT: [ToolMode; 4] = [
    ToolMode::Lasso,
    ToolMode::Box,
    ToolMode::Wand,
    ToolMode::Move,
];
const PAINT: [ToolMode; 9] = [
    ToolMode::Smudge,
    ToolMode::Blur,
    ToolMode::Liquify,
    ToolMode::Adjust,
    ToolMode::Fill,
    ToolMode::LassoFill,
    ToolMode::Line,
    ToolMode::Rectangle,
    ToolMode::Ellipse,
];
const COLUMNS: usize = 5;
const GAP: f32 = 8.0;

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
        ToolMode::Move => (Icon::Move, "Move", "tool move"),
        ToolMode::Line => (Icon::Line, "Line", "tool line"),
        ToolMode::Rectangle => (Icon::Rectangle, "Rectangle", "tool rectangle"),
        ToolMode::Ellipse => (Icon::Ellipse, "Ellipse", "tool ellipse"),
        ToolMode::Crop => (Icon::Crop, "Crop", "tool crop"),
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
    ui.separator();
    symmetry(ui, app, width, rects);
    ui.separator();
    ui.label(RichText::new("Whole canvas").strong());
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

fn symmetry(ui: &mut Ui, app: &mut App, width: f32, rects: &mut Rects) {
    let height = look(ui).touch.max(32.0);
    ui.label(RichText::new("Symmetry").strong());
    let third = ((width - GAP * 2.0) / 3.0).floor();
    let kinds = [
        (SymmetryKind::Off, "symmetry off", "Off"),
        (SymmetryKind::LeftRight, "symmetry left", "Left-right"),
        (SymmetryKind::UpDown, "symmetry up", "Up-down"),
        (SymmetryKind::Four, "symmetry four", "Four"),
        (SymmetryKind::Around, "symmetry around", "Around"),
    ];
    for row in kinds.chunks(3) {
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

/// Whether there is anything to show in the bar.
pub(crate) fn has_tool_bar(app: &App) -> bool {
    let mode = app.mode();
    app.has_selection
        || app.crop().is_some()
        || mode.selects()
        || mode.smears().is_some()
        || matches!(
            mode,
            ToolMode::Move
                | ToolMode::Adjust
                | ToolMode::Fill
                | ToolMode::LassoFill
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
    // It would also stay as wide as it was before a panel took some of the room.
    let kind = (
        mode,
        app.has_selection,
        app.crop().is_some(),
        width.to_bits(),
    );
    egui::Area::new(egui::Id::unique(("tool bar", kind)))
        .anchor(Align2::CENTER_BOTTOM, vec2(center, -12.0))
        .order(egui::Order::Middle)
        .fade_in(false)
        .show(ctx, |ui| {
            surface(ui).show(ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(4.0, 6.0);
                let room = width - 40.0;
                if app.crop().is_some() {
                    cropping(ui, app, room, rects);
                    return;
                }
                if mode == ToolMode::Move {
                    ui.horizontal(|ui| moving(ui, app, room, rects));
                    return;
                }
                if mode == ToolMode::Adjust {
                    adjust_bar(ui, app, width, rects);
                    return;
                }
                ui.vertical_centered(|ui| {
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
                    } else if mode == ToolMode::LassoFill {
                        ui.horizontal(|ui| lasso_fills(ui, app, rects));
                    } else if mode == ToolMode::Fill {
                        ui.horizontal(|ui| tolerance(ui, app, rects));
                    }
                    if app.has_selection {
                        ui.horizontal(|ui| selected(ui, app, mode, room, rects));
                    }
                });
            });
        });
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

fn cell(room: f32, count: f32) -> egui::Vec2 {
    vec2(((room - 4.0 * count) / count).clamp(36.0, 62.0), 56.0)
}

fn moving(ui: &mut Ui, app: &mut App, room: f32, rects: &mut Rects) {
    let size = cell(room, 5.0);
    let mut button = |ui: &mut Ui, name, icon, word, on| {
        let response = labelled_icon(ui, icon, word, size, on, true);
        rects.insert(name, response.rect);
        response.clicked()
    };
    let flip = button(ui, "flip", Icon::Flip, "Flip", false);
    let over = button(ui, "flip over", Icon::UpsideDown, "Flip over", false);
    let turn = button(ui, "turn", Icon::Turn, "Turn 90\u{b0}", false);
    if let Some(moving) = app.moving_mut() {
        if flip || over {
            moving.flip(over);
        }
        if turn {
            moving.turn();
        }
    }
    if button(ui, "abandon", Icon::Close, "Cancel", false) {
        app.act(Action::Abandon);
    }
    if button(ui, "confirm", Icon::Done, "Done", true) {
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
