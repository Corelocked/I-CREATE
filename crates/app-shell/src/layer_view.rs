//! The list of layers, with folders to open and masks to choose, and dragging them elsewhere.
//! The same on desktop and tablet, apart from the size.

use crate::brush_view::shortened;
use crate::gallery_view::DIM;
use crate::icons::{self, Icon};
use crate::layer_pictures::LayerPictures;
use crate::ui::{
    ACCENT, Look, RAISED, TEXT, background, blend_name, icon_button, labelled_icon, look, percent,
    toggle_button,
};
use crate::{App, FileRequest, LayerOp};
use core_engine::{BlendMode, CanvasSize, Layer, LayerId, LayerKind, LayerStack, Spot, Surface};
use egui::{
    Align2, CornerRadius, FontId, Pos2, Rect, Response, RichText, Sense, Stroke, StrokeKind, Ui,
    pos2, vec2,
};
use std::collections::HashMap;

type Rects = HashMap<&'static str, Rect>;

/// Deeper folders are not moved in any further, to leave room for the names.
const MOST_STEPS: usize = 4;
/// The part of a folder's row, at the top and at the bottom, that is beside it and not in it.
const FOLDER_EDGE: f32 = 0.25;
/// Close to the ends of the list, dragging a layer scrolls it. Points, and points per second.
const SCROLL_ZONE: f32 = 36.0;
const SCROLL_SPEED: f32 = 420.0;

/// Where a layer is on screen.
#[derive(Clone, Copy)]
struct Row {
    index: usize,
    depth: usize,
    rect: Rect,
}

/// What was clicked in a row.
struct Clicks {
    eye: Response,
    row: Response,
    /// Opens or closes a folder.
    arrow: Option<Response>,
    picture: Option<Response>,
    mask: Option<Response>,
    /// To drag the row somewhere else.
    grip: Option<Response>,
}

/// Returns whether the changes so far are a step to undo.
pub(crate) fn layer_list(
    ui: &mut Ui,
    app: &mut App,
    stack: &LayerStack,
    height: f32,
    pictures: &mut LayerPictures,
    rects: &mut Rects,
) -> bool {
    let look = look(ui);
    let active = stack.active().id;
    let canvas = app.canvas_size();
    let mut finished = false;
    // By default only once a touch has been seen, which would be too late for the first swipe.
    let mut scroll = egui::ScrollArea::vertical()
        .scroll_source(egui::scroll_area::ScrollSource::ALL)
        .max_height(height)
        // Otherwise the panel stays as low as it was with fewer layers.
        .min_scrolled_height(height);
    if look.tablet {
        scroll = scroll.auto_shrink(false);
    }
    scroll.show(ui, |ui| {
        let mut rows = Vec::new();
        let mut grip = None;
        for (index, depth) in stack.rows() {
            let layer = &stack.layers()[index];
            let clicks = layer_row(ui, stack, (index, depth), canvas, pictures);
            rows.push(Row {
                index,
                depth,
                rect: clicks.row.rect,
            });
            if layer.id == active {
                remember(rects, &clicks);
            }
            finished |= clicked(app, stack, layer, &clicks);
            grip = grip.or(clicks.grip);
        }
        finished |= background(ui, app, stack.background, rects);
        if let Some(grip) = grip {
            drag(ui, app, stack, &rows, &grip, pictures);
        }
    });
    finished
}

fn remember(rects: &mut Rects, clicks: &Clicks) {
    rects.insert("layer eye", clicks.eye.rect);
    rects.insert("layer row", clicks.row.rect);
    let parts = [
        ("folder arrow", &clicks.arrow),
        ("layer picture", &clicks.picture),
        ("layer mask", &clicks.mask),
        ("layer grip", &clicks.grip),
    ];
    for (name, part) in parts {
        if let Some(part) = part {
            rects.insert(name, part.rect);
        }
    }
}

