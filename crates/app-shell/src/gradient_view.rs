//! The bar of the gradient tool, and the panel for its colours. The same on desktop and tablet,
//! apart from the size.

use crate::gradients::{self, GradientChoice, READY};
use crate::icons::{self, Icon};
use crate::tool_view::cell;
use crate::ui::{
    ACCENT, RAISED, TEXT, color_area, labelled_icon, look, percent, remove_button, swatch,
    swipeable_setting, toggle_button,
};
use crate::{Action, App};
use brush_io::{SavedGradient, SavedStop};
use core_engine::{Gradient, GradientKind, GradientStop, Hsv};
use egui::{
    Align2, Color32, CornerRadius, FontId, Painter, Pos2, Rect, RichText, Sense, Stroke,
    StrokeKind, Ui, pos2, vec2,
};
use std::collections::HashMap;

type Rects = HashMap<&'static str, Rect>;

const GAP: f32 = 4.0;
/// Everything beside each other, with a slider that is not too short.
const ONE_ROW: f32 = 700.0;
const SLIDER: f32 = 170.0;
const MAX_NAME: usize = 40;
/// How far the pointer has to go before a colour on the bar moves, in points.
const SLOP: f32 = 4.0;

const KINDS: [(GradientKind, &str, Icon, &str); 4] = [
    (
        GradientKind::Straight,
        "gradient straight",
        Icon::Gradient,
        "Straight",
    ),
    (
        GradientKind::Round,
        "gradient round",
        Icon::RoundGradient,
        "Round",
    ),
    (
        GradientKind::Mirrored,
        "gradient mirrored",
        Icon::MirroredGradient,
        "Mirrored",
    ),
    (
        GradientKind::Around,
        "gradient around",
        Icon::AroundGradient,
        "Around",
    ),
];

/// `room` is what there is for all that is in the bar.
pub(crate) fn gradient_bar(ui: &mut Ui, app: &mut App, room: f32, rects: &mut Rects) {
    ui.spacing_mut().item_spacing = vec2(GAP, 6.0);
    if room >= ONE_ROW {
        let size = vec2(60.0, 56.0);
        ui.horizontal(|ui| {
            looks(ui, app, size, rects);
            strength(ui, app, vec2(SLIDER, size.y), rects);
            answer(ui, app, size, rects);
        });
    } else {
        let size = cell(room, 6.0);
        ui.horizontal(|ui| looks(ui, app, size, rects));
        ui.horizontal(|ui| {
            let wide = vec2(size.x * 4.0 + GAP * 3.0, size.y);
            strength(ui, app, wide, rects);
            answer(ui, app, size, rects);
        });
    }
}

/// Its kind and its colours.
fn looks(ui: &mut Ui, app: &mut App, size: egui::Vec2, rects: &mut Rects) {
    let current = gradients::kind(&app.shelf.gradients);
    for (kind, name, icon, word) in KINDS {
        let response = labelled_icon(ui, icon, word, size, kind == current, true);
        rects.insert(name, response.rect);
        if response.clicked() {
            gradients::set_kind(&mut app.shelf.gradients, kind);
        }
    }
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    rects.insert("gradient colours", rect);
    if response.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(10), RAISED);
    }
    let strip = Rect::from_center_size(
        pos2(rect.center().x, rect.top() + 20.0),
        vec2(size.x - 12.0, 24.0),
    );
    let chosen = gradients::choice(&app.shelf.gradients);
    paint_strip(ui.painter(), strip, &app.gradient_stops(chosen));
    ui.painter().text(
        pos2(rect.center().x, rect.bottom() - 11.0),
        Align2::CENTER_CENTER,
        "Colours",
        FontId::proportional(10.5),
        TEXT,
    );
    if response.clicked() {
        app.asks_for_gradient = true;
    }
    let reversed = app.shelf.gradients.reversed;
    let response = labelled_icon(ui, Icon::Swap, "Reverse", size, reversed, true);
    rects.insert("gradient reverse", response.rect);
    if response.clicked() {
        app.shelf.gradients.reversed = !reversed;
    }
}

