//! What makes a brush more than one tip with one colour: the brush inside of it, and wet paint.

use super::{Maker, Picture, Rects, TEXT, fill, heading, tile};
use crate::ui::{look, percent, swipeable_setting, toggle_button};
use crate::{App, OwnBrush};
use brush_engine::{Brush, DualMode, Follow, Second};
use egui::{RichText, Ui, vec2};
use std::ops::RangeInclusive;
use std::sync::Arc;

const MODES: [(DualMode, &str, &str, &str); 5] = [
    (
        DualMode::Multiply,
        "Both",
        "second both",
        "Paints where both brushes do.",
    ),
    (
        DualMode::Darken,
        "Weaker",
        "second weaker",
        "Paints as much as the weaker one of the two.",
    ),
    (
        DualMode::Subtract,
        "Cut out",
        "second cut",
        "The second brush leaves holes.",
    ),
    (
        DualMode::Overlay,
        "Contrast",
        "second contrast",
        "Solid paint stays, soft edges get the pattern.",
    ),
    (
        DualMode::Burn,
        "Grainy",
        "second grainy",
        "Only where both paint a lot, with hard edges.",
    ),
];

/// Several settings have the same label as one of the first brush, but another name.
fn setting(
    ui: &mut Ui,
    rects: &mut Rects,
    (label, name): (&str, &'static str),
    value: &mut f32,
    range: RangeInclusive<f32>,
    format: impl Fn(f32) -> String,
) -> bool {
    let response = ui.push_id(name, |ui| {
        swipeable_setting(ui, label, value, range, format)
    });
    rects.insert(name, response.inner.rect);
    response.inner.changed()
}

impl Maker {
    pub(super) fn second(&mut self, ui: &mut Ui, app: &mut App, rects: &mut Rects) {
        let brush = app.shelf.brush_mut();
        let touch = look(ui).touch;
        ui.horizontal(|ui| {
            let is_on = brush.second.is_some();
            for (on, text, name) in [(false, "Off", "second off"), (true, "On", "second on")] {
                let response = toggle_button(ui, is_on == on, text, vec2(64.0, touch));
                rects.insert(name, response.rect);
                if response.clicked() && is_on != on {
                    // Both start with something that can be seen at once.
                    brush.second = on.then(|| Second {
                        tip: (self.tips.samples.iter())
                            .find(|picture| picture.name == "Splatter")
                            .map(|picture| picture.image.clone()),
                        size: 0.8,
                        ..Second::default()
                    });
                }
            }
        });
        let Some(second) = &mut brush.second else {
            ui.label("A second brush inside of this one gives its strokes texture.");
            return;
        };
        let samples = &self.tips.samples;
        let is_sample = |tip: &Arc<_>| samples.iter().position(|picture| picture.image == *tip);
        let chosen = second.tip.as_ref().and_then(is_sample).or_else(|| {
            let own = self.second_tips.find(ui.ctx(), second.tip.as_ref());
            own.map(|index| index + samples.len())
        });
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            let (rect, clicked) = tile(ui, "Round", second.tip.is_none());
            ui.painter()
                .circle_filled(rect.center(), rect.width() * 0.36, TEXT);
            rects.insert("second Round", rect);
            if clicked {
                second.tip = None;
            }
            let own = self.second_tips.own.iter();
            for (index, picture) in self.tips.samples.iter().chain(own).enumerate() {
                let (rect, clicked) = tile(ui, picture.name, chosen == Some(index));
                fill(ui.painter(), rect, &picture.texture, 0, TEXT);
                rects.insert(second_name(picture), rect);
                if clicked {
                    second.tip = Some(picture.image.clone());
                }
            }
        });
        let button = egui::Button::new("Swap tips").min_size(vec2(0.0, touch));
        let hint = "The tips of the two brushes change places. \
            This way, the second one can have a picture of yours, too";
        let response = ui.add(button).on_hover_text(hint);
        rects.insert("swap tips", response.rect);
        if response.clicked() {
            std::mem::swap(&mut brush.tip, &mut second.tip);
            std::mem::swap(&mut brush.hardness, &mut second.hardness);
            brush.missing_tip = None;
        }
        ui.separator();
        modes(ui, second, rects);
        settings(ui, second, rects);
    }
}

/// Not the same as in the tab of the first tip.
fn second_name(picture: &Picture) -> &'static str {
    match picture.name {
        "Chalk" => "second Chalk",
        "Leaf" => "second Leaf",
        "Splatter" => "second Splatter",
        _ => "second other",
    }
}

fn modes(ui: &mut Ui, second: &mut Second, rects: &mut Rects) {
    let touch = look(ui).touch;
    ui.horizontal_wrapped(|ui| {
        for (mode, text, name, hint) in MODES {
            let size = vec2(0.0, touch);
            let response = toggle_button(ui, second.mode == mode, text, size).on_hover_text(hint);
            rects.insert(name, response.rect);
            if response.clicked() {
                second.mode = mode;
            }
        }
    });
    let hint = MODES.iter().find(|(mode, ..)| *mode == second.mode);
    let hint = hint.map_or("", |(.., hint)| hint);
    ui.label(RichText::new(hint).size(12.0).color(super::DIM));
}

