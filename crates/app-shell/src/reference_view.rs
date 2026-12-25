//! The small window with a picture to look at while painting.

use crate::icons::Icon;
use crate::reference::Levels;
use crate::tablet::Hand;
use crate::ui::{ACCENT, Look, TEXT, icon_button, look, surface};
use core_engine::{Phase, Tool};
use egui::{
    Align, Color32, Layout, Pos2, Rect, RichText, Sense, Stroke, TextureHandle, TextureOptions,
    Vec2, pos2, vec2,
};
use std::collections::HashMap;

const EDGE: f32 = 12.0;
/// Around the picture.
const PAD: f32 = 6.0;
/// Room for all buttons and a part of the bar to drag it by.
const LEAST: Vec2 = vec2(264.0, 200.0);
/// On screens that are smaller than that, there is no window.
const LEAST_SIDE: f32 = 100.0;
const WIDTH: f32 = 300.0;
/// Where the tag and the panels of the tablet interface end, or the tray of the other one.
const BELOW_TAG: f32 = 100.0;
const TAG: f32 = 388.0;
/// Room for a tool bar at the bottom, and what is beside it.
const BAR_WIDTH: f32 = 420.0;
const BAR_HEIGHT: f32 = 200.0;
const MOST_ZOOM: f32 = 40.0;
/// Fingers that moved less only wanted to pick a colour.
const SLOP: f32 = 8.0;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Part {
    Bar,
    Corner,
    Picture,
}

struct Finger {
    id: u64,
    tool: Tool,
    pos: Pos2,
}

/// How the window and what is in it are, from the first finger down.
#[derive(Clone, Copy)]
struct Start {
    part: Part,
    at: Pos2,
    rect: Rect,
    look: View,
    /// Nobody picks a colour like this any more.
    several: bool,
    moved: bool,
}

/// What part of the picture is seen.
#[derive(Clone, Copy, Debug, PartialEq)]
struct View {
    /// 1 if all of it fits exactly.
    zoom: f32,
    /// The pixel in the middle of the window.
    center: Vec2,
}

/// Where everything was in the last run.
#[derive(Clone, Copy)]
struct Places {
    whole: Rect,
    bar: Rect,
    body: Rect,
    corner: Rect,
}

impl Default for Places {
    fn default() -> Self {
        Self {
            whole: Rect::NOTHING,
            bar: Rect::NOTHING,
            body: Rect::NOTHING,
            corner: Rect::NOTHING,
        }
    }
}

/// One of the pictures the window can show, with textures only for what was needed so far.
struct Sheet {
    levels: Levels,
    textures: Vec<Option<TextureHandle>>,
    view: View,
}

impl Sheet {
    fn new(levels: Levels) -> Self {
        Self {
            textures: vec![None; levels.0.len()],
            view: View {
                zoom: 1.0,
                center: levels.size() * 0.5,
            },
            levels,
        }
    }

    /// Points for each pixel.
    fn scale(&self, body: Rect) -> f32 {
        (body.size() / self.levels.size()).min_elem() * self.view.zoom
    }

    /// Nothing but the picture is seen, unless it is too small for that.
    fn tidy(&mut self, body: Rect) {
        self.view.zoom = self.view.zoom.clamp(1.0, MOST_ZOOM);
        let size = self.levels.size();
        let half = body.size() * 0.5 / self.scale(body);
        for i in 0..2 {
            let half = half[i].min(size[i] * 0.5);
            self.view.center[i] = self.view.center[i].clamp(half, size[i] - half);
        }
    }

    fn place(&self, body: Rect) -> Rect {
        let scale = self.scale(body);
        let min = body.center() - self.view.center * scale;
        Rect::from_min_size(min, self.levels.size() * scale)
    }
}

#[derive(Default)]
pub(crate) struct ReferenceView {
    picture: Option<Sheet>,
    /// The artwork itself.
    canvas: Option<Sheet>,
    /// Show that, once it is here.
    pub shows_canvas: bool,
    mirrored: bool,
    /// Taps pick colours.
    picking: bool,
    /// Where the window should be, once it was somewhere.
    rect: Option<Rect>,
    places: Places,
    fingers: Vec<Finger>,
    start: Option<Start>,
    picked: Option<[f32; 3]>,
    closed: bool,
}