/// Returns whether that is a step to undo.
fn clicked(app: &mut App, stack: &LayerStack, layer: &Layer, clicks: &Clicks) -> bool {
    let is = |part: &Option<Response>| part.as_ref().is_some_and(|r| r.clicked());
    let on_mask = stack.surface() == Surface::Mask;
    let selected = stack.active().id == layer.id;
    if clicks.eye.clicked() {
        let visible = !layer.visible;
        app.layer(LayerOp::Update(Layer {
            visible,
            ..layer.clone()
        }));
        return true;
    } else if is(&clicks.arrow) {
        app.layer(LayerOp::OpenFolder(layer.id, !layer.is_open()));
    } else if is(&clicks.mask) {
        if !(selected && on_mask) {
            app.layer(LayerOp::SelectMask(layer.id));
        }
    } else if (is(&clicks.picture) || clicks.row.clicked()) && (!selected || on_mask) {
        app.layer(LayerOp::Select(layer.id));
    }
    false
}

/// How far a row is moved in.
fn indent(look: &Look, depth: usize) -> f32 {
    let step = if look.tablet { 14.0 } else { 12.0 };
    depth.min(MOST_STEPS) as f32 * step
}

fn layer_row(
    ui: &mut Ui,
    stack: &LayerStack,
    (index, depth): (usize, usize),
    canvas: CanvasSize,
    pictures: &mut LayerPictures,
) -> Clicks {
    let look = look(ui);
    let layer = &stack.layers()[index];
    let selected = stack.active().id == layer.id;
    let (rect, row) = ui.allocate_exact_size(vec2(ui.available_width(), look.row), Sense::click());
    // Follows the layer when it is moved, unlike the row.
    let id = ui.scope_id().with(("layer", layer.id.0));
    let part = |ui: &Ui, left: f32, width: f32, name: &str, sense| {
        let rect = Rect::from_min_size(pos2(left, rect.top()), vec2(width, rect.height()));
        ui.interact(rect, id.with(name), sense)
    };
    let eye = part(ui, rect.left(), look.row, "eye", Sense::click());
    let dimmed = pictures.dragged == Some(layer.id);
    let holds_active = !layer.is_open() && holds(stack, layer.id, stack.active().id);
    let fill = if selected {
        Some(ACCENT.gamma_multiply(0.28))
    } else if holds_active {
        Some(ACCENT.gamma_multiply(0.13))
    } else {
        row.hovered().then_some(RAISED)
    };
    if let Some(fill) = fill {
        ui.painter().rect_filled(rect, CornerRadius::same(8), fill);
    }
    // As faint as if it was hidden itself, if a folder around it is.
    let color = if stack.is_shown(layer.id) && !dimmed {
        TEXT
    } else {
        TEXT.gamma_multiply(0.45)
    };
    let icon = if layer.visible {
        Icon::Shown
    } else {
        Icon::Hidden
    };
    let margin = if look.tablet { 17.0 } else { 11.0 };
    icons::paint(ui.painter(), eye.rect.shrink(margin), icon, color);

    let mut x = eye.rect.right() + indent(&look, depth);
    if layer.clip {
        // A hook towards the layer it is clipped to.
        let y = rect.center().y;
        let hook = [(x + 4.0, y - 5.0), (x + 4.0, y + 4.0), (x + 11.0, y + 4.0)];
        let hook = hook.map(|(x, y)| pos2(x, y)).to_vec();
        let line = Stroke::new(1.5, ACCENT);
        ui.painter().add(egui::Shape::line(hook, line));
        x += 14.0;
    }
    let side = if look.tablet { 48.0 } else { 36.0 };
    let square = |left: f32| {
        let center = pos2(left + side * 0.5, rect.center().y);
        Rect::from_center_size(center, vec2(side, side))
    };
    let on_mask = stack.surface() == Surface::Mask;
    let (mut arrow, mut picture, mut mask) = (None, None, None);
    if layer.is_folder() {
        let response = part(ui, x, side + 8.0, "arrow", Sense::click());
        folder_face(ui, response.rect, layer.is_open(), color);
        arrow = Some(response);
        x += side + 8.0;
    } else {
        x += 4.0;
        let shown = pictures.show(ui, rect, square(x), layer.id, canvas, false);
        if let Some(shown) = shown.filter(|_| layer.mask.is_some()) {
            picture = Some(part(ui, x, side, "picture", Sense::click()));
            if selected && !on_mask {
                frame(ui, shown);
            }
        }
        x += side + 8.0;
    }
    if let Some(own) = layer.mask {
        let shown = pictures.show(ui, rect, square(x), own.id, canvas, true);
        mask = Some(part(ui, x, side, "mask", Sense::click()));
        if let Some(shown) = shown {
            if !own.on {
                let line = Stroke::new(2.0, ACCENT);
                let ends = [shown.left_bottom(), shown.right_top()];
                ui.painter().line_segment(ends, line);
            }
            if selected && on_mask {
                frame(ui, shown);
            }
        }
        x += side + 8.0;
    }
    let mut right = rect.right() - 8.0;
    let grip = selected.then(|| {
        let width = if look.tablet { 48.0 } else { 28.0 };
        let grip = part(ui, rect.right() - width, width, "grip", Sense::drag());
        let cursor = egui::CursorIcon::Grab;
        let size = vec2(20.0, 20.0);
        let icon = Rect::from_center_size(grip.rect.center(), size);
        icons::paint(ui.painter(), icon, Icon::Grip, color.gamma_multiply(0.7));
        right = grip.rect.left();
        grip.on_hover_cursor(cursor)
    });
    let texts = Rect::from_min_max(pos2(x, rect.top()), pos2(right, rect.bottom()));
    row_texts(ui, stack, index, texts, color);
    Clicks {
        eye,
        row,
        arrow,
        picture,
        mask,
        grip,
    }
}

