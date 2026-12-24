use crate::icons::{self, Icon};
use crate::{Action, App, EditKey, FileRequest, KeyPress, LayerOp, Leave, Summary, ToolMode};
use brush_engine::Brush;
use core_engine::{
    Background, BlendMode, CanvasSize, Hsv, InputSample, Layer, LayerStack, Phase, PointerButton,
    Tool,
};
use egui::{Align2, Color32, CornerRadius, Rect, Response, Sense, Stroke, StrokeKind, Ui, vec2};
use glam::Vec2;
use gpu_renderer::{MemoryUse, UiFrame};
use std::collections::HashMap;
use std::ops::RangeInclusive;
use std::time::{Duration, Instant};

/// Comfortable for fingers.
const BUTTON: f32 = 40.0;
/// Seven of them fit side by side in a panel.
const ICON_BUTTON: f32 = 37.0;
const PANEL_WIDTH: f32 = 272.0;
const MARGIN: f32 = 12.0;
const ACCENT: Color32 = Color32::from_rgb(240, 150, 95);
const SURFACE: Color32 = Color32::from_rgb(38, 38, 44);
const RAISED: Color32 = Color32::from_rgb(56, 56, 64);
const TEXT: Color32 = Color32::from_rgb(226, 224, 220);
const NOTICE_TIME: Duration = Duration::from_secs(3);

/// What the interface shows besides the state of the app.
pub struct UiInfo<'a> {
    pub layers: &'a LayerStack,
    pub undo_steps: usize,
    pub redo_steps: usize,
    pub document: &'a str,
    /// The document has changes that are not in its file.
    pub unsaved: bool,
    pub stats: Option<StatsInfo<'a>>,
}

/// For the performance overlay.
pub struct StatsInfo<'a> {
    pub gpu: &'a str,
    pub present_mode: &'a str,
    pub refresh_hz: f64,
    pub memory: MemoryUse,
    pub summary: Summary,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Panel {
    File,
    Brushes,
    Color,
    Layers,
}

/// A pointer that went down on the interface.
struct Held {
    id: u64,
    tool: Tool,
    pos: egui::Pos2,
}

/// The interface on top of the canvas.
pub struct AppUi {
    ctx: egui::Context,
    started: Instant,
    events: Vec<egui::Event>,
    /// Until it is up again.
    held: Option<Held>,
    hovered: bool,
    open: Option<Panel>,
    notice: Option<(String, Instant)>,
    /// Waiting for the user to decide what happens to unsaved changes.
    leaving: Option<Leave>,
    /// For the next canvas.
    new_size: [u32; 2],
    dirty: bool,
    /// When to run again even if nothing happens until then.
    due: Option<Instant>,
    /// Where the named widgets are, in points.
    rects: HashMap<&'static str, Rect>,
}

impl Default for AppUi {
    fn default() -> Self {
        let ctx = egui::Context::default();
        ctx.set_theme(egui::Theme::Dark);
        ctx.all_styles_mut(style);
        Self {
            ctx,
            started: Instant::now(),
            events: Vec::new(),
            held: None,
            hovered: false,
            open: None,
            notice: None,
            leaving: None,
            new_size: [3000, 2000],
            dirty: true,
            due: None,
            rects: HashMap::new(),
        }
    }
}

impl AppUi {
    /// Offer a pointer sample. Returns false if it is meant for the canvas.
    pub fn pointer(&mut self, s: &InputSample, drawing: bool) -> bool {
        let pos = self.points(s.pos);
        if let Some(held) = &mut self.held {
            if held.id != s.pointer_id {
                // One pointer at a time, but others may still finish what they are doing.
                return s.phase == Phase::Down && self.is_over(pos);
            }
            if s.phase == Phase::Cancel {
                self.let_go();
                return true;
            }
            held.pos = pos;
            let up = s.phase == Phase::Up;
            let phase = if up {
                egui::TouchPhase::End
            } else {
                egui::TouchPhase::Move
            };
            self.touch(s.tool, s.pointer_id, phase, pos);
            self.events.push(egui::Event::PointerMoved(pos));
            if up {
                self.held = None;
                self.events.push(button(pos, false));
                if s.tool != Tool::Mouse {
                    self.events.push(egui::Event::PointerGone);
                }
            }
            self.dirty = true;
            return true;
        }
        if drawing {
            return false;
        }
        match s.phase {
            Phase::Down if self.is_over(pos) => {
                if s.button == PointerButton::Primary {
                    self.held = Some(Held {
                        id: s.pointer_id,
                        tool: s.tool,
                        pos,
                    });
                    self.touch(s.tool, s.pointer_id, egui::TouchPhase::Start, pos);
                    self.events.push(egui::Event::PointerMoved(pos));
                    self.events.push(button(pos, true));
                    self.dirty = true;
                }
                true
            }
            Phase::Down => {
                if self.ctx.text_edit_focused() {
                    self.ctx.memory_mut(|m| m.stop_text_input());
                    self.dirty = true;
                }
                if !self.ctx.any_popup_open() {
                    return false;
                }
                // A press outside an open menu closes it, and should not leave a dot behind.
                egui::Popup::close_all(&self.ctx);
                self.dirty = true;
                s.button == PointerButton::Primary
            }
            Phase::Move | Phase::Hover if s.button == PointerButton::Primary => {
                let over = self.is_over(pos);
                if over || self.hovered {
                    self.events.push(egui::Event::PointerMoved(pos));
                    self.dirty = true;
                }
                self.hovered = over;
                // The canvas may be waiting for this one, if it saw it go down.
                false
            }
            _ => false,
        }
    }

