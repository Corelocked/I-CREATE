//! Sliders for the colours of a layer. How they look and work is the same on desktop and tablet,
//! apart from the size.

use crate::icons::Icon;
use crate::ui::{ACCENT, RAISED, TEXT, labelled_icon, look, toggle_button};
use crate::{Action, App};
use core_engine::Adjustment;
use egui::{Align2, CornerRadius, FontId, Rect, Sense, Stroke, Ui, pos2, vec2};
use std::collections::HashMap;

type Rects = HashMap<&'static str, Rect>;

const GAP: f32 = 4.0;
const MOST_WIDTH: f32 = 640.0;
/// Around what is in the bar, with its outline.
const FRAME: f32 = 18.0;
/// On both sides, for the strip of the tablet and some air.
const STRIPS: f32 = 2.0 * 100.0;
/// Two sliders side by side.
const WIDE: f32 = 540.0;
/// Seven cells side by side.
const FLAT: f32 = 7.0 * 48.0 + 6.0 * GAP;
const CELL: f32 = 56.0;
/// How near to the middle a slider stops there, in points.
const SNAP: f32 = 3.0;

/// Colours that are being adjusted.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Adjusting {
    pub adjustment: Adjustment,
    /// To compare: show them as they were for now.
    pub original: bool,
    /// The one to be seen where there is only room for one.
    dial: Dial,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Dial {
    #[default]
    Hue,
    Saturation,
    Brightness,
    Contrast,
    Warmth,
}

impl Dial {
    const ALL: [Self; 5] = [
        Self::Hue,
        Self::Saturation,
        Self::Brightness,
        Self::Contrast,
        Self::Warmth,
    ];

    /// What the user sees, and what the slider and the button for it are called in tests.
    fn names(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Hue => ("Hue", "hue slider", "hue tab"),
            Self::Saturation => ("Saturation", "saturation slider", "saturation tab"),
            Self::Brightness => ("Brightness", "brightness slider", "brightness tab"),
            Self::Contrast => ("Contrast", "contrast slider", "contrast tab"),
            Self::Warmth => ("Warmth", "warmth slider", "warmth tab"),
        }
    }

    fn value(self, adjustment: &mut Adjustment) -> &mut f32 {
        match self {
            Self::Hue => &mut adjustment.hue,
            Self::Saturation => &mut adjustment.saturation,
            Self::Brightness => &mut adjustment.brightness,
            Self::Contrast => &mut adjustment.contrast,
            Self::Warmth => &mut adjustment.warmth,
        }
    }

    /// As far as it goes in both directions.
    fn most(self) -> f32 {
        if self == Self::Hue { 180.0 } else { 100.0 }
    }

    fn format(self, value: f32) -> String {
        let unit = if self == Self::Hue { "\u{b0}" } else { "" };
        if value == 0.0 {
            format!("0{unit}")
        } else {
            format!("{value:+.0}{unit}")
        }
    }
}

/// `width` is that of the screen, or of what an open panel leaves of it.
pub(crate) fn adjust_bar(ui: &mut Ui, app: &mut App, width: f32, rects: &mut Rects) {
    // Not there yet, or not any more.
    let Some(mut adjusting) = app.adjusting().copied() else {
        ui.label("One moment...");
        return;
    };
    let look = look(ui);
    let screen = ui.ctx().content_rect();
    let beside_panel = width < screen.width();
    let free = if look.tablet && !beside_panel {
        width - STRIPS
    } else {
        width - 2.0 * GAP
    };
    let room = (free.min(MOST_WIDTH) - FRAME).max(3.0 * 48.0 + 2.0 * GAP);
    let tall = screen.height() >= if look.tablet { 640.0 } else { 480.0 };
    ui.spacing_mut().item_spacing = vec2(GAP, 6.0);
    // Holding it down shows the original, so it has to be asked every time.
    adjusting.original = false;
    let mut answered = None;
    if room >= WIDE && tall {
        sliders(ui, &mut adjusting, room, rects);
        let size = vec2(cell(room, 4), CELL);
        row(ui, |ui| {
            compare(ui, &mut adjusting, size, rects);
            reset(ui, &mut adjusting, size, rects);
            answered = answer(ui, size, rects);
        });
    } else if room >= FLAT {
        let size = vec2(cell(room, 7), CELL);
        row(ui, |ui| {
            for dial in Dial::ALL {
                tab(ui, &mut adjusting, dial, size, rects);
            }
            answered = answer(ui, size, rects);
        });
        row(ui, |ui| {
            let left = room - 4.0 * (size.x + GAP);
            let dial = adjusting.dial;
            slider(ui, &mut adjusting.adjustment, dial, vec2(left, CELL), rects);
            switches(ui, &mut adjusting, size, rects);
            compare(ui, &mut adjusting, size, rects);
            reset(ui, &mut adjusting, size, rects);
        });
    } else {
        let size = vec2(cell(room, 3), 48.0);
        let button = vec2(size.x, CELL);
        for dials in Dial::ALL.chunks(3) {
            row(ui, |ui| {
                for &dial in dials {
                    tab(ui, &mut adjusting, dial, size, rects);
                }
            });
        }
        let dial = adjusting.dial;
        slider(ui, &mut adjusting.adjustment, dial, vec2(room, 48.0), rects);
        row(ui, |ui| {
            switches(ui, &mut adjusting, button, rects);
            compare(ui, &mut adjusting, button, rects);
        });
        row(ui, |ui| {
            reset(ui, &mut adjusting, button, rects);
            answered = answer(ui, button, rects);
        });
    }
    if let Some(shared) = app.adjusting_mut() {
        *shared = adjusting;
    }
    // After the last change is known.
    answered.into_iter().for_each(|action| app.act(action));
}