/// Whether a layer is in a folder, however deep.
fn holds(stack: &LayerStack, folder: LayerId, layer: LayerId) -> bool {
    stack.ancestors(layer).any(|l| l.id == folder)
}

/// Around the picture of what is painted on.
fn frame(ui: &Ui, picture: Rect) {
    let line = Stroke::new(2.5, ACCENT);
    let corners = CornerRadius::same(3);
    ui.painter()
        .rect_stroke(picture.expand(1.0), corners, line, StrokeKind::Outside);
}

fn folder_face(ui: &Ui, rect: Rect, open: bool, color: egui::Color32) {
    let scale = if look(ui).tablet { 1.0 } else { 0.8 };
    let place = |x: f32, side: f32| {
        let center = pos2(rect.left() + x * scale, rect.center().y);
        Rect::from_center_size(center, vec2(side, side) * scale)
    };
    let arrow = if open { Icon::Down } else { Icon::Right };
    icons::paint(ui.painter(), place(12.0, 14.0), arrow, color);
    icons::paint(ui.painter(), place(36.0, 24.0), Icon::Folder, color);
}

/// The name, and what is special about the layer below it, so that both have room.
fn row_texts(ui: &Ui, stack: &LayerStack, index: usize, room: Rect, color: egui::Color32) {
    let layer = &stack.layers()[index];
    let size = if look(ui).tablet { 15.0 } else { 14.0 };
    let painter = ui.painter();
    let name = painter.layout_job(shortened(&layer.name, size, room.width()));
    let mut details = Vec::new();
    if layer.is_folder() && !layer.is_open() {
        details.push(match stack.range(index).len() - 1 {
            0 => "empty".to_string(),
            1 => "1 layer".to_string(),
            count => format!("{count} layers"),
        });
    }
    if layer.text.is_some() {
        details.push("text".to_string());
    }
    if layer.lock_alpha && !layer.is_folder() {
        details.push("locked".to_string());
    }
    if layer.blend != BlendMode::Normal {
        details.push(blend_name(layer.blend).to_string());
    }
    if layer.opacity < 1.0 {
        details.push(percent(layer.opacity));
    }
    let two_lines = !details.is_empty();
    let details = painter.layout_job(shortened(&details.join(", "), 12.0, room.width()));
    let below = if two_lines { details.size().y } else { 0.0 };
    let top = room.center().y - (name.size().y + below) * 0.5;
    let at = pos2(room.left(), top + name.size().y);
    painter.galley_with_override_text_color(pos2(room.left(), top), name, color);
    painter.galley_with_override_text_color(at, details, color.gamma_multiply(0.7));
}