    /// Offer a wheel movement. Returns false if it is meant for the canvas.
    pub fn wheel(&mut self, pos: Vec2, steps: f32) -> bool {
        let pos = self.points(pos);
        if !self.is_over(pos) {
            return false;
        }
        self.events.push(egui::Event::PointerMoved(pos));
        self.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: vec2(0.0, steps),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            modifiers: Default::default(),
        });
        self.dirty = true;
        true
    }

    /// Offer a key press. Returns false if nothing is being edited that could use it.
    pub fn key(&mut self, press: &KeyPress) -> bool {
        if (press.text.is_none() && press.key.is_none()) || !self.ctx.text_edit_focused() {
            return false;
        }
        if let Some(key) = press.key {
            let key = match key {
                EditKey::Backspace => egui::Key::Backspace,
                EditKey::Delete => egui::Key::Delete,
                EditKey::Left => egui::Key::ArrowLeft,
                EditKey::Right => egui::Key::ArrowRight,
                EditKey::Home => egui::Key::Home,
                EditKey::End => egui::Key::End,
                EditKey::Enter => egui::Key::Enter,
                EditKey::Escape => egui::Key::Escape,
                EditKey::Tab => egui::Key::Tab,
            };
            for pressed in [true, false] {
                self.events.push(egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers: egui::Modifiers {
                        shift: press.shift,
                        ..Default::default()
                    },
                });
            }
        } else if let Some(text) = press.text {
            self.events.push(egui::Event::Text(text.into()));
        }
        self.dirty = true;
        true
    }

    /// Whether a pointer went down on the interface and is not up yet.
    pub fn is_holding(&self) -> bool {
        self.held.is_some()
    }

    /// The held pointer's "up" will never arrive.
    pub fn release_pointers(&mut self) {
        self.let_go();
        self.pointer_left();
    }

    /// Nothing is hovering any more.
    pub fn pointer_left(&mut self) {
        if self.held.is_none() && std::mem::take(&mut self.hovered) {
            self.events.push(egui::Event::PointerGone);
            self.dirty = true;
        }
    }

    /// End what the held pointer is doing without clicking anything.
    fn let_go(&mut self) {
        let Some(Held { id, tool, pos }) = self.held.take() else {
            return;
        };
        self.touch(tool, id, egui::TouchPhase::Cancel, pos);
        // Something that moved this far is not a click. Coming back keeps sliders in place.
        for pos in [pos + vec2(1000.0, 0.0), pos] {
            self.events.push(egui::Event::PointerMoved(pos));
        }
        self.events.push(button(pos, false));
        self.events.push(egui::Event::PointerGone);
        self.dirty = true;
    }

    /// Lets egui know that this is a touch screen, where dragging a list scrolls it.
    fn touch(&mut self, tool: Tool, id: u64, phase: egui::TouchPhase, pos: egui::Pos2) {
        if tool != Tool::Mouse {
            self.events.push(egui::Event::Touch {
                device_id: egui::TouchDeviceId(0),
                id: egui::TouchId(id),
                phase,
                pos,
                force: None,
            });
        }
    }

    pub fn notify(&mut self, text: impl Into<String>) {
        self.notice = Some((text.into(), Instant::now() + NOTICE_TIME));
        self.dirty = true;
    }

    /// Ask what should happen to unsaved changes.
    pub fn ask_before(&mut self, leave: Leave) {
        self.leaving = Some(leave);
        self.dirty = true;
    }

    /// Something shown here has changed.
    pub fn invalidate(&mut self) {
        self.dirty = true;
    }

    pub fn needs_run(&self) -> bool {
        self.dirty || self.due.is_some_and(|due| due <= Instant::now())
    }

    /// When [`needs_run`](Self::needs_run) will become true by itself.
    pub fn due(&self) -> Option<Instant> {
        self.due
    }

    /// Centre of a named widget as of the last run, in pixels. For tests.
    pub fn find(&self, name: &str) -> Option<Vec2> {
        let center = self.rects.get(name)?.center();
        Some(Vec2::new(center.x, center.y) * self.ctx.pixels_per_point())
    }

    fn points(&self, pos: Vec2) -> egui::Pos2 {
        let pos = pos / self.ctx.pixels_per_point();
        egui::pos2(pos.x, pos.y)
    }

    fn is_over(&self, pos: egui::Pos2) -> bool {
        self.ctx
            .layer_id_at(pos)
            .is_some_and(|layer| layer.order != egui::Order::Background)
    }

    /// Handle everything offered since last time and draw the result.
    pub fn run(&mut self, app: &mut App, info: &UiInfo<'_>, pixels_per_point: f32) -> UiFrame {
        let size = app.viewport() / pixels_per_point;
        self.ctx.set_pixels_per_point(pixels_per_point);
        self.notice.take_if(|(_, until)| *until <= Instant::now());
        self.dirty = false;
        let mut events = std::mem::take(&mut self.events);
        let ctx = self.ctx.clone();
        let mut textures = egui::TexturesDelta::default();
        let mut passes = 0;
        loop {
            passes += 1;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(size.x, size.y))),
                time: Some(self.started.elapsed().as_secs_f64()),
                events: std::mem::take(&mut events),
                ..Default::default()
            };
            let output = ctx.run_ui(input, |ui| self.show(ui.ctx(), app, info));
            textures.append(output.textures_delta);
            let delay = output
                .viewport_output
                .values()
                .map(|v| v.repaint_delay)
                .min()
                .unwrap_or(Duration::MAX);
            // The first pass of anything new only measures it.
            if passes == 1 || (delay.is_zero() && passes < 3) {
                continue;
            }
            self.due = [
                Instant::now().checked_add(delay.max(Duration::from_millis(16))),
                self.notice.as_ref().map(|(_, until)| *until),
            ]
            .into_iter()
            .flatten()
            .min();
            return UiFrame {
                primitives: ctx.tessellate(output.shapes, output.pixels_per_point),
                textures,
                pixels_per_point: output.pixels_per_point,
            };
        }
    }

    fn show(&mut self, ctx: &egui::Context, app: &mut App, info: &UiInfo<'_>) {
        self.rects.clear();
        self.tray(ctx, app, info);
        self.question(ctx, app, info);
        let mut new_size = self.new_size;
        match self.open {
            Some(Panel::File) => {
                let mut finished = false;
                self.panel(ctx, Align2::LEFT_TOP, |ui, rects| {
                    finished = files(ui, app, info, &mut new_size, rects);
                });
                if finished {
                    self.open = None;
                }
            }
            Some(Panel::Brushes) => self.panel(ctx, Align2::LEFT_TOP, |ui, _| brushes(ui, app)),
            Some(Panel::Color) => self.panel(ctx, Align2::RIGHT_TOP, |ui, _| colors(ui, app)),
            Some(Panel::Layers) => self.panel(ctx, Align2::RIGHT_TOP, |ui, rects| {
                layers(ui, app, info.layers, rects);
            }),
            None => {}
        }
        self.new_size = new_size;
        if let Some(stats) = &info.stats {
            area("stats", Align2::LEFT_BOTTOM, vec2(MARGIN, -MARGIN)).show(ctx, |ui| {
                surface(ui).show(ui, |ui| show_stats(ui, app, info, stats));
            });
        }
        if let Some((text, _)) = &self.notice {
            area("notice", Align2::CENTER_BOTTOM, vec2(0.0, -40.0))
                .interactable(false)
                .show(ctx, |ui| surface(ui).show(ui, |ui| ui.label(text)));
        }
    }

    fn question(&mut self, ctx: &egui::Context, app: &mut App, info: &UiInfo<'_>) {
        let Some(leave) = self.leaving.clone() else {
            return;
        };
        let mut answer = None;
        area("question", Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                surface(ui).inner_margin(16).show(ui, |ui| {
                    let text = format!("Save changes to {}?", info.document);
                    ui.label(egui::RichText::new(text).size(16.0));
                    ui.label("Otherwise they will be lost.");
                    ui.horizontal(|ui| {
                        let mut button = |name, text, request| {
                            let button = egui::Button::new(text).min_size(vec2(84.0, BUTTON));
                            let response = ui.add(button);
                            self.rects.insert(name, response.rect);
                            if response.clicked() {
                                answer = Some(request);
                            }
                        };
                        let save = FileRequest::SaveThen(leave.clone());
                        button("save changes", "Save", Some(save));
                        let discard = FileRequest::Discard(leave.clone());
                        button("discard changes", "Discard", Some(discard));
                        button("cancel", "Cancel", None);
                    });
                });
            });
        if let Some(request) = answer {
            self.leaving = None;
            request.into_iter().for_each(|request| app.file(request));
        }
    }

    fn tray(&mut self, ctx: &egui::Context, app: &mut App, info: &UiInfo<'_>) {
        area("tray", Align2::CENTER_TOP, vec2(0.0, MARGIN)).show(ctx, |ui| {
            surface(ui).show(ui, |ui| {
                ui.horizontal(|ui| {
                    let mut button = |ui: &mut Ui, name, icon, on, enabled, hint: &str| {
                        let response = icon_button(ui, icon, on, enabled).on_hover_text(hint);
                        self.rects.insert(name, response.rect);
                        response.clicked()
                    };
                    let mut toggled = None;
                    let open = self.open == Some(Panel::File);
                    if button(ui, "menu", Icon::Menu, open, true, "File") {
                        toggled = Some(Panel::File);
                    }
                    ui.separator();
                    if button(ui, "undo", Icon::Undo, false, info.undo_steps > 0, "Undo") {
                        app.act(Action::Undo);
                    }
                    if button(ui, "redo", Icon::Redo, false, info.redo_steps > 0, "Redo") {
                        app.act(Action::Redo);
                    }
                    ui.separator();
                    let mode = app.mode();
                    let painting = mode == ToolMode::Paint;
                    let hint = "Brush. Press again to choose one";
                    if button(ui, "brush", Icon::Brush, painting, true, hint) {
                        if painting {
                            toggled = Some(Panel::Brushes);
                        } else {
                            app.set_mode(ToolMode::Paint);
                        }
                    }
                    let erasing = mode == ToolMode::Erase;
                    if button(ui, "eraser", Icon::Eraser, erasing, true, "Eraser") {
                        app.set_mode(ToolMode::Erase);
                    }
                    let picking = mode == ToolMode::Pick;
                    let hint = "Pick a colour from the canvas";
                    if button(ui, "picker", Icon::Picker, picking, true, hint) {
                        let next = if picking {
                            ToolMode::Paint
                        } else {
                            ToolMode::Pick
                        };
                        app.set_mode(next);
                    }
                    ui.separator();
                    let brush = app.active_brush_mut();
                    let sizes = Brush::MIN_SIZE..=Brush::MAX_SIZE;
                    tray_slider(ui, "Size", &mut brush.size, sizes, true, |v| {
                        format!("{v:.0} px")
                    });
                    tray_slider(
                        ui,
                        "Opacity",
                        &mut brush.opacity,
                        0.01..=1.0,
                        false,
                        percent,
                    );
                    ui.separator();
                    let swatch = swatch(ui, app.color(), vec2(BUTTON, BUTTON), false)
                        .on_hover_text("Colour");
                    self.rects.insert("color", swatch.rect);
                    if swatch.clicked() {
                        toggled = Some(Panel::Color);
                    }
                    let open = self.open == Some(Panel::Layers);
                    let response =
                        icon_button(ui, Icon::Layers, open, true).on_hover_text("Layers");
                    self.rects.insert("layers", response.rect);
                    if response.clicked() {
                        toggled = Some(Panel::Layers);
                    }
                    if toggled.is_some() {
                        self.open = toggled.filter(|panel| self.open != Some(*panel));
                    }
                });
            });
        });
    }

    fn panel(
        &mut self,
        ctx: &egui::Context,
        side: Align2,
        content: impl FnOnce(&mut Ui, &mut HashMap<&'static str, Rect>),
    ) {
        // Different panels have different sizes, which egui remembers by id.
        let name = match self.open {
            Some(Panel::File) => "files",
            Some(Panel::Brushes) => "brushes",
            Some(Panel::Color) => "colors",
            _ => "layer list",
        };
        let x = if side == Align2::LEFT_TOP {
            MARGIN
        } else {
            -MARGIN
        };
        let top = 2.0 * MARGIN + BUTTON + 16.0;
        area(name, side, vec2(x, top)).show(ctx, |ui| {
            surface(ui).show(ui, |ui| {
                ui.set_width(PANEL_WIDTH);
                content(ui, &mut self.rects);
            });
        });
    }
}