/// Those that matter most, which are also in the panels.
fn main_settings(ui: &mut Ui, second: &mut Second, rects: &mut Rects) {
    let mut size = second.size.ln();
    // More than what can be reached here only comes from other apps.
    let sizes = 0.05f32.ln()..=3.0f32.ln();
    let compared = |v: f32| percent(v.exp());
    if setting(
        ui,
        rects,
        ("Size", "second size"),
        &mut size,
        sizes,
        compared,
    ) {
        second.size = size.exp();
    }
    let value = &mut second.spacing;
    let name = ("Spacing", "second spacing");
    setting(ui, rects, name, value, 0.01..=2.0, percent);
    let value = &mut second.scatter;
    let name = ("Scatter", "second scatter");
    setting(ui, rects, name, value, 0.0..=3.0, percent);
}

fn settings(ui: &mut Ui, second: &mut Second, rects: &mut Rects) {
    let share = 0.0..=1.0;
    main_settings(ui, second, rects);
    let mut count = second.count as f32;
    let most = Brush::MAX_COUNT as f32;
    let whole = |v: f32| format!("{v:.0}");
    let name = ("Dabs at once", "second count");
    if setting(ui, rects, name, &mut count, 1.0..=most, whole) {
        second.count = count.round() as u32;
    }
    if second.tip.is_none() {
        let name = ("Hardness", "second hardness");
        let value = &mut second.hardness;
        setting(ui, rects, name, value, share.clone(), percent);
    }
    let name = ("Roundness", "second roundness");
    setting(ui, rects, name, &mut second.roundness, 0.05..=1.0, percent);
    let mut degrees = second.angle.to_degrees();
    let turned = |v: f32| format!("{v:.0}\u{b0}");
    let name = ("Angle", "second angle");
    if setting(ui, rects, name, &mut degrees, -180.0..=180.0, turned) {
        second.angle = degrees.to_radians();
    }
    let touch = look(ui).touch;
    ui.label("It turns");
    ui.horizontal_wrapped(|ui| {
        for (follow, text, name) in [
            (Follow::Nothing, "Never", "second never"),
            (Follow::Stroke, "Along the stroke", "second along"),
            (Follow::Pen, "With the pen", "second pen"),
        ] {
            let response = toggle_button(ui, second.follow == follow, text, vec2(0.0, touch));
            rects.insert(name, response.rect);
            if response.clicked() {
                second.follow = follow;
            }
        }
    });
    heading(ui, "At random");
    for (name, value) in [
        (("Smaller", "second smaller"), &mut second.size_jitter),
        (("Turned", "second turned"), &mut second.angle_jitter),
        (("Left out", "second left out"), &mut second.count_jitter),
    ] {
        setting(ui, rects, name, value, share.clone(), percent);
    }
    ui.horizontal(|ui| {
        for (on, text, name) in [
            (&mut second.flip_x, "Sideways", "second sideways"),
            (&mut second.flip_y, "Upside down", "second upside down"),
        ] {
            let response = toggle_button(ui, *on, text, vec2(0.0, touch));
            rects.insert(name, response.rect);
            *on ^= response.clicked();
        }
    });
}

pub(super) fn wet_paint(ui: &mut Ui, brush: &mut Brush, rects: &mut Rects) {
    heading(ui, "Wet paint");
    let share = 0.0..=1.0;
    let value = &mut brush.mixing;
    let name = ("Mixing", "Mixing");
    setting(ui, rects, name, value, share.clone(), percent);
    // Without mixing this still thins out the stroke.
    let sooner = |v: f32| match (v * 100.0).round() {
        0.0 => "never".into(),
        v => format!("{v:.0}%"),
    };
    let name = ("Runs dry", "Runs dry");
    let value = &mut brush.drying;
    setting(ui, rects, name, value, share.clone(), sooner);
    let name = ("Wet edges", "Wet edges");
    setting(ui, rects, name, &mut brush.wet_edges, share, percent);
}

/// What the panels show of it, for the brush whose settings they list.
pub(crate) fn panel_settings(ui: &mut Ui, app: &mut App, rects: &mut Rects) {
    let tool = app.mode().chosen_brush();
    let brush = app.listed_brush_mut();
    match tool {
        None => page_settings(ui, brush, rects),
        // It leaves no paint that could be wet.
        Some(OwnBrush::Eraser) => second_settings(ui, brush, rects),
        Some(_) => {}
    }
}

/// The same where all brushes are shown.
pub(crate) fn page_settings(ui: &mut Ui, brush: &mut Brush, rects: &mut Rects) {
    wet_paint(ui, brush, rects);
    second_settings(ui, brush, rects);
}

fn second_settings(ui: &mut Ui, brush: &mut Brush, rects: &mut Rects) {
    if let Some(second) = &mut brush.second {
        heading(ui, "Second brush");
        main_settings(ui, second, rects);
    }
}