/// Where a layer goes that is let go at a height, and the row that says so.
fn spot_at(stack: &LayerStack, rows: &[Row], y: f32) -> Option<(Spot, Row, Edge)> {
    // Between two rows, the closer one counts.
    let distance = |row: &Row| (row.rect.top() - y).max(y - row.rect.bottom()).max(0.0);
    let row = *rows
        .iter()
        .min_by(|a, b| distance(a).total_cmp(&distance(b)))?;
    let layer = &stack.layers()[row.index];
    let share = (y - row.rect.top()) / row.rect.height();
    let last = rows.last().is_some_and(|last| last.index == row.index);
    if last && share > 1.0 {
        let spot = Spot {
            parent: None,
            at: 0,
        };
        let row = Row { depth: 0, ..row };
        return Some((spot, row, Edge::Below));
    }
    let above = Spot {
        parent: layer.parent,
        at: row.index + 1,
    };
    let below = Spot {
        parent: layer.parent,
        at: stack.range(row.index).start,
    };
    let into = Spot {
        parent: Some(layer.id),
        at: row.index,
    };
    Some(if layer.is_folder() {
        if share < FOLDER_EDGE {
            (above, row, Edge::Above)
        } else if share > 1.0 - FOLDER_EDGE && !layer.is_open() {
            (below, row, Edge::Below)
        } else {
            (into, row, Edge::Inside)
        }
    } else if share < 0.5 {
        (above, row, Edge::Above)
    } else {
        (below, row, Edge::Below)
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Edge {
    Above,
    Below,
    Inside,
}

/// Move the active layer to where its grip is let go.
fn drag(
    ui: &mut Ui,
    app: &mut App,
    stack: &LayerStack,
    rows: &[Row],
    grip: &Response,
    pictures: &mut LayerPictures,
) {
    let id = stack.active().id;
    if grip.drag_started() {
        pictures.dragged = Some(id);
    }
    if pictures.dragged != Some(id) {
        // Undo, for example, can choose another layer meanwhile.
        if pictures.dragged.take().is_some() {
            ui.ctx().request_repaint();
        }
        return;
    }
    let ends = grip.drag_stopped();
    if ends || !grip.dragged() {
        pictures.dragged = None;
        // The rows were drawn as if it was still in the air.
        ui.ctx().request_repaint();
    }
    let Some(pos) = grip
        .interact_pointer_pos()
        .filter(|_| ends || grip.dragged())
    else {
        return;
    };
    let clip = ui.clip_rect();
    let y = pos.y.clamp(clip.top(), clip.bottom());
    let found = spot_at(stack, rows, y).filter(|(spot, ..)| stack.can_move(id, *spot));
    if ends {
        if let Some((spot, ..)) = found {
            app.layer(LayerOp::Move(id, spot));
        }
        return;
    }
    if let Some((_, row, edge)) = found {
        marker(ui, &row, edge);
    }
    carried(ui, &stack.active().name, pos);
    scroll_along(ui, pos, clip);
}

/// Shows where the layer would go.
fn marker(ui: &Ui, row: &Row, edge: Edge) {
    let look = look(ui);
    let line = Stroke::new(3.0, ACCENT);
    if edge == Edge::Inside {
        let rect = row.rect.shrink(1.5);
        ui.painter()
            .rect_stroke(rect, CornerRadius::same(8), line, StrokeKind::Inside);
        return;
    }
    let gap = ui.spacing().item_spacing.y * 0.5;
    let y = match edge {
        Edge::Above => row.rect.top() - gap,
        _ => row.rect.bottom() + gap,
    };
    let left = row.rect.left() + look.row + indent(&look, row.depth) + 6.0;
    let ends = [pos2(left, y), pos2(row.rect.right(), y)];
    ui.painter().line_segment(ends, line);
    ui.painter().circle_filled(ends[0], 5.0, ACCENT);
}

/// The name of the layer, beside the finger.
fn carried(ui: &Ui, name: &str, pos: Pos2) {
    let layer = egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("carried layer"));
    let painter = ui.ctx().layer_painter(layer);
    let text = painter.layout_job(shortened(name, 14.0, 160.0));
    let side = if look(ui).tablet { 44.0 } else { 20.0 };
    let min = pos + vec2(-side - text.size().x, -text.size().y * 0.5);
    let rect = Rect::from_min_size(min, text.size()).expand2(vec2(10.0, 7.0));
    painter.rect(
        rect,
        CornerRadius::same(8),
        RAISED,
        Stroke::new(1.0, ACCENT),
        StrokeKind::Inside,
    );
    painter.galley(min, text, TEXT);
}

fn scroll_along(ui: &Ui, pos: Pos2, clip: Rect) {
    let zone = SCROLL_ZONE.min(clip.height() * 0.25);
    let up = ((clip.top() + zone - pos.y) / zone).clamp(0.0, 1.0);
    let down = ((pos.y - clip.bottom() + zone) / zone).clamp(0.0, 1.0);
    // Nothing moves at the ends of the list.
    let all = ui.min_rect();
    let hidden = (
        all.top() < clip.top() - 0.5,
        all.bottom() > clip.bottom() + 0.5,
    );
    if (up > down && hidden.0) || (down > up && hidden.1) {
        // The first frame after a rest would jump.
        let time = ui.input(|i| i.stable_dt).min(0.03);
        let delta = vec2(0.0, (up - down) * SCROLL_SPEED * time);
        ui.scroll_with_delta_animation(delta, egui::style::ScrollAnimation::none());
        ui.ctx().request_repaint();
    }
}

/// A second row of buttons, for folders, pictures and masks.
pub(crate) fn folder_and_mask(ui: &mut Ui, app: &mut App, stack: &LayerStack, rects: &mut Rects) {
    let look = look(ui);
    let active = stack.active();
    let room = stack.layers().len() < LayerStack::MAX_LAYERS;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        let mut button = |ui: &mut Ui, name, icon, word, on, enabled, hint: &str| {
            let response = if look.tablet {
                labelled_icon(ui, icon, word, vec2(48.0, 56.0), on, enabled)
            } else {
                icon_button(ui, icon, on, enabled).on_hover_text(hint)
            };
            rects.insert(name, response.rect);
            response.clicked()
        };
        let hint = "New folder";
        if button(ui, "folder", Icon::Folder, "Folder", false, room, hint) {
            app.layer(LayerOp::AddFolder);
        }
        let hint = "Add a picture, on a layer of its own";
        if button(
            ui,
            "picture layer",
            Icon::Picture,
            "Picture",
            false,
            room,
            hint,
        ) {
            app.file(FileRequest::AddPicture);
        }
        let on_mask = stack.surface() == Surface::Mask;
        let hint = match (active.mask.is_some(), on_mask) {
            (false, _) => "Add a mask, to hide parts without erasing them",
            (true, false) => "Paint on the mask",
            (true, true) => "Paint on the layer again",
        };
        if button(ui, "mask", Icon::Mask, "Mask", on_mask, true, hint) {
            app.layer(match (active.mask.is_some(), on_mask) {
                (false, _) => LayerOp::AddMask,
                (true, false) => LayerOp::SelectMask(active.id),
                (true, true) => LayerOp::Select(active.id),
            });
        }
        if active.text.is_some() && active.mask.is_none() {
            let hint = "Change what is written on this layer";
            if button(ui, "edit text", Icon::Text, "Text", false, true, hint) {
                app.open_text();
            }
        }
        let Some(mask) = active.mask else {
            let text = "A mask hides parts\nwithout erasing them";
            ui.add_space(8.0);
            ui.label(RichText::new(text).size(12.5).color(DIM));
            return;
        };
        let (icon, word, hint) = if mask.on {
            (Icon::Shown, "On", "Switch the mask off")
        } else {
            (Icon::Hidden, "Off", "Switch the mask on")
        };
        if button(ui, "mask on", icon, word, false, true, hint) {
            let mut new = active.clone();
            new.mask = Some(core_engine::Mask {
                on: !mask.on,
                ..mask
            });
            app.layer(LayerOp::Update(new));
            app.layer(LayerOp::Commit);
        }
        let hint = "Invert the mask";
        if button(ui, "invert mask", Icon::Invert, "Invert", false, true, hint) {
            app.layer(LayerOp::InvertMask);
        }
        let paint = !active.is_folder();
        let hint = "Erase what the mask hides, and remove the mask";
        if button(ui, "apply mask", Icon::Done, "Apply", false, paint, hint) {
            app.layer(LayerOp::ApplyMask);
        }
        let hint = "Remove the mask, to show everything again";
        if button(ui, "remove mask", Icon::Close, "Remove", false, true, hint) {
            app.layer(LayerOp::RemoveMask);
        }
    });
}