fn button(pos: egui::Pos2, pressed: bool) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    }
}

/// Returns whether something was chosen that makes the panel superfluous.
fn files(
    ui: &mut Ui,
    app: &mut App,
    info: &UiInfo<'_>,
    new_size: &mut [u32; 2],
    rects: &mut HashMap<&'static str, Rect>,
) -> bool {
    let mut chosen = None;
    let mark = if info.unsaved { ", not saved" } else { "" };
    ui.label(egui::RichText::new(format!("{}{mark}", info.document)).strong());
    let CanvasSize { width, height } = app.canvas;
    ui.label(format!("{width} x {height} pixels"));
    ui.separator();
    let entries = [
        ("open", "Open...", FileRequest::ChooseFile),
        ("save", "Save", FileRequest::Save),
        ("save as", "Save as...", FileRequest::SaveAs),
        ("export", "Export as PNG...", FileRequest::Export),
    ];
    for (name, text, request) in entries {
        let button = egui::Button::selectable(false, text).min_size(vec2(PANEL_WIDTH, 36.0));
        let response = ui.add(button);
        rects.insert(name, response.rect);
        if response.clicked() {
            chosen = Some(request);
        }
    }
    ui.separator();
    ui.label(egui::RichText::new("New canvas").strong());
    let sizes = [
        ("Square", [2048, 2048]),
        ("Large square", [4096, 4096]),
        ("Full HD", [1920, 1080]),
        ("4K", [3840, 2160]),
        ("A4 at 300 dpi", [2480, 3508]),
    ];
    for (name, size) in sizes {
        let text = format!("{name}, {} x {}", size[0], size[1]);
        let selected = *new_size == size;
        let button = egui::Button::selectable(selected, text).min_size(vec2(PANEL_WIDTH, 30.0));
        if ui.add(button).clicked() {
            *new_size = size;
        }
    }
    ui.horizontal(|ui| {
        for (name, side) in ["width", "height"].into_iter().zip(new_size.iter_mut()) {
            let field = egui::DragValue::new(side).range(16..=8192).speed(8.0);
            // Otherwise typing 1000 would start with 16.
            let response = ui.add(field.update_while_editing(false));
            rects.insert(name, response.rect);
        }
        let response = ui.button("Create");
        rects.insert("create", response.rect);
        if response.clicked() {
            let size = CanvasSize::new(new_size[0], new_size[1]);
            chosen = Some(FileRequest::Leave(Leave::New(size)));
        }
    });
    let finished = chosen.is_some();
    chosen.into_iter().for_each(|request| app.file(request));
    finished
}

