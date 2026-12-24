//! Choosing tools, and what can be done with them. The same on desktop and tablet, apart from
//! the size.

use crate::icons::Icon;
use crate::ui::{labelled_icon, look, percent, surface, toggle_button, tray_slider};
use crate::{Action, App, LayerOp, SelectionOp, ToolMode};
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
const PAINT: [ToolMode; 4] = [
    ToolMode::Fill,
    ToolMode::Line,
    ToolMode::Rectangle,
    ToolMode::Ellipse,
];
const COLUMNS: usize = 4;
const GAP: f32 = 8.0;

/// Picture, name, and what it is called in tests.
fn face(tool: ToolMode) -> (Icon, &'static str, &'static str) {
    match tool {
        ToolMode::Paint => (Icon::Brush, "Brush", "tool brush"),
        ToolMode::Erase => (Icon::Eraser, "Eraser", "tool eraser"),
        ToolMode::Pick => (Icon::Picker, "Pick", "tool pick"),
        ToolMode::Lasso => (Icon::Lasso, "Lasso", "tool lasso"),
        ToolMode::Box => (Icon::Box, "Box", "tool box"),
        ToolMode::Wand => (Icon::Wand, "By colour", "tool wand"),
        ToolMode::Fill => (Icon::Fill, "Fill", "tool fill"),
        ToolMode::Move => (Icon::Move, "Move", "tool move"),
        ToolMode::Line => (Icon::Line, "Line", "tool line"),
        ToolMode::Rectangle => (Icon::Rectangle, "Rectangle", "tool rectangle"),
        ToolMode::Ellipse => (Icon::Ellipse, "Ellipse", "tool ellipse"),
    }
}

/// For the button that opens the panel: the tool in use, if it is from there.
pub(crate) fn tools_face(app: &App) -> (Icon, &'static str, bool) {
    let mode = app.mode();
    if SELECT.contains(&mode) || PAINT.contains(&mode) {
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
    let text = "Mirror the view only";
    let response = toggle_button(ui, app.view.mirrored, text, vec2(width, height))
        .on_hover_text("To check a drawing. The picture stays as it is");
    rects.insert("mirror view", response.rect);
    if response.clicked() {
        app.act(Action::MirrorView);
    }
    chosen
}

/// Whether there is anything to show in the bar.
pub(crate) fn has_tool_bar(app: &App) -> bool {
    let mode = app.mode();
    app.has_selection || mode.selects() || matches!(mode, ToolMode::Move | ToolMode::Fill)
}

/// What can be done with the tool and the selection, at the bottom of the screen. `center` is
/// where its middle should be, counted from that of the screen.
pub(crate) fn tool_bar(
    ctx: &egui::Context,
    app: &mut App,
    center: f32,
    width: f32,
    rects: &mut Rects,
) {
    if !has_tool_bar(app) {
        return;
    }
    let mode = app.mode();
    // Different contents have different sizes, which egui remembers by id.
    let kind = (mode, app.has_selection);
    egui::Area::new(egui::Id::unique(("tool bar", kind)))
        .anchor(Align2::CENTER_BOTTOM, vec2(center, -12.0))
        .order(egui::Order::Middle)
        .fade_in(false)
        .show(ctx, |ui| {
            surface(ui).show(ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(4.0, 6.0);
                let room = width - 40.0;
                if mode == ToolMode::Move {
                    ui.horizontal(|ui| moving(ui, app, room, rects));
                    return;
                }
                ui.vertical_centered(|ui| {
                    if mode.selects() {
                        ui.horizontal(|ui| combining(ui, app, mode, rects));
                    } else if mode == ToolMode::Fill {
                        ui.horizontal(|ui| tolerance(ui, app, rects));
                    }
                    if app.has_selection {
                        ui.horizontal(|ui| selected(ui, app, mode, room, rects));
                    }
                });
            });
        });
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