fn strength(ui: &mut Ui, app: &mut App, size: egui::Vec2, rects: &mut Rects) {
    let knob = if look(ui).tablet { 9.0 } else { 7.0 };
    let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
    rects.insert("gradient strength", rect);
    let value = &mut app.shelf.gradients.strength;
    let track = rect.x_range().shrink(knob + 3.0);
    let pressed = response.is_pointer_button_down_on();
    // It may be up again before this is asked the first time.
    if (pressed || response.clicked())
        && let Some(pos) = response.interact_pointer_pos()
    {
        *value = (egui::remap_clamp(pos.x, track, 0.01..=1.0) * 100.0).round() / 100.0;
    }
    let painter = ui.painter();
    let (top, y) = (rect.center().y - 11.0, rect.center().y + 10.0);
    let font = FontId::proportional(13.0);
    let start = pos2(track.min, top);
    painter.text(start, Align2::LEFT_CENTER, "Strength", font.clone(), TEXT);
    let end = pos2(track.max, top);
    painter.text(end, Align2::RIGHT_CENTER, percent(*value), font, TEXT);
    let x = egui::remap(*value, 0.01..=1.0, track);
    for (end, color) in [(track.max, RAISED), (x, ACCENT)] {
        let line = Rect::from_x_y_ranges(track.min..=end, y - 2.5..=y + 2.5);
        painter.rect_filled(line, CornerRadius::same(2), color);
    }
    let color = if pressed { ACCENT } else { TEXT };
    painter.circle_filled(pos2(x, y), knob, color);
}

/// The same names as when something is moved. Until there is anything to answer, what to do.
fn answer(ui: &mut Ui, app: &mut App, size: egui::Vec2, rects: &mut Rects) {
    if app.gradient().is_none() {
        let both = vec2(size.x * 2.0 + GAP, size.y);
        let (rect, _) = ui.allocate_exact_size(both, Sense::hover());
        let text = ui.painter().layout(
            "Drag across the canvas".into(),
            FontId::proportional(13.0),
            TEXT,
            both.x - 8.0,
        );
        let at = rect.center() - text.size() * 0.5;
        ui.painter().galley(at, text, TEXT);
        return;
    }
    for (name, icon, word, on, action) in [
        ("abandon", Icon::Close, "Cancel", false, Action::Abandon),
        ("confirm", Icon::Done, "Done", true, Action::Confirm),
    ] {
        let response = labelled_icon(ui, icon, word, size, on, true);
        rects.insert(name, response.rect);
        if response.clicked() {
            app.act(action);
        }
    }
}

/// On a chequered ground, as they can be transparent.
fn paint_strip(painter: &Painter, rect: Rect, stops: &[GradientStop]) {
    let side = 6.0;
    painter.rect_filled(rect, 0.0, Color32::from_gray(225));
    let (columns, rows) = (
        (rect.width() / side).ceil() as u32,
        (rect.height() / side).ceil() as u32,
    );
    for (column, row) in (0..columns).flat_map(|c| (0..rows).map(move |r| (c, r))) {
        if (column + row) % 2 == 1 {
            let at = rect.min + vec2(column as f32, row as f32) * side;
            let check = Rect::from_min_size(at, vec2(side, side)).intersect(rect);
            painter.rect_filled(check, 0.0, Color32::from_gray(175));
        }
    }
    let mut mesh = egui::Mesh::default();
    let count = 64;
    for i in 0..=count {
        let t = i as f32 / count as f32;
        let [r, g, b, a] = Gradient::color_at(stops, t).map(|v| (v * 255.0).round() as u8);
        let color = Color32::from_rgba_premultiplied(r, g, b, a);
        let x = egui::lerp(rect.x_range(), t);
        mesh.colored_vertex(pos2(x, rect.top()), color);
        mesh.colored_vertex(pos2(x, rect.bottom()), color);
        if i > 0 {
            let at = 2 * i;
            mesh.add_triangle(at - 2, at - 1, at);
            mesh.add_triangle(at - 1, at, at + 1);
        }
    }
    painter.add(mesh);
    let line = Stroke::new(1.0, Color32::from_gray(110));
    painter.rect_stroke(rect, 0.0, line, StrokeKind::Outside);
}

/// Everything about the colours. It is higher than most screens, so it belongs in a list.
pub(crate) fn gradient_panel(ui: &mut Ui, app: &mut App, rects: &mut Rects) {
    let look = look(ui);
    let height = look.touch.max(32.0);
    let half = vec2(((look.list - 8.0) * 0.5).floor(), height);
    let chosen = gradients::choice(&app.shelf.gradients);
    match chosen {
        GradientChoice::Own(i) => own(ui, app, i, rects),
        GradientChoice::TwoColors => second_color(ui, app, half, rects),
        _ => {}
    }
    let is_own = matches!(chosen, GradientChoice::Own(_));
    let mut removed = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let (text, width) = if is_own {
            ("Copy", half.x)
        } else {
            ("Make my own from this", look.list)
        };
        let response = ui.add(egui::Button::new(text).min_size(vec2(width, height)));
        rects.insert("copy gradient", response.rect);
        if response.clicked() {
            let color = app.color();
            gradients::copy_chosen(&mut app.shelf.gradients, color);
        }
        if let GradientChoice::Own(i) = chosen {
            ui.spacing_mut().interact_size = half;
            let (response, confirmed) = remove_button(ui, ("gradient", i));
            rects.insert("remove gradient", response.rect);
            removed = confirmed.then_some(i);
        }
    });
    ui.separator();
    choices(ui, app, rects);
    if let Some(i) = removed {
        let saved = &mut app.shelf.gradients;
        gradients::choose(saved, GradientChoice::Fading);
        saved.own.remove(i);
    }
}