fn brushes(ui: &mut Ui, app: &mut App) {
    ui.label(egui::RichText::new("Brushes").strong());
    for index in 0..app.brushes().len() {
        let selected = index == app.brush_index();
        let name = app.brushes()[index].name;
        let button = egui::Button::selectable(selected, name).min_size(vec2(PANEL_WIDTH, BUTTON));
        if ui.add(button).clicked() {
            app.choose_brush(index);
        }
    }
    ui.separator();
    let brush = app.active_brush_mut();
    setting(ui, "Flow", &mut brush.flow, 0.01..=1.0, percent);
    setting(ui, "Hardness", &mut brush.hardness, 0.0..=1.0, percent);
    setting(ui, "Grain", &mut brush.grain, 0.0..=1.0, percent);
}

fn colors(ui: &mut Ui, app: &mut App) {
    let mut color = app.hsv();
    let shades = drag_area(ui, vec2(PANEL_WIDTH, 180.0), |at| {
        (color.s, color.v) = (at.x, 1.0 - at.y);
    });
    let hues = drag_area(ui, vec2(PANEL_WIDTH, 28.0), |at| color.h = at.x);
    if color != app.hsv() {
        app.set_color(color);
    }
    let painter = ui.painter();
    gradient(painter, shades, 16, 16, |x, y| Hsv {
        s: x,
        v: 1.0 - y,
        ..color
    });
    gradient(painter, hues, 48, 1, |x, _| Hsv {
        h: x * 0.99999,
        s: 0.85,
        v: 0.95,
    });
    let mark = |pos, radius| {
        painter.circle(pos, radius, rgb(color), Stroke::new(3.0, Color32::BLACK));
        painter.circle_stroke(pos, radius, Stroke::new(1.5, Color32::WHITE));
    };
    mark(shades.lerp_inside(vec2(color.s, 1.0 - color.v)), 9.0);
    mark(hues.lerp_inside(vec2(color.h, 0.5)), 9.0);

    ui.horizontal(|ui| {
        swatch(ui, app.color(), vec2(BUTTON, 28.0), false);
        let [r, g, b] = app.color().map(|v| (v * 255.0).round() as u8);
        ui.monospace(format!("#{r:02X}{g:02X}{b:02X}"));
    });
    if !app.recent_colors().is_empty() {
        ui.label("Recent");
        let recent = app.recent_colors().to_vec();
        ui.horizontal_wrapped(|ui| {
            for color in recent {
                if swatch(ui, color, vec2(30.0, 30.0), false).clicked() {
                    app.set_rgb(color);
                }
            }
        });
    }
}