fn row(ui: &mut Ui, content: impl FnOnce(&mut Ui)) {
    ui.horizontal(content);
}

fn cell(room: f32, count: u32) -> f32 {
    ((room - GAP * (count - 1) as f32) / count as f32).floor()
}

/// All of them, and the switches where a sixth would be.
fn sliders(ui: &mut Ui, adjusting: &mut Adjusting, room: f32, rects: &mut Rects) {
    let height = look(ui).touch.max(38.0);
    let gap = 16.0;
    let half = ((room - gap) * 0.5).floor();
    for dials in [
        [Some(Dial::Hue), Some(Dial::Brightness)],
        [Some(Dial::Saturation), Some(Dial::Contrast)],
        [Some(Dial::Warmth), None],
    ] {
        row(ui, |ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for dial in dials.into_iter().flatten() {
                let size = vec2(half, height);
                slider(ui, &mut adjusting.adjustment, dial, size, rects);
            }
            if dials[1].is_none() {
                ui.spacing_mut().item_spacing.x = GAP;
                let size = vec2(cell(half, 2), height);
                let on = adjusting.adjustment.invert;
                let response = toggle_button(ui, on, "Invert", size);
                rects.insert("invert colours", response.rect);
                if response.clicked() {
                    invert(adjusting);
                }
                let on = is_grey(adjusting);
                let response = toggle_button(ui, on, "Black and white", size);
                rects.insert("black and white", response.rect);
                if response.clicked() {
                    turn_grey(adjusting);
                }
            }
        });
    }
}

fn invert(adjusting: &mut Adjusting) {
    adjusting.adjustment.invert = !adjusting.adjustment.invert;
}

fn is_grey(adjusting: &Adjusting) -> bool {
    adjusting.adjustment.saturation <= -100.0
}

/// No more than a quick way to the end of a slider.
fn turn_grey(adjusting: &mut Adjusting) {
    adjusting.adjustment.saturation = if is_grey(adjusting) { 0.0 } else { -100.0 };
}

/// The same with pictures, which take less room.
fn switches(ui: &mut Ui, adjusting: &mut Adjusting, size: egui::Vec2, rects: &mut Rects) {
    let on = adjusting.adjustment.invert;
    let response = labelled_icon(ui, Icon::Invert, "Invert", size, on, true);
    rects.insert("invert colours", response.rect);
    if response.clicked() {
        invert(adjusting);
    }
    let on = is_grey(adjusting);
    let response = labelled_icon(ui, Icon::BlackWhite, "Grey", size, on, true);
    rects.insert("black and white", response.rect);
    if response.clicked() {
        turn_grey(adjusting);
    }
}

fn compare(ui: &mut Ui, adjusting: &mut Adjusting, size: egui::Vec2, rects: &mut Rects) {
    let response = labelled_icon(ui, Icon::Shown, "Hold: before", size, false, true)
        .on_hover_text("Shows the colours as they were for as long as you hold it");
    rects.insert("compare", response.rect);
    adjusting.original = response.is_pointer_button_down_on();
}