impl ReferenceView {
    pub const ID: &str = "reference";

    pub fn is_open(&self) -> bool {
        self.picture.is_some() || self.shows_canvas
    }

    pub fn set_picture(&mut self, levels: Levels) {
        self.let_go();
        self.picture = Some(Sheet::new(levels));
        self.show_canvas(false);
    }

    pub fn show_canvas(&mut self, shows: bool) {
        self.shows_canvas = shows;
        if !shows {
            self.canvas = None;
        }
    }

    /// What the artwork looks like now.
    pub fn set_canvas(&mut self, levels: Levels) {
        let mut sheet = Sheet::new(levels);
        if let Some(old) = &self.canvas
            && old.levels.size() == sheet.levels.size()
        {
            sheet.view = old.view;
        }
        self.canvas = Some(sheet);
    }

    /// Without a trace, except where it was.
    pub fn clear(&mut self) {
        *self = Self {
            rect: self.rect,
            ..Default::default()
        };
    }

    /// Whether the user closed it since the last call.
    pub fn take_closed(&mut self) -> bool {
        std::mem::take(&mut self.closed)
    }

    pub fn take_picked(&mut self) -> Option<[f32; 3]> {
        self.picked.take()
    }

    fn sheet(&self) -> Option<&Sheet> {
        if self.shows_canvas {
            self.canvas.as_ref()
        } else {
            self.picture.as_ref()
        }
    }

    fn sheet_mut(&mut self) -> Option<&mut Sheet> {
        if self.shows_canvas {
            self.canvas.as_mut()
        } else {
            self.picture.as_mut()
        }
    }

    // Pointers. They come straight from the device, as egui only knows one at a time.

    pub fn is_held(&self) -> bool {
        !self.fingers.is_empty()
    }

    pub fn holds(&self, id: u64) -> bool {
        self.fingers.iter().any(|f| f.id == id)
    }

    /// The parts that are not buttons.
    fn part_at(&self, pos: Pos2) -> Option<Part> {
        // The corner lies on the picture.
        [
            (self.places.corner, Part::Corner),
            (self.places.bar, Part::Bar),
            (self.places.body, Part::Picture),
        ]
        .into_iter()
        .find(|(rect, _)| rect.contains(pos))
        .map(|(_, part)| part)
    }

    /// Something went down on the window. Returns false if it is not for this, but for a button.
    pub fn press(&mut self, id: u64, tool: Tool, pos: Pos2) -> bool {
        let Some(part) = self.part_at(pos) else {
            return false;
        };
        match &mut self.start {
            None => {
                self.start = Some(Start {
                    part,
                    at: pos,
                    rect: self.places.whole,
                    look: self.view(),
                    several: false,
                    moved: false,
                });
                self.fingers.push(Finger { id, tool, pos });
                if part == Part::Picture && tool != Tool::Finger {
                    self.pick(pos);
                }
            }
            // Two fingers zoom. More, or one elsewhere, do nothing.
            Some(start) => {
                if part == Part::Picture && start.part == part && self.fingers.len() == 1 {
                    start.several = true;
                    self.fingers.push(Finger { id, tool, pos });
                }
            }
        }
        true
    }

    fn view(&self) -> View {
        self.sheet().map_or(
            View {
                zoom: 1.0,
                center: Vec2::ZERO,
            },
            |sheet| sheet.view,
        )
    }

    /// One of those that [`holds`](Self::holds) knows moved or left.
    pub fn track(&mut self, id: u64, phase: Phase, pos: Pos2) {
        let (Some(index), Some(mut start)) =
            (self.fingers.iter().position(|f| f.id == id), self.start)
        else {
            return;
        };
        if phase == Phase::Cancel {
            self.let_go();
            return;
        }
        let before = self.span();
        self.fingers[index].pos = pos;
        start.moved |= pos.distance(start.at) >= SLOP;
        self.start = Some(start);
        let up = phase == Phase::Up;
        let shift = pos - start.at;
        match start.part {
            Part::Bar => self.rect = Some(start.rect.translate(shift)),
            Part::Corner => {
                let size = (start.rect.size() + shift).max(LEAST);
                self.rect = Some(Rect::from_min_size(start.rect.min, size));
            }
            Part::Picture if self.picking && !start.several => {
                if start.moved || up || self.fingers[index].tool != Tool::Finger {
                    self.pick(pos);
                }
            }
            Part::Picture => self.pan(before, self.span()),
        }
        if up {
            self.fingers.remove(index);
            if self.fingers.is_empty() {
                self.start = None;
            }
        }
    }