fn layers(ui: &mut Ui, app: &mut App, stack: &LayerStack, rects: &mut HashMap<&'static str, Rect>) {
    let active = stack.active();
    let index = stack.index_of(active.id).expect("the active layer exists");
    let count = stack.layers().len();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        let mut button = |name, icon, enabled, hint: &str| {
            let response = icon_button(ui, icon, false, enabled).on_hover_text(hint);
            rects.insert(name, response.rect);
            response.clicked()
        };
        if button(
            "add layer",
            Icon::Add,
            count < LayerStack::MAX_LAYERS,
            "New layer",
        ) {
            app.layer(LayerOp::Add);
        }
        if button("duplicate", Icon::Duplicate, true, "Duplicate") {
            app.layer(LayerOp::Duplicate);
        }
        let can_merge = stack.can_merge_down(active.id);
        if button("merge", Icon::Merge, can_merge, "Merge down") {
            app.layer(LayerOp::MergeDown);
        }
        if button("clear", Icon::Clear, true, "Clear") {
            app.layer(LayerOp::Clear);
        }
        if button("delete", Icon::Delete, count > 1, "Delete") {
            app.layer(LayerOp::Remove);
        }
        if button("up", Icon::Up, index + 1 < count, "Move up") {
            app.layer(LayerOp::MoveTo(index + 1));
        }
        if button("down", Icon::Down, index > 0, "Move down") {
            app.layer(LayerOp::MoveTo(index.saturating_sub(1)));
        }
    });
    ui.separator();

    let mut edited = active.clone();
    let mut finished = false;
    ui.horizontal(|ui| {
        ui.label("Blend");
        let menu = egui::ComboBox::from_id_salt("blend mode")
            .selected_text(blend_name(edited.blend))
            .width(180.0)
            .height(420.0)
            .show_ui(ui, |ui| {
                for mode in BlendMode::ALL {
                    ui.selectable_value(&mut edited.blend, mode, blend_name(mode));
                }
            });
        rects.insert("blend", menu.response.rect);
    });
    let response = setting(ui, "Opacity", &mut edited.opacity, 0.0..=1.0, percent);
    rects.insert("layer opacity", response.rect);
    let dragging = response.dragged();
    finished |= response.drag_stopped();
    ui.horizontal(|ui| {
        ui.toggle_value(&mut edited.clip, "Clip to below")
            .on_hover_text("Only show where the layer below has paint");
        ui.toggle_value(&mut edited.lock_alpha, "Lock shape")
            .on_hover_text("Paint only where this layer already has paint");
    });
    if edited != *active {
        app.layer(LayerOp::Update(edited));
        finished |= !dragging;
    }
    ui.separator();

    // By default only once a touch has been seen, which would be too late for the first swipe.
    egui::ScrollArea::vertical()
        .scroll_source(egui::scroll_area::ScrollSource::ALL)
        .max_height(ui.ctx().content_rect().height() * 0.45)
        .show(ui, |ui| {
            for layer in stack.layers().iter().rev() {
                let selected = layer.id == active.id;
                let (eye, row) = layer_row(ui, layer, selected);
                if eye {
                    let visible = !layer.visible;
                    app.layer(LayerOp::Update(Layer {
                        visible,
                        ..layer.clone()
                    }));
                    finished = true;
                } else if row && !selected {
                    app.layer(LayerOp::Select(layer.id));
                }
            }
            finished |= background(ui, app, stack.background);
        });
    if finished {
        app.layer(LayerOp::Commit);
    }
}