fn reset(ui: &mut Ui, adjusting: &mut Adjusting, size: egui::Vec2, rects: &mut Rects) {
    let any = !adjusting.adjustment.is_neutral();
    let response = labelled_icon(ui, Icon::PutBack, "Reset", size, false, any);
    rects.insert("reset colours", response.rect);
    if response.clicked() {
        adjusting.adjustment = Adjustment::default();
    }
}

/// The same names as when something is moved.
fn answer(ui: &mut Ui, size: egui::Vec2, rects: &mut Rects) -> Option<Action> {
    let mut answered = None;
    for (name, icon, word, on, action) in [
        ("abandon", Icon::Close, "Cancel", false, Action::Abandon),
        ("confirm", Icon::Done, "Done", true, Action::Confirm),
    ] {
        let response = labelled_icon(ui, icon, word, size, on, true);
        rects.insert(name, response.rect);
        if response.clicked() {
            answered = Some(action);
        }
    }
    answered
}

/// Chooses which slider to show, and says where all of them are.
fn tab(ui: &mut Ui, adjusting: &mut Adjusting, dial: Dial, size: egui::Vec2, rects: &mut Rects) {
    let (word, _, name) = dial.names();
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    rects.insert(name, rect);
    if response.clicked() {
        adjusting.dial = dial;
    }
    let value = *dial.value(&mut adjusting.adjustment);
    let on = adjusting.dial == dial;
    let (fill, stroke) = if on {
        (ACCENT.gamma_multiply(0.38), ACCENT)
    } else {
        (RAISED.gamma_multiply(0.55), RAISED)
    };
    let painter = ui.painter();
    painter.rect(
        rect,
        CornerRadius::same(8),
        fill,
        Stroke::new(1.0, stroke),
        egui::StrokeKind::Inside,
    );
    let middle = rect.center();
    let text = |y: f32, text: String, size: f32, color| {
        let font = FontId::proportional(size);
        painter.text(pos2(middle.x, y), Align2::CENTER_CENTER, text, font, color);
    };
    text(middle.y - 9.0, word.into(), 10.5, TEXT);
    let color = if value == 0.0 {
        TEXT.gamma_multiply(0.5)
    } else {
        TEXT
    };
    text(middle.y + 9.0, dial.format(value), 13.0, color);
}

/// Neutral in the middle. All of `size` can be dragged.
fn slider(
    ui: &mut Ui,
    adjustment: &mut Adjustment,
    dial: Dial,
    size: egui::Vec2,
    rects: &mut Rects,
) {
    let knob = if look(ui).tablet { 9.0 } else { 7.0 };
    let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let (word, name, _) = dial.names();
    rects.insert(name, rect);
    let track = rect.x_range().shrink(knob + 1.0);
    let most = dial.most();
    let value = dial.value(adjustment);
    let pressed = response.is_pointer_button_down_on();
    // It may be up again before this is asked the first time.
    if (pressed || response.clicked() || response.drag_stopped())
        && let Some(pos) = response.interact_pointer_pos()
    {
        *value = if (pos.x - track.center()).abs() < SNAP {
            0.0
        } else {
            egui::remap_clamp(pos.x, track, -most..=most).round()
        };
    }

    let painter = ui.painter();
    let top = rect.center().y - 10.0;
    let font = FontId::proportional(13.0);
    let start = pos2(track.min, top);
    painter.text(start, Align2::LEFT_CENTER, word, font.clone(), TEXT);
    let end = pos2(track.max, top);
    let text = dial.format(*value);
    painter.text(end, Align2::RIGHT_CENTER, text, font, TEXT);
    let y = rect.center().y + 10.0;
    let line = |from: f32, to: f32, color| {
        let line = Rect::from_x_y_ranges(from.min(to)..=from.max(to), y - 2.5..=y + 2.5);
        painter.rect_filled(line, CornerRadius::same(2), color);
    };
    let x = egui::remap(*value, -most..=most, track);
    line(track.min, track.max, RAISED);
    line(track.center(), x, ACCENT);
    let mark = [-6.0, 6.0].map(|d| pos2(track.center(), y + d));
    painter.line_segment(mark, Stroke::new(1.5, TEXT.gamma_multiply(0.5)));
    let color = if pressed { ACCENT } else { TEXT };
    painter.circle_filled(pos2(x, y), knob, color);
}