fn choices(ui: &mut Ui, app: &mut App, rects: &mut Rects) {
    row(ui, app, GradientChoice::Fading, "Fading", rects);
    row(ui, app, GradientChoice::TwoColors, "Two colours", rects);
    row(ui, app, GradientChoice::BlackWhite, "Black, white", rects);
    if !app.shelf.gradients.own.is_empty() {
        ui.label(RichText::new("My gradients").strong());
        for i in 0..app.shelf.gradients.own.len() {
            let name = app.shelf.gradients.own[i].name.clone();
            row(ui, app, GradientChoice::Own(i), &name, rects);
        }
    }
    ui.label(RichText::new("Ready-made").strong());
    for (i, (name, ..)) in READY.iter().enumerate() {
        row(ui, app, GradientChoice::Ready(i), name, rects);
    }
}

fn row(ui: &mut Ui, app: &mut App, choice: GradientChoice, word: &str, rects: &mut Rects) {
    let look = look(ui);
    let size = vec2(look.list, look.entry);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let name = match choice {
        GradientChoice::Fading => "gradient fading",
        GradientChoice::TwoColors => "gradient two",
        GradientChoice::BlackWhite => "gradient black",
        GradientChoice::Ready(i) => READY[i].1,
        GradientChoice::Own(_) => "gradient own",
    };
    rects.insert(name, rect);
    if response.clicked() {
        gradients::choose(&mut app.shelf.gradients, choice);
    }
    if !ui.is_rect_visible(rect) {
        return;
    }
    let on = gradients::choice(&app.shelf.gradients) == choice;
    let painter = ui.painter();
    if on || response.hovered() {
        let fill = if on {
            ACCENT.gamma_multiply(0.28)
        } else {
            RAISED
        };
        painter.rect_filled(rect, CornerRadius::same(8), fill);
    }
    let strip = rect.with_min_x(rect.left() + rect.width() * 0.45);
    let strip = strip.shrink2(vec2(8.0, 7.0));
    paint_strip(painter, strip, &app.gradient_stops(choice));
    let text = crate::brush_view::shortened(word, 14.0, strip.left() - rect.left() - 18.0);
    let text = painter.layout_job(text);
    let at = pos2(rect.left() + 10.0, rect.center().y - text.size().y * 0.5);
    painter.galley(at, text, TEXT);
}

fn second_color(ui: &mut Ui, app: &mut App, half: egui::Vec2, rects: &mut Rects) {
    ui.horizontal(|ui| {
        ui.label("From");
        swatch(ui, app.color(), vec2(40.0, 28.0), false);
        ui.label("to");
        swatch(ui, app.shelf.gradients.second, vec2(40.0, 28.0), false);
    });
    let mut second = app.shelf.gradients.second;
    if color_editor(ui, &mut second) {
        app.shelf.gradients.second = second;
    }
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let response = ui.add(egui::Button::new("Use my colour").min_size(half));
        rects.insert("second colour", response.rect);
        if response.clicked() {
            app.shelf.gradients.second = app.color();
        }
        let response = ui
            .add(egui::Button::new("Swap both").min_size(half))
            .on_hover_text("Paint with the second colour, and the other way round");
        rects.insert("swap colours", response.rect);
        if response.clicked() {
            let (first, second) = (app.color(), app.shelf.gradients.second);
            app.set_rgb(second);
            app.shelf.gradients.second = first;
        }
    });
}

/// Returns whether it was changed.
fn color_editor(ui: &mut Ui, color: &mut [f32; 3]) -> bool {
    // Greys have no hue of their own, so the last one stays.
    let id = egui::Id::unique("gradient hue");
    let last = ui.data(|d| d.get_temp::<Hsv>(id));
    let before = Hsv::from_rgb(
        *color,
        last.unwrap_or(Hsv {
            h: 0.0,
            s: 0.0,
            v: 0.0,
        }),
    );
    // Rounding would let it wander off otherwise.
    let before = last.filter(|l| l.to_rgb() == *color).unwrap_or(before);
    let look = look(ui);
    // Room beside and below it, or a finger could not scroll past it.
    let beside = if look.tablet { 48.0 } else { 0.0 };
    let most = ui.ctx().content_rect().height() * 0.28;
    let size = vec2(look.list - beside, look.shades.min(most));
    let after = color_area(ui, before, size);
    ui.data_mut(|d| d.insert_temp(id, after));
    if after != before {
        *color = after.to_rgb();
    }
    after != before
}