    /// The middle of the fingers, and how far apart they are.
    fn span(&self) -> (Pos2, f32) {
        match &self.fingers[..] {
            [a, b, ..] => (a.pos + (b.pos - a.pos) * 0.5, a.pos.distance(b.pos)),
            [a] => (a.pos, 0.0),
            [] => (Pos2::ZERO, 0.0),
        }
    }

    fn pan(&mut self, from: (Pos2, f32), to: (Pos2, f32)) {
        let factor = if from.1 > 1.0 && to.1 > 1.0 {
            to.1 / from.1
        } else {
            1.0
        };
        self.zoom(from.0, to.0, factor);
    }

    /// What is under `from` gets under `to`.
    fn zoom(&mut self, from: Pos2, to: Pos2, factor: f32) {
        let (body, mirrored) = (self.places.body, self.mirrored);
        let Some(sheet) = self.sheet_mut() else {
            return;
        };
        let side = |v: Vec2| if mirrored { vec2(-v.x, v.y) } else { v };
        let (from, to) = (side(from - body.center()), side(to - body.center()));
        let held = sheet.view.center + from / sheet.scale(body);
        sheet.view.zoom = (sheet.view.zoom * factor).clamp(1.0, MOST_ZOOM);
        sheet.view.center = held - to / sheet.scale(body);
        sheet.tidy(body);
    }

    pub fn wheel(&mut self, pos: Pos2, steps: f32) {
        if self.places.body.contains(pos) {
            self.zoom(pos, pos, 1.2f32.powf(steps));
        }
    }

    fn pick(&mut self, pos: Pos2) {
        if !self.picking || !self.places.body.contains(pos) {
            return;
        }
        if let Some(sheet) = self.sheet() {
            let mut at = (pos - self.places.body.center()) / sheet.scale(self.places.body);
            if self.mirrored {
                at.x = -at.x;
            }
            let at = sheet.view.center + at;
            self.picked = sheet.levels.color_at(at.x, at.y).or(self.picked);
        }
    }

    /// Whatever rests on it was a palm: everything is as before.
    pub fn let_go(&mut self) -> Vec<u64> {
        if let Some(start) = self.start.take() {
            self.rect = Some(start.rect);
            if start.part == Part::Picture
                && let Some(sheet) = self.sheet_mut()
            {
                sheet.view = start.look;
            }
        }
        let fingers = std::mem::take(&mut self.fingers);
        fingers.into_iter().map(|f| f.id).collect()
    }

    // The window