/// Choices for the blend mode, with the one that only folders have.
pub(crate) fn blend_choices(ui: &mut Ui, layer: &mut Layer) {
    let through = is_pass_through(layer);
    if through.is_some()
        && ui
            .selectable_label(through == Some(true), PASS_THROUGH)
            .clicked()
    {
        layer.blend = BlendMode::Normal;
        set_through(layer, true);
    }
    for mode in BlendMode::ALL {
        let on = layer.blend == mode && through != Some(true);
        if ui.selectable_label(on, blend_name(mode)).clicked() {
            layer.blend = mode;
            set_through(layer, false);
        }
    }
}

const PASS_THROUGH: &str = "Pass through";

pub(crate) fn blend_text(layer: &Layer) -> &'static str {
    match is_pass_through(layer) {
        Some(true) => PASS_THROUGH,
        _ => blend_name(layer.blend),
    }
}

/// `None` if it is not a folder.
fn is_pass_through(layer: &Layer) -> Option<bool> {
    match layer.kind {
        LayerKind::Folder { through, .. } => Some(through && layer.blend == BlendMode::Normal),
        LayerKind::Paint => None,
    }
}

fn set_through(layer: &mut Layer, new: bool) {
    if let LayerKind::Folder { through, .. } = &mut layer.kind {
        *through = new;
    }
}