/// Returns whether the eye and whether the rest was clicked.
fn layer_row(ui: &mut Ui, layer: &Layer, selected: bool) -> (bool, bool) {
    let (rect, row) = ui.allocate_exact_size(vec2(ui.available_width(), BUTTON), Sense::click());
    let eye_rect = Rect::from_min_size(rect.min, vec2(BUTTON, BUTTON));
    let eye = ui.interact(eye_rect, row.id.with("eye"), Sense::click());
    let painter = ui.painter();
    if selected || row.hovered() {
        let fill = if selected {
            ACCENT.gamma_multiply(0.28)
        } else {
            RAISED
        };
        painter.rect_filled(rect, CornerRadius::same(8), fill);
    }
    let (icon, color) = if layer.visible {
        (Icon::Shown, TEXT)
    } else {
        (Icon::Hidden, TEXT.gamma_multiply(0.45))
    };
    icons::paint(painter, eye_rect.shrink(11.0), icon, color);
    let font = egui::FontId::proportional(14.0);
    let mut x = eye_rect.right() + 4.0;
    if layer.clip {
        // A hook towards the layer it is clipped to.
        let y = rect.center().y;
        let hook = [(x, y - 5.0), (x, y + 4.0), (x + 7.0, y + 4.0)];
        let hook = hook.map(|(x, y)| egui::pos2(x, y)).to_vec();
        painter.add(egui::Shape::line(hook, Stroke::new(1.5, ACCENT)));
        x += 14.0;
    }
    let left = egui::pos2(x, rect.center().y);
    painter.text(left, Align2::LEFT_CENTER, &layer.name, font.clone(), color);
    let mut details = Vec::new();
    if layer.lock_alpha {
        details.push("locked".to_string());
    }
    if layer.blend != BlendMode::Normal {
        details.push(blend_name(layer.blend).to_string());
    }
    if layer.opacity < 1.0 {
        details.push(percent(layer.opacity));
    }
    painter.text(
        egui::pos2(rect.right() - 8.0, rect.center().y),
        Align2::RIGHT_CENTER,
        details.join(", "),
        egui::FontId::proportional(12.0),
        color.gamma_multiply(0.7),
    );
    (eye.clicked(), row.clicked())
}

