//! Choosing guides, and what can be done with the one that is shown.

use crate::icons::Icon;
use crate::ui::{labelled_icon, look, swipeable_setting, toggle_button};
use crate::{Action, App, GuideKind, Guides, ToolMode};
use egui::{Rect, RichText, Ui, vec2};
use std::collections::HashMap;

type Rects = HashMap<&'static str, Rect>;

const GAP: f32 = 8.0;
const KINDS: [(GuideKind, &str, &str); 6] = [
    (GuideKind::Off, "guide off", "Off"),
    (GuideKind::Ruler, "guide ruler", "Ruler"),
    (GuideKind::Circle, "guide circle", "Circle"),
    (GuideKind::Rays, "guide rays", "Rays"),
    (GuideKind::Perspective, "guide perspective", "Perspective"),
    (GuideKind::Grid, "guide grid", "Grid"),
];

pub(crate) fn guide_name(app: &App) -> &'static str {
    let kind = app.guides.kind;
    let found = KINDS.iter().find(|(k, ..)| *k == kind);
    found.map_or("Off", |(.., name)| name)
}

/// In the tools panel. Returns whether the canvas is needed now.
pub(crate) fn guide_settings(ui: &mut Ui, app: &mut App, width: f32, rects: &mut Rects) -> bool {
    let height = look(ui).touch.max(32.0);
    let third = vec2(((width - GAP * 2.0) / 3.0).floor(), height);
    let half = vec2(((width - GAP) * 0.5).floor(), height);
    let mut button = |ui: &mut Ui, name, text: &str, on, size| {
        // The names just fit.
        ui.spacing_mut().button_padding.x = 4.0;
        let response = toggle_button(ui, on, text, size);
        rects.insert(name, response.rect);
        response.clicked()
    };
    for row in KINDS.chunks(3) {
        ui.horizontal(|ui| {
            for &(kind, name, text) in row {
                if button(ui, name, text, app.guides.kind == kind, third) {
                    app.set_guide(kind);
                }
            }
        });
    }
    if !app.guides.is_on() {
        return false;
    }
    if app.guides.kind == GuideKind::Perspective {
        ui.horizontal(|ui| {
            let names = ["one point", "two points", "three points"];
            let texts = ["1 point", "2 points", "3 points"];
            for (count, (name, text)) in Guides::VANISHING.zip(names.into_iter().zip(texts)) {
                if button(ui, name, text, app.guides.vanishing == count, third) {
                    app.leave_guide(true);
                    app.guides.vanishing = count;
                }
            }
        });
    } else if app.guides.kind == GuideKind::Grid {
        ui.horizontal(|ui| {
            for (isometric, name, text) in [
                (false, "square grid", "Squares"),
                (true, "isometric grid", "Isometric"),
            ] {
                if button(ui, name, text, app.guides.isometric == isometric, half) {
                    app.guides.isometric = isometric;
                }
            }
        });
    }
    let snaps = app.guides.snaps();
    let wide = vec2(width, height);
    if button(ui, "guide snap", "Strokes follow the guide", snaps, wide) {
        app.guides.set_snap(!snaps);
    }
    let mut moves = false;
    ui.horizontal(|ui| {
        if button(ui, "move guide", "Move the guide", false, half) {
            app.move_guide();
            moves = true;
        }
        if button(ui, "reset guide", "Reset", false, half) {
            app.guides.reset(app.canvas);
        }
    });
    if app.guides.kind == GuideKind::Grid {
        let mut cell = app.guides.cell().log2();
        let range = Guides::CELL.start().log2()..=Guides::CELL.end().log2();
        // Resizing the canvas can have made it slightly less than whole.
        let response = swipeable_setting(ui, "Size", &mut cell, range, |v| {
            format!("{:.0} px", v.exp2())
        });
        rects.insert("grid size", response.rect);
        if response.changed() {
            app.guides.set_cell(cell.exp2().round());
        }
    }
    moves
}

/// Whether there is a guide that says something about what is painted now.
pub(crate) fn guides_tool(app: &App) -> bool {
    app.guides.is_on()
        && matches!(
            app.mode(),
            ToolMode::Paint | ToolMode::Erase | ToolMode::Smudge | ToolMode::Blur | ToolMode::Line
        )
}

/// Small, as it is there for as long as the guide is.
pub(crate) fn guide_bar(ui: &mut Ui, app: &mut App, rects: &mut Rects) {
    let height = look(ui).touch.max(32.0);
    let snaps = app.guides.snaps();
    let hint = "Whether strokes follow the guide";
    let response = toggle_button(ui, snaps, "Snap", vec2(64.0, height)).on_hover_text(hint);
    rects.insert("bar snap", response.rect);
    if response.clicked() {
        app.guides.set_snap(!snaps);
    }
    for (name, text) in [
        ("bar move guide", "Move guide"),
        ("bar guide off", "Guide off"),
    ] {
        let response = ui.add(egui::Button::new(text).min_size(vec2(92.0, height)));
        rects.insert(name, response.rect);
        if response.clicked() {
            if name == "bar guide off" {
                app.set_guide(GuideKind::Off);
            } else {
                app.move_guide();
            }
        }
    }
}

/// While it is being moved.
pub(crate) fn moving_guide(ui: &mut Ui, app: &mut App, rects: &mut Rects) {
    let hint = match app.guides.kind {
        GuideKind::Off => "",
        GuideKind::Ruler => "Drag the middle, or turn it by its ends",
        GuideKind::Circle => "Drag the middle, or the ends to change its shape",
        GuideKind::Rays => "Drag the point all lines lead to",
        GuideKind::Perspective if app.guides.vanishing == 1 => {
            "Drag the vanishing point, or tilt the horizon"
        }
        GuideKind::Perspective => "Drag the vanishing points, or the whole horizon",
        GuideKind::Grid => "Drag the corner, or turn it by the other end",
    };
    ui.vertical_centered(|ui| ui.label(RichText::new(hint).size(13.0)));
    ui.horizontal(|ui| {
        let size = vec2(90.0, 56.0);
        let mut button = |ui: &mut Ui, name, icon, word, on| {
            let response = labelled_icon(ui, icon, word, size, on, true);
            rects.insert(name, response.rect);
            response.clicked()
        };
        if button(ui, "bar reset guide", Icon::PutBack, "Reset", false) {
            app.guides.reset(app.canvas);
        }
        if button(ui, "abandon", Icon::Close, "Cancel", false) {
            app.act(Action::Abandon);
        }
        if button(ui, "confirm", Icon::Done, "Done", true) {
            app.act(Action::Confirm);
        }
    });
}