/// Which of its colours is being changed.
#[derive(Clone, Copy, Default)]
struct Chosen {
    gradient: usize,
    stop: usize,
    /// It is held right now.
    held: bool,
}

/// Change one of the user's own.
fn own(ui: &mut Ui, app: &mut App, index: usize, rects: &mut Rects) {
    let look = look(ui);
    let paints_with = app.color();
    let gradient = &mut app.shelf.gradients.own[index];
    let field = egui::TextEdit::singleline(&mut gradient.name)
        .id(egui::Id::unique(("gradient name", index)))
        .char_limit(MAX_NAME)
        .desired_width(look.list)
        .margin(look.field_margin.unwrap_or(vec2(8.0, 6.0)));
    let response = ui.add(field);
    rects.insert("gradient name", response.rect);
    if !response.has_focus() && gradient.name.trim().is_empty() {
        gradient.name = "My gradient".into();
    }

    let id = egui::Id::unique("gradient stop");
    let mut chosen: Chosen = ui.data(|d| d.get_temp(id)).unwrap_or_default();
    if chosen.gradient != index || chosen.stop >= gradient.stops.len() {
        chosen = Chosen {
            gradient: index,
            ..Chosen::default()
        };
    }
    stops_bar(ui, gradient, &mut chosen, rects);
    let count = gradient.stops.len();
    let hint = if count < Gradient::MOST_STOPS {
        "Tap the bar to add a colour, drag one to move it"
    } else {
        "Drag a colour to move it"
    };
    ui.label(RichText::new(hint).size(12.5));

    let stop = &mut gradient.stops[chosen.stop];
    color_editor(ui, &mut stop.color);
    let response = swipeable_setting(ui, "Strength", &mut stop.strength, 0.0..=1.0, percent);
    rects.insert("stop strength", response.rect);
    let height = look.touch.max(32.0);
    let half = vec2(((look.list - 8.0) * 0.5).floor(), height);
    let mut removes = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.spacing_mut().button_padding.x = 4.0;
        let response = toggle_button(ui, false, "Use my colour", half);
        rects.insert("stop colour", response.rect);
        if response.clicked() {
            stop.color = paints_with;
        }
        ui.add_enabled_ui(count > 2, |ui| {
            let response = toggle_button(ui, false, "Take it out", half);
            rects.insert("remove stop", response.rect);
            removes = response.clicked();
        });
    });
    if removes {
        gradient.stops.remove(chosen.stop);
        chosen.stop = chosen.stop.min(count - 2);
    }
    ui.data_mut(|d| d.insert_temp(id, chosen));
}