/// Returns whether anything changed.
fn background(ui: &mut Ui, app: &mut App, background: Background) -> bool {
    let mut new = background;
    ui.horizontal(|ui| {
        let icon = if background.visible {
            Icon::Shown
        } else {
            Icon::Hidden
        };
        if icon_button(ui, icon, false, true).clicked() {
            new.visible = !background.visible;
        }
        ui.label("Background");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let hint = "Use the current colour";
            if swatch(ui, background.color, vec2(BUTTON, 26.0), false)
                .on_hover_text(hint)
                .clicked()
            {
                new.color = app.color();
            }
        });
    });
    if new != background {
        app.layer(LayerOp::Background(new));
    }
    new != background
}

fn show_stats(ui: &mut Ui, app: &App, info: &UiInfo<'_>, stats: &StatsInfo<'_>) {
    let s = &stats.summary;
    ui.set_width(270.0);
    ui.label(egui::RichText::new(stats.gpu).strong());
    ui.monospace(format!(
        "{:.0} Hz display, {}",
        stats.refresh_hz, stats.present_mode
    ));
    ui.monospace(format!("fps     {:6.1}", s.fps));
    ui.monospace(format!("p50/p99 {:5.2} / {:.2} ms", s.p50_ms, s.p99_ms));
    ui.monospace(format!("cpu p99 {:5.2} ms", s.cpu_p99_ms));
    ui.monospace(format!("missed  {} of last {}", s.missed, s.frames));
    if app.pen.last_seen.is_some() {
        ui.monospace(format!(
            "pen  {:.0} Hz  p {:.2}  tilt {:.0}",
            app.pen.samples_per_second,
            app.pen.pressure,
            app.pen.tilt.to_degrees()
        ));
    }
    let m = &stats.memory;
    ui.monospace(format!("undo {} steps", info.undo_steps));
    ui.monospace(format!(
        "     {} tiles GPU, {:.1} MB RAM",
        m.undo_gpu_tiles,
        m.undo_ram_bytes as f64 / 1e6
    ));
    ui.monospace(format!(
        "{}x{}, {} tiles GPU",
        app.canvas.width, app.canvas.height, m.gpu_tiles
    ));
    ui.monospace(format!(
        "zoom {:.1}%  rot {:.1} deg",
        app.view.zoom * 100.0,
        app.view.rotation.to_degrees()
    ));
}

fn style(style: &mut egui::Style) {
    // The interface only redraws when something happens, which is too rarely to animate.
    style.animation_time = 0.0;
    style.spacing.item_spacing = vec2(8.0, 8.0);
    style.spacing.interact_size.y = 32.0;
    style.spacing.button_padding = vec2(10.0, 6.0);
    let visuals = &mut style.visuals;
    visuals.window_fill = SURFACE;
    visuals.panel_fill = SURFACE;
    visuals.selection.bg_fill = ACCENT.gamma_multiply(0.45);
    visuals.selection.stroke = Stroke::new(1.0, TEXT);
    visuals.override_text_color = Some(TEXT);
    visuals.widgets.inactive.bg_fill = RAISED;
    visuals.widgets.inactive.weak_bg_fill = RAISED;
    for widget in [
        &mut visuals.widgets.inactive,
        &mut visuals.widgets.hovered,
        &mut visuals.widgets.active,
        &mut visuals.widgets.open,
    ] {
        widget.corner_radius = CornerRadius::same(8);
        widget.expansion = 0.0;
    }
}

fn area(name: &'static str, anchor: Align2, offset: egui::Vec2) -> egui::Area {
    egui::Area::new(egui::Id::unique(name))
        .anchor(anchor, offset)
        .order(egui::Order::Middle)
        .fade_in(false)
}

fn surface(ui: &Ui) -> egui::Frame {
    egui::Frame::popup(ui.style())
        .fill(SURFACE)
        .stroke(Stroke::new(1.0, RAISED))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(8)
}

fn icon_button(ui: &mut Ui, icon: Icon, on: bool, enabled: bool) -> Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(vec2(ICON_BUTTON, BUTTON), sense);
    if on || (enabled && response.hovered()) {
        let fill = if on { ACCENT } else { RAISED };
        ui.painter().rect_filled(rect, CornerRadius::same(10), fill);
    }
    let color = match (on, enabled) {
        (true, _) => Color32::from_rgb(40, 24, 14),
        (_, true) => TEXT,
        _ => TEXT.gamma_multiply(0.3),
    };
    icons::paint(ui.painter(), rect.shrink(9.0), icon, color);
    response
}