/// Said below the settings of the layer.
pub(crate) fn settings_hint(layer: &Layer) -> &'static str {
    match is_pass_through(layer) {
        Some(true) => "What is in this folder mixes with everything below it.",
        Some(false) => "What is in this folder only mixes with each other.",
        None => "Clip: only above paint below. Lock: only on its own paint.",
    }
}

/// Reminds that it is the mask that is painted on, with what paints there.
pub(crate) fn mask_bar(ui: &mut Ui, app: &mut App, rects: &mut Rects) {
    let look = look(ui);
    let text = if app.mask_is_off {
        "This mask is switched off"
    } else {
        "Painting on the mask"
    };
    let font = FontId::proportional(14.0);
    let galley = ui.painter().layout_no_wrap(text.into(), font, TEXT);
    let height = look.touch.max(32.0);
    let size = vec2(galley.size().x + 16.0, height);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let at = Align2::LEFT_CENTER.align_size_within_rect(galley.size(), rect);
    ui.painter().galley(at.min + vec2(8.0, 0.0), galley, TEXT);
    let color = app.color();
    for (name, word, hides, shade) in [
        ("mask hide", "Hide", true, [0.0; 3]),
        ("mask show", "Show", false, [1.0; 3]),
    ] {
        let hint = if hides {
            "Black hides"
        } else {
            "White shows again, just like the eraser"
        };
        let response =
            toggle_button(ui, color == shade, word, vec2(64.0, height)).on_hover_text(hint);
        rects.insert(name, response.rect);
        if response.clicked() {
            app.choose_mask_color(hides);
        }
    }
    let response = ui.add(egui::Button::new("Done").min_size(vec2(64.0, height)));
    rects.insert("mask done", response.rect);
    if response.on_hover_text("Paint on the layer again").clicked() {
        app.leave_mask();
    }
}