    /// Beside everything else there usually is.
    fn first_place(&self, screen: Rect, look: &Look, hand: Hand) -> Rect {
        let picture = self.sheet().map_or(vec2(4.0, 3.0), |s| s.levels.size());
        let bar = look.icon_button.y;
        let around = 2.0 * PAD + 2.0;
        let height = (WIDTH - around) * picture.y / picture.x;
        let height = height.clamp(LEAST.y - bar, WIDTH * 1.2) + bar + around;
        let size = vec2(WIDTH, height.min(screen.height() * 0.45).max(LEAST.y));
        let from_right = screen.right() - EDGE - size.x;
        let min = if !look.tablet {
            let beside = screen.width() - BAR_WIDTH >= 2.0 * (size.x + 2.0 * EDGE);
            let above = if beside { 0.0 } else { BAR_HEIGHT };
            pos2(from_right, screen.bottom() - EDGE - above - size.y)
        } else {
            let beside = screen.width() - TAG >= size.x + 2.0 * EDGE;
            let y = screen.top() + if beside { EDGE } else { BELOW_TAG };
            match hand {
                Hand::Right => pos2(from_right, y),
                Hand::Left => pos2(screen.left() + EDGE, y),
            }
        };
        Rect::from_min_size(min, size)
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        look_now: &Look,
        hand: Hand,
        rects: &mut HashMap<&'static str, Rect>,
    ) {
        if !self.is_open() {
            return;
        }
        // The screen may have been turned.
        let screen = ctx.content_rect();
        let wanted = self.rect;
        let rect = wanted.unwrap_or_else(|| self.first_place(screen, look_now, hand));
        let rect = within(rect, screen);
        if rect.size().min_elem() < LEAST_SIDE {
            // Not even the buttons would fit.
            self.places = Places::default();
            return;
        }
        // Only a hand on it, or nothing at all, decides where it goes from here.
        if wanted.is_none() || self.is_held() {
            self.rect = Some(rect);
        }
        self.places.whole = rect;
        let mut closed = false;
        egui::Area::new(egui::Id::unique(Self::ID))
            .fixed_pos(rect.min)
            .movable(false)
            .constrain(false)
            .fade_in(false)
            .order(egui::Order::Middle)
            .show(ctx, |ui| {
                surface(ui).inner_margin(PAD).show(ui, |ui| {
                    // The line around it is one point wide.
                    let inside = rect.size() - Vec2::splat(2.0 * PAD + 2.0);
                    let (area, _) = ui.allocate_exact_size(inside, Sense::hover());
                    let bar = look(ui).icon_button.y;
                    let (top, body) = area.split_top_bottom_at_y(area.top() + bar);
                    let mut buttons = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(top)
                            .layout(Layout::right_to_left(Align::Center)),
                    );
                    buttons.spacing_mut().item_spacing.x = 0.0;
                    closed = self.buttons(&mut buttons, rects);
                    self.places.bar = top.with_max_x(buttons.min_rect().left());
                    let title = if self.shows_canvas {
                        "Artwork"
                    } else {
                        "Reference"
                    };
                    let mut bar = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(self.places.bar.with_min_x(top.left() + 6.0))
                            .layout(Layout::left_to_right(Align::Center)),
                    );
                    bar.add(egui::Label::new(RichText::new(title).strong()).truncate());
                    self.places.body = body;
                    let grip = look(ui).touch;
                    self.places.corner = Rect::from_min_max(body.max - Vec2::splat(grip), body.max);
                    self.draw(ui);
                });
            });
        rects.insert("reference bar", self.places.bar);
        rects.insert("reference corner", self.places.corner);
        rects.insert("reference picture", self.places.body);
        if closed {
            self.close();
        }
    }

    pub fn close(&mut self) {
        self.clear();
        self.closed = true;
    }

    /// Returns whether to close it.
    fn buttons(&mut self, ui: &mut egui::Ui, rects: &mut HashMap<&'static str, Rect>) -> bool {
        let mut button = |name, icon, on, hint: &str| {
            let response = icon_button(ui, icon, on, true).on_hover_text(hint);
            rects.insert(name, response.rect);
            response.clicked()
        };
        let closes = button("close reference", Icon::Close, false, "Close");
        if button("mirror reference", Icon::Flip, self.mirrored, "Mirror") {
            self.mirrored = !self.mirrored;
        }
        let hint = "Tap the picture to pick a colour";
        if button("pick from reference", Icon::Picker, self.picking, hint) {
            self.picking = !self.picking;
        }
        if self.picture.is_some() {
            let hint = "Change between the picture and the artwork";
            if button("swap reference", Icon::Swap, self.shows_canvas, hint) {
                self.show_canvas(!self.shows_canvas);
            }
        }
        closes
    }

    fn draw(&mut self, ui: &egui::Ui) {
        let (body, mirrored) = (self.places.body, self.mirrored);
        let painter = ui.painter().with_clip_rect(body);
        // Drawings without a background are mostly dark lines.
        painter.rect_filled(body, 0.0, Color32::from_gray(214));
        let pixels = ui.ctx().pixels_per_point();
        if let Some(sheet) = self.sheet_mut() {
            sheet.tidy(body);
            let level = sheet.levels.level(sheet.scale(body) * pixels);
            let texture = sheet.textures[level].get_or_insert_with(|| {
                let image = sheet.levels.0[level].clone();
                ui.ctx()
                    .load_texture("reference", image, TextureOptions::LINEAR)
            });
            let id = texture.id();
            let mut place = sheet.place(body);
            let mut part = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
            if mirrored {
                let x = |x: f32| 2.0 * body.center().x - x;
                place = Rect::from_min_max(
                    pos2(x(place.max.x), place.min.y),
                    pos2(x(place.min.x), place.max.y),
                );
                (part.min.x, part.max.x) = (1.0, 0.0);
            }
            painter.image(id, place, part, Color32::WHITE);
        }
        for (width, color) in [(5.0, Color32::from_black_alpha(140)), (2.0, TEXT)] {
            for length in [9.0, 18.0] {
                let corner = body.max - Vec2::splat(4.0);
                let line = [corner - vec2(length, 0.0), corner - vec2(0.0, length)];
                painter.line_segment(line, Stroke::new(width, color));
            }
        }
        if self.picking {
            painter.rect_stroke(
                body,
                0.0,
                Stroke::new(2.0, ACCENT),
                egui::StrokeKind::Inside,
            );
        }
    }
}

