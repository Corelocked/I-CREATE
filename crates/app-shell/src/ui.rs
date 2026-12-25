use crate::app::PALM_GUARD;
use crate::brush_list::{choose_brush, folder_choice, search};
use crate::brush_view::Strokes;
use crate::film_view::FilmView;
use crate::gallery::PictureKey;
use crate::gallery_view::{DIM, GalleryInfo, GalleryView};
use crate::gradient_view::gradient_panel;
use crate::icons::{self, Icon};
use crate::layer_pictures::LayerPictures;
use crate::layer_view::{blend_choices, blend_text, folder_and_mask, layer_list, settings_hint};
use crate::maker::Maker;
use crate::new_canvas::CanvasForm;
use crate::reference_view::ReferenceView;
use crate::resize_view::ResizeForm;
use crate::tablet::{End, Hand, LONG_PRESS, Scrub, Tablet, is_palm, paint_labelled_icon};
use crate::text_view::{TextStep, TextView, text_question};
use crate::tool_view::{has_tool_bar, tool_bar, tools, tools_face};
use crate::{
    Action, App, Copying, EditKey, FileRequest, KeyPress, LayerOp, Leave, OwnBrush, SelectionOp,
    Summary, ToolMode,
};
use brush_engine::{Brush, Follow};
use brush_io::BrushId;
use core_engine::{
    Background, BlendMode, CanvasSize, Hsv, InputSample, LayerStack, Phase, PointerButton, Surface,
    Tool,
};
use document_io::Picture;
use egui::{Align2, Color32, CornerRadius, Rect, Response, Sense, Stroke, StrokeKind, Ui, vec2};
use glam::Vec2;
use gpu_renderer::{MemoryUse, UiFrame};
use std::collections::HashMap;
use std::ops::RangeInclusive;
use std::time::{Duration, Instant};

/// Which interface to show. Chosen explicitly, never by window size.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Interface {
    #[default]
    Desktop,
    Tablet,
}

/// Measurements that differ between desktop and tablet. Desktop values are the original constants.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Look {
    pub tablet: bool,
    pub icon_button: egui::Vec2,
    pub icon_margin: f32,
    pub panel: f32,
    pub list: f32,
    pub row: f32,
    pub entry: f32,
    pub swatch: f32,
    pub shades: f32,
    pub hues: f32,
    pub mark: f32,
    pub label: f32,
    pub slider: f32,
    pub slider_height: f32,
    pub touch: f32,
    pub main: f32,
    pub field_margin: Option<egui::Vec2>,
}

impl Look {
    pub fn desktop() -> Self {
        Self {
            tablet: false,
            icon_button: vec2(ICON_BUTTON, BUTTON),
            icon_margin: 9.0,
            panel: PANEL_WIDTH,
            list: LIST_WIDTH,
            row: BUTTON,
            entry: 36.0,
            swatch: 30.0,
            shades: 180.0,
            hues: 28.0,
            mark: 9.0,
            label: 62.0,
            slider: 130.0,
            slider_height: 32.0,
            touch: 32.0,
            main: 44.0,
            field_margin: None,
        }
    }

    pub fn tablet() -> Self {
        Self {
            tablet: true,
            icon_button: vec2(48.0, 48.0),
            icon_margin: 13.0,
            panel: 352.0,
            list: 338.0,
            row: 56.0,
            entry: 48.0,
            swatch: 48.0,
            shades: 200.0,
            hues: 48.0,
            mark: 13.0,
            label: 80.0,
            slider: 160.0,
            slider_height: 32.0,
            touch: 48.0,
            main: 48.0,
            field_margin: Some(vec2(12.0, 14.0)),
        }
    }

    pub fn for_interface(interface: Interface) -> Self {
        match interface {
            Interface::Desktop => Self::desktop(),
            Interface::Tablet => Self::tablet(),
        }
    }
}

pub(crate) fn look(ui: &Ui) -> Look {
    ui.data(|d| d.get_temp(egui::Id::NULL))
        .unwrap_or_else(Look::desktop)
}

/// Comfortable for fingers.
pub(crate) const BUTTON: f32 = 40.0;
/// Seven of them fit side by side in a panel.
pub(crate) const ICON_BUTTON: f32 = 37.0;
const PANEL_WIDTH: f32 = 272.0;
/// Leaves room for a scroll bar.
const LIST_WIDTH: f32 = PANEL_WIDTH - 14.0;
const MARGIN: f32 = 12.0;
/// What the tray needs with everything in it, and what a slider takes of that.
const WHOLE_TRAY: f32 = 940.0;
const TRAY_SLIDER: f32 = 138.0;
/// For a panel, and most tool bars in the middle.
const WIDE_ENOUGH: f32 = 1240.0;
pub(crate) const ACCENT: Color32 = Color32::from_rgb(240, 150, 95);
pub(crate) const SURFACE: Color32 = Color32::from_rgb(38, 38, 44);
pub(crate) const RAISED: Color32 = Color32::from_rgb(56, 56, 64);
pub(crate) const TEXT: Color32 = Color32::from_rgb(226, 224, 220);
const NOTICE_TIME: Duration = Duration::from_secs(3);
const LONG_NOTICE_TIME: Duration = Duration::from_secs(600);

/// What the interface shows besides the state of the app.
pub struct UiInfo<'a> {
    pub layers: &'a LayerStack,
    pub undo_steps: usize,
    pub redo_steps: usize,
    pub document: &'a str,
    /// The document has changes that are not in its file.
    pub unsaved: bool,
    pub stats: Option<StatsInfo<'a>>,
    /// `None` if there is no gallery.
    pub gallery: Option<GalleryInfo<'a>>,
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
pub(crate) enum Panel {
    File,
    Brushes,
    Color,
    Layers,
    Stroke,
    Tools,
    Gradient,
}

/// A pointer that went down on the interface.
struct Held {
    id: u64,
    tool: Tool,
    pos: egui::Pos2,
    origin: egui::Pos2,
    since: Duration,
}

/// The interface on top of the canvas.
pub struct AppUi {
    pub gallery: GalleryView,
    pub new_canvas: CanvasForm,
    resize: ResizeForm,
    pub(crate) maker: Maker,
    pub(crate) layer_pictures: LayerPictures,
    pub film: FilmView,
    pub(crate) reference: ReferenceView,
    pub(crate) text: TextView,
    /// A text was being written in the last run.
    writes: bool,
    interface: Interface,
    ctx: egui::Context,
    started: Instant,
    events: Vec<egui::Event>,
    /// Until it is up again.
    held: Option<Held>,
    hovered: bool,
    pub(crate) open: Option<Panel>,
    notice: Option<(String, Instant)>,
    /// Waiting for the user to decide what happens to unsaved changes.
    leaving: Option<Leave>,
    /// The one that is being typed in.
    text_field: Option<Rect>,
    dirty: bool,
    /// When to run again even if nothing happens until then.
    due: Option<Instant>,
    /// Where the named widgets are, in points.
    pub(crate) rects: HashMap<&'static str, Rect>,
    pub(crate) tablet: Tablet,
}

impl Default for AppUi {
    fn default() -> Self {
        Self::new(Interface::Desktop)
    }
}

impl AppUi {
    pub fn new(interface: Interface) -> Self {
        let ctx = egui::Context::default();
        ctx.set_theme(egui::Theme::Dark);
        ctx.all_styles_mut(style);
        if interface == Interface::Tablet {
            ctx.all_styles_mut(|s| {
                s.spacing.interact_size = vec2(48.0, 48.0);
                s.spacing.button_padding = vec2(14.0, 10.0);
                s.text_styles
                    .insert(egui::TextStyle::Body, egui::FontId::proportional(15.0));
                s.text_styles
                    .insert(egui::TextStyle::Button, egui::FontId::proportional(15.0));
            });
            ctx.options_mut(|o| {
                o.input_options.max_click_dist = 12.0;
                o.input_options.max_click_duration = f64::INFINITY;
            });
        }
        Self {
            gallery: GalleryView::default(),
            new_canvas: CanvasForm::default(),
            resize: ResizeForm::default(),
            maker: Maker::default(),
            layer_pictures: LayerPictures::default(),
            film: FilmView::default(),
            reference: ReferenceView::default(),
            text: TextView::default(),
            writes: false,
            interface,
            ctx,
            started: Instant::now(),
            events: Vec::new(),
            held: None,
            hovered: false,
            open: None,
            notice: None,
            leaving: None,
            text_field: None,
            dirty: true,
            due: None,
            rects: HashMap::new(),
            tablet: Tablet::default(),
        }
    }