fn swatch(ui: &mut Ui, color: [f32; 3], size: egui::Vec2, selected: bool) -> Response {
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let outline = if selected || response.hovered() {
        ACCENT
    } else {
        Color32::from_rgb(110, 110, 120)
    };
    let radius = CornerRadius::same((size.y * 0.3) as u8);
    let stroke = Stroke::new(1.5, outline);
    ui.painter().rect(
        rect.shrink(2.0),
        radius,
        color32(color),
        stroke,
        StrokeKind::Outside,
    );
    response
}

/// Label and value above a compact slider.
fn tray_slider(
    ui: &mut Ui,
    label: &str,
    value: &mut f32,
    range: RangeInclusive<f32>,
    logarithmic: bool,
    format: impl Fn(f32) -> String,
) {
    ui.vertical(|ui| {
        ui.set_width(130.0);
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.spacing_mut().slider_width = 130.0;
        ui.spacing_mut().interact_size.y = 22.0;
        let text = format!("{label}  {}", format(*value));
        ui.label(egui::RichText::new(text).size(12.0));
        ui.add(
            egui::Slider::new(value, range)
                .logarithmic(logarithmic)
                .show_value(false)
                .trailing_fill(true),
        );
    });
}

/// A labelled slider in a panel.
fn setting(
    ui: &mut Ui,
    label: &str,
    value: &mut f32,
    range: RangeInclusive<f32>,
    format: impl Fn(f32) -> String,
) -> Response {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(62.0, 24.0), Sense::hover());
        let font = egui::TextStyle::Body.resolve(ui.style());
        ui.painter()
            .text(rect.left_center(), Align2::LEFT_CENTER, label, font, TEXT);
        ui.spacing_mut().slider_width = 140.0;
        let response = ui.add(
            egui::Slider::new(value, range)
                .show_value(false)
                .trailing_fill(true),
        );
        ui.label(format(*value));
        response
    })
    .inner
}

/// Calls `moved` with the pointer's position inside, as a fraction, while it is held.
fn drag_area(ui: &mut Ui, size: egui::Vec2, moved: impl FnOnce(egui::Vec2)) -> Rect {
    let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
    if response.is_pointer_button_down_on()
        && let Some(pos) = response.interact_pointer_pos()
    {
        let at = (pos - rect.min) / rect.size();
        moved(at.clamp(egui::Vec2::ZERO, egui::Vec2::splat(1.0)));
    }
    rect
}

/// Fill `rect` with a grid of smoothly blended colours.
fn gradient(
    painter: &egui::Painter,
    rect: Rect,
    columns: u32,
    rows: u32,
    color: impl Fn(f32, f32) -> Hsv,
) {
    let mut mesh = egui::Mesh::default();
    for row in 0..=rows {
        for column in 0..=columns {
            let at = vec2(column as f32 / columns as f32, row as f32 / rows as f32);
            mesh.colored_vertex(rect.lerp_inside(at), rgb(color(at.x, at.y)));
            if row < rows && column < columns {
                let (a, b) = (
                    row * (columns + 1) + column,
                    (row + 1) * (columns + 1) + column,
                );
                mesh.add_triangle(a, a + 1, b);
                mesh.add_triangle(a + 1, b, b + 1);
            }
        }
    }
    painter.add(mesh);
}

fn rgb(color: Hsv) -> Color32 {
    color32(color.to_rgb())
}

fn color32(color: [f32; 3]) -> Color32 {
    let [r, g, b] = color.map(|v| (v * 255.0).round() as u8);
    Color32::from_rgb(r, g, b)
}

fn percent(value: f32) -> String {
    format!("{:.0}%", value * 100.0)
}

fn blend_name(mode: BlendMode) -> &'static str {
    match mode {
        BlendMode::Normal => "Normal",
        BlendMode::Darken => "Darken",
        BlendMode::Multiply => "Multiply",
        BlendMode::ColorBurn => "Color burn",
        BlendMode::Lighten => "Lighten",
        BlendMode::Screen => "Screen",
        BlendMode::ColorDodge => "Color dodge",
        BlendMode::Add => "Add",
        BlendMode::Overlay => "Overlay",
        BlendMode::SoftLight => "Soft light",
        BlendMode::HardLight => "Hard light",
        BlendMode::Difference => "Difference",
        BlendMode::Exclusion => "Exclusion",
        BlendMode::Hue => "Hue",
        BlendMode::Saturation => "Saturation",
        BlendMode::Color => "Color",
        BlendMode::Luminosity => "Luminosity",
    }
}