/// All of it on the screen, smaller if it has to be.
fn within(rect: Rect, screen: Rect) -> Rect {
    let room = screen.shrink(4.0);
    let size = rect.size().max(LEAST).min(room.size());
    let min = rect.min.max(room.min).min(room.max - size);
    Rect::from_min_size(min, size)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 200 by 100 pixels, red to the left and green to the right.
    fn open() -> ReferenceView {
        let rgba: Vec<u8> = (0..200 * 100)
            .flat_map(|i| {
                if i % 200 < 100 {
                    [255, 0, 0, 255]
                } else {
                    [0, 255, 0, 255]
                }
            })
            .collect();
        let mut view = ReferenceView::default();
        view.set_picture(Levels::new(200, 100, &rgba));
        view.places.whole = Rect::from_min_size(pos2(100.0, 100.0), vec2(400.0, 248.0));
        view.rect = Some(view.places.whole);
        view.places.bar = Rect::from_min_size(pos2(100.0, 100.0), vec2(200.0, 48.0));
        view.places.body = Rect::from_min_size(pos2(100.0, 148.0), vec2(400.0, 200.0));
        view.places.corner = Rect::from_min_size(pos2(452.0, 300.0), vec2(48.0, 48.0));
        view
    }

    fn drag(view: &mut ReferenceView, id: u64, from: Pos2, to: Pos2) {
        assert!(view.press(id, Tool::Finger, from));
        view.track(id, Phase::Move, to);
        view.track(id, Phase::Up, to);
    }

    #[test]
    fn it_is_moved_by_its_bar_and_sized_by_its_corner() {
        let mut view = open();
        drag(&mut view, 1, pos2(150.0, 120.0), pos2(250.0, 90.0));
        assert_eq!(view.rect.unwrap().min, pos2(200.0, 70.0));
        assert_eq!(view.rect.unwrap().size(), vec2(400.0, 248.0));
        drag(&mut view, 1, pos2(470.0, 320.0), pos2(500.0, 380.0));
        assert_eq!(view.rect.unwrap().size(), vec2(430.0, 308.0));
        drag(&mut view, 1, pos2(470.0, 320.0), pos2(-900.0, -900.0));
        assert_eq!(view.rect.unwrap().size(), LEAST);
        assert!(!view.is_held());
        // Never lost, whatever the screen is like.
        for size in [vec2(1280.0, 800.0), vec2(800.0, 1280.0), vec2(320.0, 240.0)] {
            let screen = Rect::from_min_size(Pos2::ZERO, size);
            for at in [pos2(-5000.0, 50.0), pos2(5000.0, 5000.0)] {
                let rect = within(Rect::from_min_size(at, vec2(400.0, 300.0)), screen);
                assert!(screen.contains_rect(rect), "{rect} on {screen}");
            }
        }
    }

    #[test]
    fn two_fingers_zoom_around_what_they_hold() {
        let mut view = open();
        let under = |view: &ReferenceView, pos: Pos2| {
            let sheet = view.sheet().unwrap();
            sheet.view.center + (pos - view.places.body.center()) / sheet.scale(view.places.body)
        };
        // All of it is seen, so there is nothing to move.
        drag(&mut view, 1, pos2(200.0, 200.0), pos2(260.0, 220.0));
        assert_eq!(view.view().center, vec2(100.0, 50.0));
        let held = under(&view, pos2(300.0, 248.0));
        view.press(1, Tool::Finger, pos2(280.0, 248.0));
        view.press(2, Tool::Finger, pos2(320.0, 248.0));
        view.press(3, Tool::Finger, pos2(330.0, 248.0));
        assert!(!view.holds(3));
        view.track(1, Phase::Move, pos2(240.0, 248.0));
        view.track(2, Phase::Move, pos2(360.0, 248.0));
        assert!((view.view().zoom - 3.0).abs() < 1e-3);
        assert!((under(&view, pos2(300.0, 248.0)) - held).length() < 0.1);
        view.track(1, Phase::Up, pos2(240.0, 248.0));
        view.track(2, Phase::Up, pos2(360.0, 248.0));
        let before = view.view();
        view.wheel(pos2(110.0, 158.0), 1.0);
        assert!(view.view().zoom > before.zoom);
        view.wheel(pos2(110.0, 158.0), -100.0);
        assert_eq!(view.view().zoom, 1.0);
        assert_eq!(view.view().center, vec2(100.0, 50.0));
    }

    #[test]
    fn taps_pick_colours_only_if_asked_to() {
        let mut view = open();
        let (left, right) = (pos2(150.0, 250.0), pos2(400.0, 250.0));
        drag(&mut view, 1, left, left);
        assert_eq!(view.take_picked(), None);
        view.picking = true;
        drag(&mut view, 1, left, left);
        assert_eq!(view.take_picked(), Some([1.0, 0.0, 0.0]));
        view.mirrored = true;
        view.press(1, Tool::Pen, left);
        assert_eq!(view.take_picked(), Some([0.0, 1.0, 0.0]));
        view.track(1, Phase::Up, right);
        assert_eq!(view.take_picked(), Some([1.0, 0.0, 0.0]));
        // Zooming is not picking.
        view.press(1, Tool::Finger, left);
        view.press(2, Tool::Finger, right);
        view.track(1, Phase::Move, left + vec2(30.0, 0.0));
        view.track(1, Phase::Up, left);
        view.track(2, Phase::Up, right);
        assert_eq!(view.take_picked(), None);
    }

    #[test]
    fn a_palm_leaves_everything_as_it_was() {
        let mut view = open();
        view.wheel(pos2(300.0, 248.0), 5.0);
        let before = (view.rect, view.view());
        for from in [pos2(200.0, 200.0), pos2(150.0, 120.0)] {
            view.press(7, Tool::Finger, from);
            view.track(7, Phase::Move, from + vec2(30.0, 9.0));
            assert_ne!((view.rect, view.view()), before);
            assert_eq!(view.let_go(), [7]);
            assert_eq!((view.rect, view.view()), before);
        }
        assert!(!view.is_held());
    }

    #[test]
    fn tiny_windows_do_no_harm() {
        let ctx = egui::Context::default();
        let mut view = open();
        let sizes = [(1.0, 1.0), (300.0, 62.0), (30.0, 900.0), (110.0, 110.0)];
        for (width, height) in sizes {
            for _ in 0..2 {
                let screen = Rect::from_min_size(Pos2::ZERO, vec2(width, height));
                let input = egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                };
                let look = Look::for_interface(crate::Interface::Tablet);
                let mut output = ctx.run_ui(input, |ui| {
                    view.show(ui.ctx(), &look, Hand::Right, &mut HashMap::new());
                });
                output.textures_delta.clear();
                view.wheel(screen.center(), 2.0);
                let zoom = view.view();
                assert!(zoom.zoom.is_finite() && zoom.center.is_finite());
            }
        }
    }
}