/// The colours where they are, to be moved.
fn stops_bar(ui: &mut Ui, gradient: &mut SavedGradient, chosen: &mut Chosen, rects: &mut Rects) {
    let look = look(ui);
    let (strip_h, knob) = if look.tablet {
        (36.0, 13.0)
    } else {
        (28.0, 9.0)
    };
    // Beside it a finger can scroll.
    let beside = if look.tablet { 48.0 } else { 0.0 };
    let size = vec2(look.list - beside, strip_h + 2.0 * knob + 10.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
    rects.insert("gradient stops", rect);
    let strip = rect
        .with_max_y(rect.top() + strip_h)
        .shrink2(vec2(knob + 1.0, 1.0));
    let y = strip.bottom() + knob + 6.0;
    let place = |at: f32| egui::lerp(strip.x_range(), at);

    let down = response.is_pointer_button_down_on();
    // It may be up again before this is asked the first time.
    if (down || response.clicked())
        && let Some(pos) = response.interact_pointer_pos()
    {
        let origin = ui.input(|i| i.pointer.press_origin()).unwrap_or(pos);
        if !chosen.held {
            chosen.stop = press(gradient, origin, strip, knob * 1.6);
            chosen.held = true;
        }
        if (pos.x - origin.x).abs() > SLOP {
            move_stop(gradient, chosen.stop, part_of(strip, pos));
        }
    }
    chosen.held &= down;

    let stops: Vec<_> = gradient.stops.iter().map(as_stop).collect();
    let painter = ui.painter();
    paint_strip(painter, strip, &stops);
    for (i, stop) in stops.iter().enumerate() {
        let (x, on) = (place(stop.at), i == chosen.stop);
        let line = Stroke::new(2.0, if on { ACCENT } else { TEXT });
        painter.vline(x, strip.bottom()..=y - knob, line);
        let color = crate::ui::color32(stop.color);
        painter.circle(pos2(x, y), knob - 2.0, color, line);
        if on {
            let tip = Rect::from_center_size(pos2(x, strip.top() - 1.0), vec2(8.0, 8.0));
            icons::paint(painter, tip, Icon::Down, ACCENT);
        }
    }
}

fn as_stop(stop: &SavedStop) -> GradientStop {
    GradientStop {
        at: stop.at,
        color: stop.color,
        strength: stop.strength,
    }
}

fn part_of(strip: Rect, pos: Pos2) -> f32 {
    egui::remap_clamp(pos.x, strip.x_range(), 0.0..=1.0)
}

/// The colour that is there, or a new one that changes nothing yet.
fn press(gradient: &mut SavedGradient, pos: Pos2, strip: Rect, reach: f32) -> usize {
    let at = part_of(strip, pos);
    let far = |stop: &SavedStop| (egui::lerp(strip.x_range(), stop.at) - pos.x).abs();
    let stops = &mut gradient.stops;
    let nearest = (0..stops.len()).min_by(|&a, &b| far(&stops[a]).total_cmp(&far(&stops[b])));
    let nearest = nearest.unwrap_or(0);
    if far(&stops[nearest]) < reach || stops.len() >= Gradient::MOST_STOPS {
        return nearest;
    }
    let known: Vec<_> = stops.iter().map(as_stop).collect();
    let [r, g, b, strength] = Gradient::color_at(&known, at);
    // Where nothing can be seen there is no colour either.
    let color = if strength > 0.0 {
        [r, g, b].map(|v| (v / strength).min(1.0))
    } else {
        stops[nearest].color
    };
    let index = stops.partition_point(|stop| stop.at <= at);
    stops.insert(
        index,
        SavedStop {
            at,
            color,
            strength,
        },
    );
    index
}

/// Never past the ones beside it.
fn move_stop(gradient: &mut SavedGradient, index: usize, at: f32) {
    let stops = &mut gradient.stops;
    let least = index.checked_sub(1).map_or(0.0, |i| stops[i].at);
    let most = stops.get(index + 1).map_or(1.0, |stop| stop.at);
    stops[index].at = at.clamp(least, most);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gradient() -> SavedGradient {
        let stop = |at, color, strength| SavedStop {
            at,
            color,
            strength,
        };
        SavedGradient {
            name: "Test".into(),
            stops: vec![
                stop(0.0, [1.0, 0.0, 0.0], 1.0),
                stop(1.0, [0.0, 0.0, 1.0], 0.0),
            ],
        }
    }

    #[test]
    fn a_new_colour_changes_nothing_until_it_moves() {
        let strip = Rect::from_min_size(pos2(10.0, 0.0), vec2(200.0, 20.0));
        let mut changed = gradient();
        let index = press(&mut changed, pos2(110.0, 5.0), strip, 12.0);
        assert_eq!((index, changed.stops.len()), (1, 3));
        assert_eq!(changed.stops[1].color, [1.0, 0.0, 0.0], "only fainter");
        let as_stops = |g: &SavedGradient| g.stops.iter().map(as_stop).collect::<Vec<_>>();
        let (old, new) = (as_stops(&gradient()), as_stops(&changed));
        for i in 0..=20 {
            let t = i as f32 / 20.0;
            let (a, b) = (Gradient::color_at(&old, t), Gradient::color_at(&new, t));
            assert!(a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-3), "{t}");
        }
        // Near one it is that one.
        assert_eq!(press(&mut changed, pos2(115.0, 5.0), strip, 12.0), 1);
        for (to, want) in [(-1.0, 0.0), (0.3, 0.3), (7.0, 1.0)] {
            move_stop(&mut changed, 1, to);
            assert_eq!(changed.stops[1].at, want);
        }
        move_stop(&mut changed, 1, 0.3);
        move_stop(&mut changed, 0, 0.9);
        assert_eq!(changed.stops[0].at, 0.3);
        for i in 0..20 {
            press(&mut changed, pos2(75.0 + i as f32 * 6.0, 5.0), strip, 1.0);
        }
        assert_eq!(changed.stops.len(), Gradient::MOST_STOPS);
        assert!(changed.stops.is_sorted_by(|a, b| a.at <= b.at));
    }
}