    pub(crate) fn notice_text(&self) -> Option<&str> {
        self.notice.as_ref().map(|(text, _)| text.as_str())
    }

    /// Offer a pointer sample. Returns false if it is meant for the canvas.
    pub fn pointer(&mut self, s: &InputSample, drawing: bool) -> bool {
        let pos = self.points(s.pos);
        let tablet = self.interface == Interface::Tablet;
        if tablet && matches!(s.tool, Tool::Pen | Tool::Eraser) {
            self.tablet.last_pen = Some((s.timestamp, pos));
        }
        if tablet
            && let Some(index) = self
                .tablet
                .ignored
                .iter()
                .position(|&id| id == s.pointer_id)
        {
            if matches!(s.phase, Phase::Up | Phase::Cancel) {
                self.tablet.ignored.swap_remove(index);
            }
            return true;
        }
        // Pen takes over from a finger resting on the interface.
        if tablet
            && matches!(s.tool, Tool::Pen | Tool::Eraser)
            && s.phase == Phase::Down
            && self.is_over(pos)
            && let Some(held) = &self.held
            && held.tool == Tool::Finger
        {
            let finger_id = held.id;
            self.tablet.ignored.push(finger_id);
            self.let_go();
        }
        if let Some(taken) = self.reference_pointer(s, pos, drawing) {
            return taken;
        }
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
            if let Some(scrub) = &mut self.tablet.scrub {
                scrub.pos = pos;
                if s.phase == Phase::Up {
                    scrub.end = Some(End::Up(s.timestamp));
                    self.held = None;
                }
                self.dirty = true;
                return true;
            }
            let up = s.phase == Phase::Up;
            if tablet
                && up
                && s.tool != Tool::Mouse
                && s.timestamp.saturating_sub(held.since) > LONG_PRESS
                && pos.distance(held.origin) < 12.0
            {
                self.let_go();
                return true;
            }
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
                if tablet
                    && self.tablet.on_canvas
                    && s.tool == Tool::Finger
                    && let Some((pen_time, pen_pos)) = self.tablet.last_pen
                    && s.timestamp.saturating_sub(pen_time) < PALM_GUARD
                {
                    let on_dock = self.tablet.tag.contains(pos) || self.tablet.strip.contains(pos);
                    if !on_dock || is_palm(pos, pen_pos, self.tablet.hand()) {
                        self.tablet.ignored.push(s.pointer_id);
                        return true;
                    }
                }
                if s.button == PointerButton::Primary {
                    if tablet && let Some(dial) = self.tablet_dial_at(pos) {
                        self.held = Some(Held {
                            id: s.pointer_id,
                            tool: s.tool,
                            pos,
                            origin: pos,
                            since: s.timestamp,
                        });
                        self.tablet.scrub = Some(Scrub {
                            dial,
                            origin: pos,
                            pos,
                            since: s.timestamp,
                            from: None,
                            moved: false,
                            end: None,
                        });
                        self.dirty = true;
                        return true;
                    }
                    self.held = Some(Held {
                        id: s.pointer_id,
                        tool: s.tool,
                        pos,
                        origin: pos,
                        since: s.timestamp,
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

    /// What happens on the window with the reference picture. `None` if it is not about that.
    fn reference_pointer(
        &mut self,
        s: &InputSample,
        pos: egui::Pos2,
        drawing: bool,
    ) -> Option<bool> {
        if self.reference.holds(s.pointer_id) {
            self.reference.track(s.pointer_id, s.phase, pos);
            self.dirty = true;
            return Some(true);
        }
        if s.phase != Phase::Down {
            return None;
        }
        let tablet = self.interface == Interface::Tablet;
        let is_pen = matches!(s.tool, Tool::Pen | Tool::Eraser);
        if is_pen && self.reference.is_held() {
            // Whatever rests there is the hand that holds the pen.
            let resting = self.reference.let_go();
            self.tablet.ignored.extend(resting);
            self.dirty = true;
        }
        let layer = self.ctx.layer_id_at(pos);
        let is_here = layer.is_some_and(|l| l.id == egui::Id::unique(ReferenceView::ID));
        if drawing || !is_here || self.held.is_some() || s.button != PointerButton::Primary {
            return None;
        }
        let palm = tablet
            && s.tool == Tool::Finger
            && (self.tablet.last_pen)
                .is_some_and(|(seen, _)| s.timestamp.saturating_sub(seen) < PALM_GUARD);
        if palm || !self.reference.press(s.pointer_id, s.tool, pos) {
            // The rest of the interface knows what to do with palms and buttons.
            return None;
        }
        if tablet && !self.reference.holds(s.pointer_id) {
            self.tablet.ignored.push(s.pointer_id);
        }
        self.dirty = true;
        Some(true)
    }

    /// Offer a wheel movement. Returns false if it is meant for the canvas.
    pub fn wheel(&mut self, pos: Vec2, steps: f32) -> bool {
        let pos = self.points(pos);
        if !self.is_over(pos) {
            return false;
        }
        let layer = self.ctx.layer_id_at(pos);
        if layer.is_some_and(|l| l.id == egui::Id::unique(ReferenceView::ID)) {
            self.reference.wheel(pos, steps);
            self.dirty = true;
            return true;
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
        // Shortcuts would change the artwork behind the window.
        let in_window = self.has_window();
        if press.key == Some(EditKey::Escape) {
            // The topmost thing first, like the back button.
            if self.ctx.any_popup_open() {
                egui::Popup::close_all(&self.ctx);
                self.dirty = true;
                return true;
            }
            if self.leaving.take().is_some() {
                self.dirty = true;
                return true;
            }
        }
        if press.key == Some(EditKey::Tab) && self.writes && !in_window {
            // The second one would hide the editor, and what is typed next would be shortcuts.
            return true;
        }
        // Whoever is writing means the text, which cannot be copied yet.
        let copies = matches!(press.action, Some(Action::Copy(_) | Action::Paste));
        if copies && self.ctx.text_edit_focused() {
            return true;
        }
        if let Some(action @ (Action::Undo | Action::Redo)) = press.action
            && self.ctx.text_edit_focused()
        {
            // The last words, rather than the last stroke.
            self.press(egui::Key::Z, true, action == Action::Redo);
            return true;
        }
        // Pages of the editor, before the text itself is done.
        if press.key == Some(EditKey::Escape)
            && !in_window
            && !self.ctx.text_edit_focused()
            && self.leave_text_page()
        {
            self.dirty = true;
            return true;
        }
        // After pressing a button beside it, letters still belong to the text.
        let type_again = || !in_window && self.text.type_again(&self.ctx);
        if press.text.is_none() && press.key.is_none() {
            let Some(Action::Selection(_) | Action::UseTool(_)) = press.action else {
                return in_window;
            };
            // The canvas and its tools are not what is being written.
            if !self.ctx.text_edit_focused() && !type_again() {
                return in_window;
            }
            if press.action == Some(Action::Selection(SelectionOp::All)) {
                self.press(egui::Key::A, true, false);
            }
            return true;
        }
        let edits = !matches!(
            press.key,
            Some(EditKey::Enter | EditKey::Escape | EditKey::Tab)
        );
        let writes = || edits && type_again();
        if !self.ctx.text_edit_focused() && !(in_window && press.key.is_some()) && !writes() {
            return in_window;
        }
        if let Some(key) = press.key {
            let key = match key {
                EditKey::Backspace => egui::Key::Backspace,
                EditKey::Delete => egui::Key::Delete,
                EditKey::Left => egui::Key::ArrowLeft,
                EditKey::Right => egui::Key::ArrowRight,
                EditKey::Up => egui::Key::ArrowUp,
                EditKey::Down => egui::Key::ArrowDown,
                EditKey::Home => egui::Key::Home,
                EditKey::End => egui::Key::End,
                EditKey::Enter => egui::Key::Enter,
                EditKey::Escape => egui::Key::Escape,
                EditKey::Tab => egui::Key::Tab,
            };
            self.press(key, false, press.shift);
        } else if let Some(text) = press.text {
            self.events.push(egui::Event::Text(text.into()));
        }
        self.dirty = true;
        true
    }

    /// Returns whether the editor for texts showed something else than its first page.
    fn leave_text_page(&mut self) -> bool {
        let hides = match self.interface {
            Interface::Tablet => self.open.is_some(),
            Interface::Desktop => self.text_is_hidden(),
        };
        self.writes && !hides && self.text.go_back()
    }

    fn press(&mut self, key: egui::Key, command: bool, shift: bool) {
        for pressed in [true, false] {
            self.events.push(egui::Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: egui::Modifiers {
                    shift,
                    command,
                    ctrl: command,
                    ..Default::default()
                },
            });
        }
        self.dirty = true;
    }

    /// The name of a font, written with it.
    pub(crate) fn show_font(&mut self, key: crate::fonts::FontKey, sample: &text_engine::Sample) {
        self.text.show_sample(&self.ctx, key, sample);
        self.dirty = true;
    }

    /// A font for what the interface could not show so far.
    pub(crate) fn add_font(&mut self, bytes: text_engine::Bytes, index: u32) {
        self.text.add_helper(&self.ctx, bytes, index);
        self.dirty = true;
    }

    /// The editor for the text that is being written. Returns whether a colour is wanted.
    pub(crate) fn text_editor(
        &mut self,
        ui: &mut Ui,
        app: &mut App,
        width: f32,
        room: f32,
    ) -> bool {
        let step = self.text.editor(ui, app, width, room, &mut self.rects);
        match step {
            Some(TextStep::Done) => app.act(Action::Confirm),
            Some(TextStep::Cancel) => app.act(Action::Abandon),
            Some(TextStep::Color) | None => {}
        }
        step == Some(TextStep::Color)
    }

    /// Whether something is in front of the canvas that has to be answered or closed first.
    pub(crate) fn has_window(&self) -> bool {
        self.leaving.is_some()
            || self.new_canvas.is_open()
            || self.resize.is_open()
            || self.film.is_open()
    }

    /// Whether a pointer went down on the interface and is not up yet.
    pub fn is_holding(&self) -> bool {
        self.held.is_some() || self.reference.is_held()
    }

    /// The held pointer's "up" will never arrive.
    pub fn release_pointers(&mut self) {
        self.tablet.ignored.clear();
        self.reference.let_go();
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
        // The layer stays where it was.
        self.layer_pictures.dragged = None;
        if let Some(scrub) = &mut self.tablet.scrub {
            scrub.end = Some(End::Cancel);
            self.held = None;
            self.dirty = true;
            return;
        }
        let Some(Held { id, tool, pos, .. }) = self.held.take() else {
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

    /// One that the gallery wanted.
    pub fn show_picture(&mut self, key: PictureKey, picture: Option<Picture>) {
        self.gallery.show_picture(&self.ctx, key, picture);
        self.dirty = true;
    }

    /// Brushes whose sample stroke should be drawn now.
    pub fn take_wanted_strokes(&mut self) -> Vec<(BrushId, Brush)> {
        self.gallery.brushes.strokes.take_wanted()
    }

    /// `brush` is the one that came with the wish.
    pub fn show_stroke(&mut self, id: BrushId, brush: Brush, picture: &Picture) {
        let strokes = &mut self.gallery.brushes.strokes;
        strokes.show(&self.ctx, id, brush, picture);
        self.dirty = true;
    }

    pub(crate) fn open_film(&mut self, film: crate::film::Film) {
        self.film.open(film);
        self.dirty = true;
    }

    /// A picture to look at while painting. `rgba` is premultiplied.
    pub fn show_reference(&mut self, width: usize, height: usize, rgba: &[u8]) {
        let levels = crate::reference::Levels::new(width, height, rgba);
        self.reference.set_picture(levels);
        self.dirty = true;
    }

    pub fn notify(&mut self, text: impl Into<String>) {
        self.notice = Some((text.into(), Instant::now() + NOTICE_TIME));
        self.dirty = true;
    }

    /// Until it is cleared, or something else is said.
    pub(crate) fn notify_long(&mut self, text: &str) {
        self.notice = Some((text.into(), Instant::now() + LONG_NOTICE_TIME));
        self.dirty = true;
    }

    /// As long as it takes to read more than a few words.
    pub(crate) fn notify_to_read(&mut self, text: String) {
        let time = NOTICE_TIME + Duration::from_millis(60) * text.chars().count() as u32;
        self.notice = Some((text, Instant::now() + time));
        self.dirty = true;
    }

    pub fn clear_notice(&mut self) {
        if self.notice.take().is_some() {
            self.dirty = true;
        }
    }

    #[cfg(test)]
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_ref().map(|(text, _)| text.as_str())
    }

    #[cfg(test)]
    pub fn is_asking(&self) -> bool {
        self.leaving.is_some()
    }

    #[cfg(test)]
    pub fn has_popup(&self) -> bool {
        self.ctx.any_popup_open()
    }

    /// Where the text field is that is being typed in, in pixels: left, top, right, bottom.
    pub fn text_field(&self) -> Option<[f32; 4]> {
        let scale = self.ctx.pixels_per_point();
        let rect = self.text.field_rect().or(self.text_field)?;
        Some([rect.min.x, rect.min.y, rect.max.x, rect.max.y].map(|v| (v * scale).round()))
    }

    /// Whether that field has room for several lines.
    pub fn writes_lines(&self) -> bool {
        self.text.field_rect().is_some()
    }

    /// Close the topmost thing that can be closed. Returns false if there is none.
    pub fn go_back(&mut self) -> bool {
        self.dirty = true;
        if self.ctx.any_popup_open() {
            egui::Popup::close_all(&self.ctx);
            return true;
        }
        if self.ctx.text_edit_focused() {
            self.ctx.memory_mut(|m| m.stop_text_input());
            return true;
        }
        if self.writes && self.open.is_none() && self.text.go_back() {
            return true;
        }
        if self.leaving.is_none() && self.maker.pad().is_some() {
            self.maker.close();
            return true;
        }
        if self.interface == Interface::Tablet
            && self.tablet.on_canvas
            && self.tablet.settings.hand.is_none()
        {
            self.tablet.set_hand(Hand::Right);
            return true;
        }
        if self.leaving.take().is_some()
            || self.new_canvas.close()
            || self.resize.close()
            || self.film.close()
        {
            return true;
        }
        if self.open.take().is_some() {
            self.tablet.pinned = false;
            return true;
        }
        self.gallery.go_back()
    }

    /// Ask what should happen to unsaved changes.
    pub fn ask_before(&mut self, leave: Leave) {
        self.leaving = Some(leave);
        self.dirty = true;
    }

    /// Where to try a brush in the brush maker, in pixels: left, top, width, height.
    pub fn pad(&self) -> Option<[u32; 4]> {
        let scale = self.ctx.pixels_per_point();
        let rect = self.maker.pad()?;
        let [left, top] = [rect.min.x, rect.min.y].map(|v| (v * scale).round() as u32);
        let [right, bottom] = [rect.max.x, rect.max.y].map(|v| (v * scale).round() as u32);
        let size = (right.saturating_sub(left), bottom.saturating_sub(top));
        (size.0 > 0 && size.1 > 0).then_some([left, top, size.0, size.1])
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
        let rect = self.rects.get(name).map(|rect| rect.center());
        let center = rect
            .or_else(|| self.new_canvas.find(name))
            .or_else(|| self.gallery.find(name))?;
        Some(Vec2::new(center.x, center.y) * self.ctx.pixels_per_point())
    }

    /// Corners in points of all named widgets as of the last run. For tests.
    pub fn targets(&self) -> Vec<(String, Vec2, Vec2)> {
        let to_tuple = |name: String, r: Rect| {
            (
                name,
                Vec2::new(r.min.x, r.min.y),
                Vec2::new(r.max.x, r.max.y),
            )
        };
        let mut all = Vec::new();
        // This one is only there to keep messages off it.
        let widgets = self.rects.iter().filter(|(name, _)| **name != "tool bar");
        for (&name, &rect) in widgets {
            all.push(to_tuple(name.into(), rect));
        }
        for (name, rect) in self.new_canvas.targets() {
            all.push(to_tuple(name, rect));
        }
        for (name, rect) in self.gallery.targets() {
            all.push(to_tuple(name, rect));
        }
        all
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
            self.text_field = output.platform_output.ime.map(|ime| ime.rect);
            let delay = output
                .viewport_output
                .values()
                .map(|v| v.repaint_delay)
                .min()
                .unwrap_or(Duration::MAX);
            // The first pass of anything new only measures it; modals with scroll areas can need
            // up to 4 zero-delay passes to settle their final height without clipping.
            if passes == 1 || (delay.is_zero() && passes < 4) {
                continue;
            }
            self.due = [
                Instant::now().checked_add(delay),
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
        ctx.data_mut(|d| d.insert_temp(egui::Id::NULL, Look::for_interface(self.interface)));
        self.rects.clear();
        self.question(ctx, app, info);
        self.gallery.brushes.strokes.start_run();
        self.layer_pictures.start_run();
        self.text.start_run(ctx.pixels_per_point());
        self.writes = app.texting().is_some() && !app.in_gallery;
        if !app.in_gallery && !app.in_maker {
            text_question(ctx, app, &mut self.rects);
        }
        if app.in_maker || app.in_gallery {
            self.reference.let_go();
        }
        if app.in_maker {
            self.open = None;
            self.tablet.leave_canvas();
            app.take_painted();
            let covered = self.leaving.is_some();
            let strokes = &mut self.gallery.brushes.strokes;
            self.maker.show(ctx, app, strokes, covered, &mut self.rects);
            // Above where one can paint.
            self.show_notice(ctx, Align2::CENTER_TOP, MARGIN);
            return;
        }
        self.maker.hide();
        let gallery = info.gallery.filter(|_| app.in_gallery);
        if let Some(gallery) = gallery {
            self.open = None;
            self.gallery.show(ctx, app, gallery, &mut self.new_canvas);
            if self.interface == Interface::Tablet {
                self.show_tablet(ctx, app, info);
            }
        } else if self.interface == Interface::Tablet {
            self.gallery.brushes.hide();
            self.show_tablet(ctx, app, info);
        } else {
            self.gallery.brushes.hide();
            self.tray(ctx, app, info);
            self.text_window(ctx, app);
            let width = ctx.content_rect().width();
            // Both are needed at once, so the bar goes beside panels that it would meet.
            let meets = match self.open {
                Some(Panel::Gradient) => true,
                Some(Panel::File | Panel::Brushes | Panel::Tools) => width < WIDE_ENOUGH,
                _ => false,
            };
            let taken = if meets && width >= 700.0 {
                PANEL_WIDTH + 2.0 * MARGIN + 16.0
            } else {
                0.0
            };
            if tool_bar(ctx, app, taken * 0.5, width - taken, &mut self.rects) {
                self.open = Some(Panel::Brushes);
            }
        }
        if app.in_gallery {
            self.film.close();
        } else {
            let look = Look::for_interface(self.interface);
            let hand = self.tablet.hand();
            self.reference.show(ctx, &look, hand, &mut self.rects);
            // Everything that was drawn before this shows it in the next run.
            if let Some(color) = self.reference.take_picked() {
                app.set_rgb(color);
                self.dirty = true;
            }
        }
        self.film.show(ctx, app, &mut self.rects);
        if let Some(new) = self.new_canvas.show(ctx) {
            app.file(FileRequest::Leave(Leave::New(new)));
        }
        if std::mem::take(&mut app.asks_for_size) {
            self.resize.open(app.canvas);
        }
        if app.in_gallery {
            self.resize.close();
        }
        if let Some(size) = self.resize.show(ctx, app.canvas, &mut self.rects) {
            app.resize(size);
        }
        if std::mem::take(&mut app.asks_for_gradient) {
            let is_open = self.open == Some(Panel::Gradient);
            self.open = (!is_open).then_some(Panel::Gradient);
            self.tablet.pinned = false;
        }
        if self.open == Some(Panel::Gradient)
            && !matches!(app.mode(), ToolMode::Gradient | ToolMode::Pick)
        {
            self.open = None;
            self.tablet.pinned = false;
        }
        if self.interface == Interface::Desktop {
            match self.open {
                Some(Panel::File) => {
                    let mut finished = false;
                    let mut form = std::mem::take(&mut self.new_canvas);
                    self.panel(ctx, Align2::LEFT_TOP, |ui, rects| {
                        let room = ui.ctx().content_rect().bottom() - MARGIN - 8.0;
                        list(ui, "files", room - ui.cursor().top(), |ui| {
                            finished = files(ui, app, info, &mut form, rects);
                        });
                    });
                    self.new_canvas = form;
                    if finished {
                        self.open = None;
                    }
                }
                Some(Panel::Brushes) => {
                    let mut strokes = std::mem::take(&mut self.gallery.brushes.strokes);
                    self.panel(ctx, Align2::LEFT_TOP, |ui, rects| {
                        brushes(ui, app, info, &mut strokes, rects);
                    });
                    self.gallery.brushes.strokes = strokes;
                }
                Some(Panel::Color) => self.panel(ctx, Align2::RIGHT_TOP, |ui, _| colors(ui, app)),
                Some(Panel::Layers) => {
                    let mut pictures = std::mem::take(&mut self.layer_pictures);
                    self.panel(ctx, Align2::RIGHT_TOP, |ui, rects| {
                        layers(ui, app, info.layers, &mut pictures, rects);
                    });
                    self.layer_pictures = pictures;
                }
                Some(Panel::Tools) => {
                    let mut chosen = false;
                    self.panel(ctx, Align2::LEFT_TOP, |ui, rects| {
                        let room = ui.ctx().content_rect().bottom() - MARGIN - 8.0;
                        list(ui, "tools", room - ui.cursor().top(), |ui| {
                            chosen = tools(ui, app, LIST_WIDTH, rects);
                        });
                    });
                    if chosen {
                        self.open = None;
                    }
                }
                Some(Panel::Gradient) => self.panel(ctx, Align2::LEFT_TOP, |ui, rects| {
                    let room = ui.ctx().content_rect().bottom() - MARGIN - 8.0;
                    list(ui, "gradient", room - ui.cursor().top(), |ui| {
                        gradient_panel(ui, app, rects);
                    });
                }),
                Some(Panel::Stroke) | None => {}
            }
            if let Some(stats) = &info.stats {
                let left_open = matches!(
                    self.open,
                    Some(Panel::Brushes | Panel::File | Panel::Tools | Panel::Gradient)
                );
                let (align, offset) = if left_open {
                    (Align2::RIGHT_BOTTOM, vec2(-MARGIN, -MARGIN))
                } else {
                    (Align2::LEFT_BOTTOM, vec2(MARGIN, -MARGIN))
                };
                area("stats", align, offset)
                    .order(egui::Order::Foreground)
                    .show(ctx, |ui| {
                        surface(ui).show(ui, |ui| show_stats(ui, app, info, stats));
                    });
            }
        }
        if self.interface == Interface::Desktop || gallery.is_some() {
            let above = match app.mode() {
                ToolMode::Adjust => 225.0,
                ToolMode::Crop | ToolMode::Gradient => 190.0,
                _ if has_tool_bar(app) => 150.0,
                _ => 40.0,
            };
            let bar = self.rects.get("tool bar");
            let bar = bar.map_or(0.0, |bar| ctx.content_rect().bottom() - bar.top() + 10.0);
            let above = bar.max(above);
            self.show_notice(ctx, Align2::CENTER_BOTTOM, -above);
        }
    }

    /// Panels on the same side are in front of it, on the desktop.
    fn text_is_hidden(&self) -> bool {
        matches!(self.open, Some(Panel::File | Panel::Brushes | Panel::Tools))
    }

    /// Beside panels that are on the other side.
    fn text_window(&mut self, ctx: &egui::Context, app: &mut App) {
        if self.text_is_hidden() || app.texting().is_none() {
            return;
        }
        let top = 2.0 * MARGIN + BUTTON + 16.0;
        let screen = ctx.content_rect();
        let scale = ctx.pixels_per_point();
        let left = PANEL_WIDTH + 2.0 * MARGIN + 28.0;
        app.show_text(
            Vec2::new(left, top) * scale,
            Vec2::new(screen.right() - 40.0, screen.bottom() - 40.0) * scale,
        );
        let mut color = false;
        area("text", Align2::LEFT_TOP, vec2(MARGIN, top)).show(ctx, |ui| {
            surface(ui).show(ui, |ui| {
                ui.set_width(PANEL_WIDTH);
                let room = screen.bottom() - MARGIN - 8.0 - ui.cursor().top();
                color = self.text_editor(ui, app, PANEL_WIDTH, room);
            });
        });
        if color {
            self.open = Some(Panel::Color);
        }
    }

    fn show_notice(&self, ctx: &egui::Context, side: Align2, offset: f32) {
        if let Some((text, _)) = &self.notice {
            area("notice", side, vec2(0.0, offset))
                .order(egui::Order::Tooltip)
                .interactable(false)
                .show(ctx, |ui| surface(ui).show(ui, |ui| ui.label(text)));
        }
    }

    fn question(&mut self, ctx: &egui::Context, app: &mut App, info: &UiInfo<'_>) {
        let Some(leave) = self.leaving.clone() else {
            return;
        };
        let mut answer = None;
        let btn_size = if self.interface == Interface::Tablet {
            vec2(104.0, 48.0)
        } else {
            vec2(84.0, BUTTON)
        };
        area("question", Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                surface(ui).inner_margin(16).show(ui, |ui| {
                    let text = format!("Save changes to {}?", info.document);
                    ui.label(egui::RichText::new(text).size(16.0));
                    ui.label("Otherwise they will be lost.");
                    ui.horizontal(|ui| {
                        let mut button = |name, text, request| {
                            let button = egui::Button::new(text).min_size(btn_size);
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
                    if info.gallery.is_some()
                        && button(ui, "gallery", Icon::Grid, false, true, "Gallery")
                    {
                        app.file(FileRequest::ShowGallery);
                    }
                    let open = self.open == Some(Panel::File);
                    if button(ui, "menu", Icon::Menu, open, true, "File") {
                        toggled = Some(Panel::File);
                    }
                    ui.separator();
                    if button(
                        ui,
                        "undo",
                        Icon::Undo,
                        false,
                        info.undo_steps > 0 || app.can_abandon(),
                        "Undo",
                    ) {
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
                    let hint = "Eraser. Press again to choose its brush";
                    if button(ui, "eraser", Icon::Eraser, erasing, true, hint) {
                        if erasing {
                            toggled = Some(Panel::Brushes);
                        } else {
                            app.set_mode(ToolMode::Erase);
                        }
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
                    let (icon, name, on) = tools_face(app);
                    let hint = if on {
                        name
                    } else {
                        "Select, move, fill, shapes, text"
                    };
                    if button(ui, "tools", icon, on, true, hint) {
                        toggled = Some(Panel::Tools);
                    }
                    ui.separator();
                    let opacity = app.opacity_name();
                    let brush = app.active_brush_mut();
                    let sizes = Brush::MIN_SIZE..=Brush::MAX_SIZE;
                    tray_slider(ui, "Size", &mut brush.size, sizes, true, |v| {
                        format!("{v:.0} px")
                    });
                    // In small windows, the buttons matter more.
                    let width = ui.ctx().content_rect().width();
                    if width >= WHOLE_TRAY - TRAY_SLIDER {
                        let value = &mut brush.opacity;
                        tray_slider(ui, opacity, value, 0.01..=1.0, false, percent);
                    }
                    let format = |v: f32| if v < 0.005 { "Off".into() } else { percent(v) };
                    let stabilizer = &mut app.stabilizer;
                    if width >= WHOLE_TRAY {
                        tray_slider(ui, "Stabilizer", stabilizer, 0.0..=1.0, false, format);
                    }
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
            Some(Panel::Tools) => "tools",
            Some(Panel::Gradient) => "gradient",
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
pub(crate) fn files(
    ui: &mut Ui,
    app: &mut App,
    info: &UiInfo<'_>,
    form: &mut CanvasForm,
    rects: &mut HashMap<&'static str, Rect>,
) -> bool {
    let look = look(ui);
    let mut chosen = None;
    let kept = info.gallery.is_some_and(|gallery| gallery.kept);
    let mark = match (info.unsaved, kept) {
        // It will be, without anyone doing anything.
        (true, false) => ", not saved",
        _ => "",
    };
    ui.label(egui::RichText::new(format!("{}{mark}", info.document)).strong());
    let CanvasSize { width, height } = app.canvas;
    ui.label(format!("{width} x {height} pixels"));
    if look.tablet && kept {
        ui.label(egui::RichText::new("Saves by itself").size(13.0).color(DIM));
    }
    ui.separator();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.spacing_mut().button_padding.x = 2.0;
        let quarter = vec2(((look.list - 12.0) / 4.0).floor(), look.entry);
        for (name, text, hint, request) in [
            (
                "copy",
                "Copy",
                "What is selected, or the layer, for other apps too",
                FileRequest::Copy(Copying::Layer),
            ),
            (
                "cut",
                "Cut",
                "Copy it and take it away here",
                FileRequest::Copy(Copying::Cut),
            ),
            (
                "copy all",
                "Copy all",
                "The picture as you see it",
                FileRequest::Copy(Copying::All),
            ),
            (
                "paste",
                "Paste",
                "A picture from here or another app",
                FileRequest::Paste,
            ),
        ] {
            let button = egui::Button::new(text).min_size(quarter);
            let response = ui.add(button).on_hover_text(hint);
            rects.insert(name, response.rect);
            if response.clicked() {
                chosen = Some(request);
            }
        }
    });
    let save_as = if kept { "Save a copy..." } else { "Save as..." };
    let mut entries = vec![
        ("open", "Open...", FileRequest::ChooseFile),
        ("save", "Save", FileRequest::Save),
        ("save as", save_as, FileRequest::SaveAs),
        ("export", "Export as PNG...", FileRequest::Export),
        (
            "export photoshop",
            "Export as Photoshop file...",
            FileRequest::ExportPhotoshop,
        ),
        ("add picture", "Add a picture...", FileRequest::AddPicture),
        (
            "reference",
            "Reference picture...",
            FileRequest::ChooseReference,
        ),
        ("timelapse", "Timelapse...", FileRequest::ShowTimelapse),
        ("overview", "Artwork overview", FileRequest::ShowOverview),
    ];
    if info.gallery.is_some() && !kept {
        entries.push(("keep", "Add to the gallery", FileRequest::Keep));
    }
    if app.can_share {
        entries.insert(4, ("share", "Share...", FileRequest::Share));
    }
    // Fingers need so much room that some have to share a row.
    let beside = ["save as", "share", "reference", "overview"];
    let mut rows: Vec<Vec<_>> = Vec::new();
    for entry in entries {
        match rows.last_mut() {
            Some(row) if look.tablet && beside.contains(&entry.0) => row.push(entry),
            _ => rows.push(vec![entry]),
        }
    }
    for row in rows {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let width = (look.list + 4.0) / row.len() as f32 - 4.0;
            for (name, text, request) in row {
                // Without what grows, the text would be in the middle.
                let text = (text, egui::Atom::grow());
                let button =
                    egui::Button::selectable(false, text).min_size(vec2(width, look.entry));
                let response = ui.add(button);
                rects.insert(name, response.rect);
                if response.clicked() {
                    chosen = Some(request);
                }
            }
        });
    }
    ui.separator();
    let button =
        egui::Button::selectable(false, "New canvas...").min_size(vec2(look.list, look.entry));
    let new = ui.add(button);
    rects.insert("new canvas", new.rect);
    if new.clicked() {
        form.open();
    }
    let finished = chosen.is_some() || new.clicked();
    chosen.into_iter().for_each(|request| app.file(request));
    finished
}

fn brushes(
    ui: &mut Ui,
    app: &mut App,
    info: &UiInfo<'_>,
    strokes: &mut Strokes,
    rects: &mut HashMap<&'static str, Rect>,
) {
    let tool = app.mode().chosen_brush();
    if let Some(tool) = tool {
        let text = match tool {
            OwnBrush::Eraser => "Erase with",
            OwnBrush::Smudge => "Smudge with",
            OwnBrush::Blur => "Blur with",
            OwnBrush::Liquify => "Liquify",
        };
        ui.label(egui::RichText::new(text).strong());
    }
    let actions = |ui: &mut Ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let mut button = |ui: &mut Ui, name, text, hint: &str| {
            let response = ui.button(text).on_hover_text(hint);
            rects.insert(name, response.rect);
            response.clicked()
        };
        let hint = crate::brush_view::IMPORT_HINT;
        if button(ui, "import", "Import...", hint) {
            app.file(FileRequest::Import);
        }
        if button(ui, "export brush", "Export...", "This brush, to share it") {
            app.file(FileRequest::ExportBrush);
        }
        if button(ui, "copy brush", "Copy", "Make another one like this") {
            app.shelf.duplicate();
        }
        let id = app.shelf.id();
        let (response, confirmed) = remove_button(ui, ("brush", id.0));
        rects.insert("remove brush", response.rect);
        if confirmed {
            app.shelf.remove();
        }
    };
    if tool.is_none() {
        ui.horizontal(actions);
        maker_buttons(ui, app, PANEL_WIDTH, 32.0, rects);
    }
    if info.gallery.is_some() && tool.is_none() {
        let button = egui::Button::new("All brushes...").min_size(vec2(PANEL_WIDTH, 32.0));
        let response = ui.add(button);
        rects.insert("all brushes", response.rect);
        if response.clicked() {
            app.file(FileRequest::ShowBrushes);
        }
    }
    search(ui, app, rects);
    let room = ui.ctx().content_rect().bottom() - MARGIN - 8.0 - ui.cursor().top();
    list(ui, "brush list", room * 0.45, |ui| {
        choose_brush(ui, app, strokes, rects);
    });
    ui.separator();
    let room = ui.ctx().content_rect().bottom() - MARGIN - 8.0 - ui.cursor().top();
    list(ui, "brush settings", room, |ui| {
        if tool.is_none() {
            folder_choice(ui, app, rects);
            tip_settings(ui, app, rects);
        }
        brush_settings(ui, app.listed_brush_mut(), rects);
        crate::maker::panel_settings(ui, app, rects);
    });
}

/// To change the chosen brush, and to make a new one.
pub(crate) fn maker_buttons(
    ui: &mut Ui,
    app: &mut App,
    width: f32,
    height: f32,
    rects: &mut HashMap<&'static str, Rect>,
) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let size = vec2((width - 8.0) * 0.5, height);
        for (new, text, name) in [
            (false, "Edit brush...", "edit brush"),
            (true, "New brush...", "new brush"),
        ] {
            let response = ui.add(egui::Button::new(text).min_size(size));
            rects.insert(name, response.rect);
            if response.clicked() {
                app.open_maker(new);
            }
        }
    });
}

/// Scrolls if it would get higher than `height`.
pub(crate) fn list(ui: &mut Ui, name: &'static str, height: f32, content: impl FnOnce(&mut Ui)) {
    let height = height.max(64.0);
    egui::ScrollArea::vertical()
        .id_salt(name)
        .scroll_source(egui::scroll_area::ScrollSource::ALL)
        // Without a minimum it stays as low as the panel was when it opened.
        .min_scrolled_height(height)
        .max_height(height)
        .show(ui, content);
}

/// Has to be pressed twice, as there is no way back. The second time it returns true.
pub(crate) fn remove_button(ui: &mut Ui, what: impl egui::AsIdSalt) -> (Response, bool) {
    let id = egui::Id::unique("remove").with(what);
    let sure = ui.data(|d| d.get_temp(id)).unwrap_or(false);
    let response = ui.button(if sure { "Sure?" } else { "Delete" });
    let clicked = response.clicked();
    let elsewhere = ui.input(|i| i.pointer.any_click()) && !clicked;
    ui.data_mut(|d| d.insert_temp(id, sure != clicked && !elsewhere));
    if clicked {
        ui.ctx().request_repaint();
    }
    (response, sure && clicked)
}

pub(crate) fn tip_settings(ui: &mut Ui, app: &mut App, rects: &mut HashMap<&'static str, Rect>) {
    let brush = app.shelf.brush();
    let is_plain = brush.tip.is_none() && brush.missing_tip.is_none();
    if brush.missing_tip.is_some() {
        ui.label("The picture of its tip did not come along. Until you add one, it is round.");
    }
    ui.horizontal(|ui| {
        if !is_plain && ui.button("Round tip").clicked() {
            let brush = app.shelf.brush_mut();
            (brush.tip, brush.missing_tip) = (None, None);
        }
        let response = ui
            .button("Tip from picture...")
            .on_hover_text("A PNG with one stamp of the brush");
        rects.insert("choose tip", response.rect);
        if response.clicked() {
            app.file(FileRequest::ChooseTip);
        }
    });
}

pub(crate) fn brush_settings(
    ui: &mut Ui,
    brush: &mut Brush,
    rects: &mut HashMap<&'static str, Rect>,
) {
    let times = |v: f32| format!("{v:.1} x");
    let mut setting =
        |ui: &mut Ui, label, value: &mut f32, range, format: &dyn Fn(f32) -> String| {
            let response = swipeable_setting(ui, label, value, range, format);
            rects.insert(label, response.rect);
            response
        };
    let heading = |ui: &mut Ui, text| ui.label(egui::RichText::new(text).strong());
    setting(ui, "Stabilizer", &mut brush.stabilizer, 0.0..=1.0, &percent);
    setting(ui, "Thin start", &mut brush.taper_start, 0.0..=10.0, &times);
    setting(ui, "Thin end", &mut brush.taper_end, 0.0..=10.0, &times);
    setting(ui, "Flow", &mut brush.flow, 0.01..=1.0, &percent);
    setting(ui, "Spacing", &mut brush.spacing, 0.01..=2.0, &percent);
    heading(ui, "Tip");
    if brush.tip.is_none() {
        setting(ui, "Hardness", &mut brush.hardness, 0.0..=1.0, &percent);
    }
    setting(ui, "Round", &mut brush.roundness, 0.05..=1.0, &percent);
    let mut degrees = brush.angle.to_degrees();
    let turned = |v: f32| format!("{v:.0}\u{b0}");
    if setting(ui, "Angle", &mut degrees, -180.0..=180.0, &turned).changed() {
        brush.angle = degrees.to_radians();
    }
    ui.horizontal(|ui| {
        for (follow, name) in [
            (Follow::Nothing, "Fixed"),
            (Follow::Stroke, "Along stroke"),
            (Follow::Pen, "With pen"),
        ] {
            if toggle_button(ui, brush.follow == follow, name, egui::Vec2::ZERO).clicked() {
                brush.follow = follow;
            }
        }
    });
    setting(ui, "Grain", &mut brush.grain, 0.0..=1.0, &percent);
    heading(ui, "Variation");
    setting(ui, "Scatter", &mut brush.scatter, 0.0..=3.0, &percent);
    let mut count = brush.count as f32;
    let dabs = |v: f32| format!("{v:.0}");
    if setting(ui, "Count", &mut count, 1.0..=16.0, &dabs).changed() {
        brush.count = count.round() as u32;
    }
    setting(ui, "Size", &mut brush.size_jitter, 0.0..=1.0, &percent);
    setting(ui, "Turning", &mut brush.angle_jitter, 0.0..=1.0, &percent);
    setting(ui, "Strength", &mut brush.flow_jitter, 0.0..=1.0, &percent);
}

/// Where to choose a colour. Returns the new one.
pub(crate) fn color_area(ui: &mut Ui, mut color: Hsv, size: egui::Vec2) -> Hsv {
    let look = look(ui);
    let shades = drag_area(ui, size, |at| {
        (color.s, color.v) = (at.x, 1.0 - at.y);
    });
    let hues = drag_area(ui, vec2(size.x, look.hues), |at| color.h = at.x);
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
    mark(shades.lerp_inside(vec2(color.s, 1.0 - color.v)), look.mark);
    mark(hues.lerp_inside(vec2(color.h, 0.5)), look.mark);
    color
}

pub(crate) fn colors(ui: &mut Ui, app: &mut App) {
    let look = look(ui);
    let color = color_area(ui, app.hsv(), vec2(look.panel, look.shades));
    if color != app.hsv() {
        app.set_color(color);
    }

    ui.horizontal(|ui| {
        swatch(ui, app.color(), vec2(BUTTON, 28.0), false);
        let [r, g, b] = app.color().map(|v| (v * 255.0).round() as u8);
        ui.monospace(format!("#{r:02X}{g:02X}{b:02X}"));
    });
    if !app.recent_colors().is_empty() {
        ui.label("Recent");
        let recent = app.recent_colors().to_vec();
        ui.horizontal_wrapped(|ui| {
            if look.tablet {
                ui.spacing_mut().item_spacing = vec2(2.0, 2.0);
            }
            for color in recent {
                if swatch(ui, color, vec2(look.swatch, look.swatch), false).clicked() {
                    app.set_rgb(color);
                }
            }
        });
    }
    if !app.shelf.palettes.is_empty() {
        ui.separator();
        if look.tablet {
            palettes(ui, app);
        } else {
            let room = ui.ctx().content_rect().bottom() - MARGIN - 8.0 - ui.cursor().top();
            list(ui, "palettes", room, |ui| palettes(ui, app));
        }
    }
}

fn palettes(ui: &mut Ui, app: &mut App) {
    let look = look(ui);
    let (mut chosen, mut removed) = (None, None);
    for (index, palette) in app.shelf.palettes.iter().enumerate() {
        ui.horizontal(|ui| {
            ui.label(&palette.name);
            if remove_button(ui, ("palette", index)).1 {
                removed = Some(index);
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.set_max_width(look.list);
            if look.tablet {
                ui.spacing_mut().item_spacing = vec2(2.0, 2.0);
            }
            for color in &palette.colors {
                let color = color.map(|v| v as f32 / 255.0);
                if swatch(ui, color, vec2(look.swatch, look.swatch), false).clicked() {
                    chosen = Some(color);
                }
            }
        });
    }
    if let Some(color) = chosen {
        app.set_rgb(color);
    }
    if let Some(index) = removed {
        app.shelf.palettes.remove(index);
    }
}

fn layers(
    ui: &mut Ui,
    app: &mut App,
    stack: &LayerStack,
    pictures: &mut LayerPictures,
    rects: &mut HashMap<&'static str, Rect>,
) {
    layer_actions(ui, app, stack, rects);
    ui.separator();
    let mut finished = layer_settings(ui, app, stack, rects);
    ui.separator();
    let height = ui.ctx().content_rect().height() * 0.45;
    finished |= layer_list(ui, app, stack, height, pictures, rects);
    if finished {
        app.layer(LayerOp::Commit);
    }
}

pub(crate) fn layer_actions(
    ui: &mut Ui,
    app: &mut App,
    stack: &LayerStack,
    rects: &mut HashMap<&'static str, Rect>,
) {
    let look = look(ui);
    let active = stack.active();
    let index = stack.index_of(active.id).expect("the active layer exists");
    let count = stack.layers().len();
    // Folders go with everything in them.
    let own = stack.range(index).len();
    let spots = [true, false].map(|up| stack.next_spot(active.id, up));
    let [above, below] = spots.map(|spot| spot.filter(|s| stack.can_move(active.id, *s)));
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        let mut button = |name, icon, word, enabled, hint: &str| {
            let response = if look.tablet {
                labelled_icon(ui, icon, word, vec2(48.0, 56.0), false, enabled)
            } else {
                icon_button(ui, icon, false, enabled).on_hover_text(hint)
            };
            rects.insert(name, response.rect);
            response.clicked()
        };
        if button(
            "add layer",
            Icon::Add,
            "Add",
            count < LayerStack::MAX_LAYERS,
            "New layer",
        ) {
            app.layer(LayerOp::Add);
        }
        let room = count + own <= LayerStack::MAX_LAYERS;
        if button("duplicate", Icon::Duplicate, "Copy", room, "Duplicate") {
            app.layer(LayerOp::Duplicate);
        }
        let can_merge = stack.can_merge_down(active.id);
        let hint = if active.is_folder() {
            "Merge the folder into one layer"
        } else {
            "Merge down"
        };
        if button("merge", Icon::Merge, "Merge", can_merge, hint) {
            app.layer(LayerOp::MergeDown);
        }
        let can_clear = stack.surface() != Surface::Folder;
        if button("clear", Icon::Clear, "Clear", can_clear, "Clear") {
            app.layer(LayerOp::Clear);
        }
        if button("delete", Icon::Delete, "Delete", count > own, "Delete") {
            app.layer(LayerOp::Remove);
        }
        for (name, icon, word, spot, hint) in [
            ("up", Icon::Up, "Up", above, "Move up"),
            ("down", Icon::Down, "Down", below, "Move down"),
        ] {
            if button(name, icon, word, spot.is_some(), hint)
                && let Some(spot) = spot
            {
                app.layer(LayerOp::Move(active.id, spot));
            }
        }
    });
    folder_and_mask(ui, app, stack, rects);
}

pub(crate) fn layer_settings(
    ui: &mut Ui,
    app: &mut App,
    stack: &LayerStack,
    rects: &mut HashMap<&'static str, Rect>,
) -> bool {
    let look = look(ui);
    let active = stack.active();
    let mut edited = active.clone();
    // Folders have no paint of their own.
    let can_lock = !active.is_folder();
    let mut finished = false;
    ui.horizontal(|ui| {
        ui.label("Blend");
        let menu = egui::ComboBox::from_id_salt("blend mode")
            .selected_text(blend_text(&edited))
            .width(if look.tablet { 240.0 } else { 180.0 })
            .height(420.0)
            .show_ui(ui, |ui| blend_choices(ui, &mut edited));
        rects.insert("blend", menu.response.rect);
    });
    let response = if look.tablet {
        swipeable_setting(ui, "Opacity", &mut edited.opacity, 0.0..=1.0, percent)
    } else {
        setting(ui, "Opacity", &mut edited.opacity, 0.0..=1.0, percent)
    };
    rects.insert("layer opacity", response.rect);
    let dragging = response.dragged();
    finished |= response.drag_stopped();
    if look.tablet {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let half = ((look.panel - 8.0) * 0.5).floor();
            let width = if can_lock { half } else { look.panel };
            let clip = toggle_button(ui, edited.clip, "Clip to below", vec2(width, 48.0));
            rects.insert("clip", clip.rect);
            if clip.clicked() {
                edited.clip = !edited.clip;
            }
            if !can_lock {
                return;
            }
            let lock = toggle_button(ui, edited.lock_alpha, "Lock shape", vec2(half, 48.0));
            rects.insert("lock shape", lock.rect);
            if lock.clicked() {
                edited.lock_alpha = !edited.lock_alpha;
            }
        });
        ui.label(
            egui::RichText::new(settings_hint(&edited))
                .size(12.5)
                .color(DIM),
        );
    } else {
        ui.horizontal(|ui| {
            if toggle_button(ui, edited.clip, "Clip to below", egui::Vec2::ZERO)
                .on_hover_text("Only show where the layer below has paint")
                .clicked()
            {
                edited.clip = !edited.clip;
            }
            if can_lock
                && toggle_button(ui, edited.lock_alpha, "Lock shape", egui::Vec2::ZERO)
                    .on_hover_text("Paint only where this layer already has paint")
                    .clicked()
            {
                edited.lock_alpha = !edited.lock_alpha;
            }
        });
    }
    if edited != *active {
        app.layer(LayerOp::Update(edited));
        finished |= !dragging;
    }
    finished
}

/// Returns whether anything changed.
pub(crate) fn background(
    ui: &mut Ui,
    app: &mut App,
    background: Background,
    rects: &mut HashMap<&'static str, Rect>,
) -> bool {
    let look = look(ui);
    let mut new = background;
    ui.horizontal(|ui| {
        let icon = if background.visible {
            Icon::Shown
        } else {
            Icon::Hidden
        };
        if look.tablet {
            let (eye_rect, eye) = ui.allocate_exact_size(vec2(look.row, look.row), Sense::click());
            if eye.hovered() || eye.is_pointer_button_down_on() {
                ui.painter()
                    .rect_filled(eye_rect, CornerRadius::same(10), RAISED);
            }
            icons::paint(ui.painter(), eye_rect.shrink(17.0), icon, TEXT);
            if eye.clicked() {
                new.visible = !background.visible;
            }
            ui.label("Background");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let btn = ui.add(egui::Button::new("Use my colour").min_size(vec2(0.0, 48.0)));
                rects.insert("paper color", btn.rect);
                if btn.clicked() {
                    new.color = app.color();
                }
                if swatch(ui, background.color, vec2(48.0, 48.0), false).clicked() {
                    new.color = app.color();
                }
            });
        } else {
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
        }
    });
    if new != background {
        app.layer(LayerOp::Background(new));
    }
    new != background
}

pub(crate) fn show_stats(ui: &mut Ui, app: &App, info: &UiInfo<'_>, stats: &StatsInfo<'_>) {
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
    // Keep scrollbars floating so they take no room, but subtly visible whenever a list overflows.
    style.spacing.scroll.dormant_handle_opacity = 0.45;
    style.spacing.scroll.dormant_background_opacity = 0.0;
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

pub(crate) fn surface(ui: &Ui) -> egui::Frame {
    surface_frame().shadow(ui.visuals().popup_shadow)
}

pub(crate) fn surface_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0, RAISED))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(8)
}

pub(crate) fn icon_button(ui: &mut Ui, icon: Icon, on: bool, enabled: bool) -> Response {
    let look = look(ui);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(look.icon_button, sense);
    if on || (enabled && response.hovered()) {
        let fill = if on { ACCENT } else { RAISED };
        ui.painter().rect_filled(rect, CornerRadius::same(10), fill);
    }
    let color = match (on, enabled) {
        (true, _) => Color32::from_rgb(40, 24, 14),
        (_, true) => TEXT,
        _ => TEXT.gamma_multiply(0.3),
    };
    icons::paint(ui.painter(), rect.shrink(look.icon_margin), icon, color);
    response
}

pub(crate) fn labelled_icon(
    ui: &mut Ui,
    icon: Icon,
    word: &str,
    size: egui::Vec2,
    on: bool,
    enabled: bool,
) -> Response {
    paint_labelled_icon(ui, icon, word, size, on, enabled)
}

/// A toggle or choice button that stays visibly bordered even when off so it reads as clickable.
pub(crate) fn toggle_button(
    ui: &mut Ui,
    on: bool,
    text: impl Into<egui::WidgetText>,
    min_size: egui::Vec2,
) -> Response {
    let fill = if on {
        ACCENT.gamma_multiply(0.38)
    } else {
        RAISED.gamma_multiply(0.55)
    };
    let stroke = if on {
        Stroke::new(1.2, ACCENT)
    } else {
        Stroke::new(1.0, RAISED)
    };
    ui.add(
        egui::Button::new(text)
            .fill(fill)
            .stroke(stroke)
            .min_size(min_size),
    )
}

pub(crate) fn swatch(ui: &mut Ui, color: [f32; 3], size: egui::Vec2, selected: bool) -> Response {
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
pub(crate) fn tray_slider(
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
pub(crate) fn setting(
    ui: &mut Ui,
    label: &str,
    value: &mut f32,
    range: RangeInclusive<f32>,
    format: impl Fn(f32) -> String,
) -> Response {
    let look = look(ui);
    ui.horizontal(|ui| {
        let label_height = if look.tablet { look.touch } else { 24.0 };
        let (rect, _) = ui.allocate_exact_size(vec2(look.label, label_height), Sense::hover());
        let font = egui::TextStyle::Body.resolve(ui.style());
        ui.painter()
            .text(rect.left_center(), Align2::LEFT_CENTER, label, font, TEXT);
        ui.spacing_mut().slider_width = look.slider;
        if look.tablet {
            ui.spacing_mut().interact_size.y = look.slider_height;
        }
        let response = ui.add(
            egui::Slider::new(value, range)
                // Showing a brush must not change it.
                .clamping(egui::SliderClamping::Edits)
                .show_value(false)
                .trailing_fill(true),
        );
        ui.label(format(*value));
        response
    })
    .inner
}

/// What a press on a slider in a list turned out to be.
#[derive(Clone, Copy, PartialEq)]
enum Swipe {
    Undecided,
    Scrolls,
    Slides,
}

/// A [`setting`] inside a list that scrolls: swiping up or down over it with a finger or pen
/// moves the list and leaves the value alone.
pub(crate) fn swipeable_setting(
    ui: &mut Ui,
    label: &str,
    value: &mut f32,
    range: RangeInclusive<f32>,
    format: impl Fn(f32) -> String,
) -> Response {
    let look = look(ui);
    let slider = setting(ui, label, value, range.clone(), format);
    // In front of the slider, which would jump to the finger right away.
    let id = slider.id.with("swipe");
    let hit = if look.tablet {
        let pad = ((look.touch - slider.rect.height()) * 0.5).max(0.0);
        slider.rect.expand2(vec2(0.0, pad))
    } else {
        slider.rect
    };
    let mut response = ui.interact(hit, id, Sense::click_and_drag());
    let held = response.is_pointer_button_down_on();
    if !held && !response.clicked() {
        ui.data_mut(|d| d.remove::<Swipe>(id));
        return response;
    }
    let (touch, pos, origin, moved) = ui.input(|i| {
        let p = &i.pointer;
        (
            i.any_touches(),
            p.interact_pos(),
            p.press_origin(),
            p.delta(),
        )
    });
    let mut swipe = if touch || !held {
        ui.data(|d| d.get_temp(id)).unwrap_or(Swipe::Undecided)
    } else {
        Swipe::Slides
    };
    let mut scroll = moved.y;
    if held
        && swipe == Swipe::Undecided
        && let (Some(pos), Some(origin)) = (pos, origin)
        && (pos - origin).length() > 6.0
    {
        let way = pos - origin;
        swipe = if way.y.abs() > way.x.abs() {
            scroll = way.y;
            Swipe::Scrolls
        } else {
            Swipe::Slides
        };
    }
    ui.data_mut(|d| d.insert_temp(id, swipe));
    if swipe == Swipe::Scrolls {
        ui.scroll_with_delta_animation(vec2(0.0, scroll), egui::style::ScrollAnimation::none());
    } else if (swipe == Swipe::Slides || response.clicked())
        && let Some(pos) = pos
    {
        // The handle stops where its edge meets the end of the slider.
        let ends = slider.rect.x_range().shrink(slider.rect.height() * 0.3);
        let new = egui::remap_clamp(pos.x, ends, range);
        if new != *value {
            *value = new;
            response.mark_changed();
            ui.ctx().request_repaint();
        }
    }
    response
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

pub(crate) fn color32(color: [f32; 3]) -> Color32 {
    let [r, g, b] = color.map(|v| (v * 255.0).round() as u8);
    Color32::from_rgb(r, g, b)
}

pub(crate) fn percent(value: f32) -> String {
    format!("{:.0}%", value * 100.0)
}

pub(crate) fn blend_name(mode: BlendMode) -> &'static str {
    match mode {
        BlendMode::Normal => "Normal",
        BlendMode::Darken => "Darken",
        BlendMode::Multiply => "Multiply",
        BlendMode::ColorBurn => "Colour burn",
        BlendMode::Lighten => "Lighten",
        BlendMode::Screen => "Screen",
        BlendMode::ColorDodge => "Colour dodge",
        BlendMode::Add => "Add",
        BlendMode::Overlay => "Overlay",
        BlendMode::SoftLight => "Soft light",
        BlendMode::HardLight => "Hard light",
        BlendMode::Difference => "Difference",
        BlendMode::Exclusion => "Exclusion",
        BlendMode::Hue => "Hue",
        BlendMode::Saturation => "Saturation",
        BlendMode::Color => "Colour",
        BlendMode::Luminosity => "Luminosity",
        BlendMode::LinearBurn => "Linear burn",
        BlendMode::DarkerColor => "Darker colour",
        BlendMode::LighterColor => "Lighter colour",
        BlendMode::VividLight => "Vivid light",
        BlendMode::LinearLight => "Linear light",
        BlendMode::PinLight => "Pin light",
        BlendMode::HardMix => "Hard mix",
        BlendMode::Subtract => "Subtract",
        BlendMode::Divide => "Divide",
    }
}
