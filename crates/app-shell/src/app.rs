use crate::{FileRequest, Shelf};
use brush_engine::{Brush, Dab, Paint, Stroke, StrokePoint, predict};
use core_engine::{
    Background, CanvasSize, Hsv, InputSample, Layer, LayerId, Phase, PointerButton, Tool,
    ViewTransform,
};
use glam::Vec2;
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// A palm often lands just before the pen comes into range or just after it leaves.
pub(crate) const PALM_GUARD: Duration = Duration::from_millis(300);
/// All fingers of a tap must be up again within this time.
const TAP_TIME: Duration = Duration::from_millis(300);
/// A second finger this soon after the first means a gesture, not a stroke.
const GESTURE_GRACE: Duration = Duration::from_millis(250);
/// Movement, in points, before fingers count as dragging rather than tapping.
const SLOP: f32 = 10.0;
const RECENT_COLORS: usize = 14;

#[derive(Clone, Copy, Debug)]
pub enum InputEvent {
    Pointer(InputSample),
    /// `steps` is in wheel notches; positive scrolls up.
    Wheel {
        pos: Vec2,
        steps: f32,
        rotate: bool,
    },
    Action(Action),
    Key(KeyPress),
    /// The mouse is no longer over the window.
    PointerLeft,
    /// Pick colours for as long as this is held.
    HoldPicker(bool),
}

/// Goes to the text field that is being edited, if there is one. Otherwise it is a shortcut.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyPress {
    pub text: Option<char>,
    pub key: Option<EditKey>,
    pub shift: bool,
    pub action: Option<Action>,
}

/// Keys that do something in a text field besides typing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditKey {
    Backspace,
    Delete,
    Left,
    Right,
    Home,
    End,
    Enter,
    Escape,
    Tab,
}

/// Everything the UI or a shortcut can ask for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    FitView,
    ActualSize,
    ResetRotation,
    ToggleStats,
    ToggleUi,
    Undo,
    Redo,
    /// Leave the eraser, or switch to the next brush if already painting.
    NextBrush,
    UseEraser,
    PickColor,
    OpenFile,
    Save,
    SaveAs,
    Export,
    BiggerBrush,
    SmallerBrush,
}

/// Work for the canvas, in order.
#[derive(Clone, Debug, PartialEq)]
pub enum CanvasOp {
    Begin(Paint),
    Dabs(Vec<Dab>),
    End,
    Cancel,
    Undo,
    Redo,
    /// Read the colour at a canvas position and pass it to [`App::set_rgb`].
    Pick(Vec2),
    Layer(LayerOp),
}

/// Changes to the layers. Those without an id are about the active one.
#[derive(Clone, Debug, PartialEq)]
pub enum LayerOp {
    Select(LayerId),
    Add,
    Duplicate,
    Remove,
    Clear,
    MergeDown,
    MoveTo(usize),
    /// Replace the settings of the layer with the same id.
    Update(Layer),
    Background(Background),
    /// The changes since the last one of these are a single undo step.
    Commit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolMode {
    Paint,
    Erase,
    Pick,
}

/// Whether single fingers paint on the canvas.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum FingerPaint {
    /// Fingers paint until a pen has been seen in this run.
    #[default]
    UntilPen,
    Always,
    Never,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct PenStatus {
    pub last_seen: Option<Duration>,
    pub samples_per_second: f64,
    pub pressure: f32,
    /// Radians from perpendicular.
    pub tilt: f32,
}

struct Finger {
    id: u64,
    /// Up to where movement has been applied to the view.
    pos: Vec2,
    latest: Vec2,
}

/// From the first finger down until the last one is up.
struct TouchGesture {
    started: Duration,
    most_fingers: usize,
    moved: bool,
}

struct Navigation {
    id: u64,
    rotate: bool,
    pos: Vec2,
}

struct Drawing {
    pointer_id: u64,
    tool: Tool,
    started: Duration,
    stroke: Stroke,
    /// Recent samples, for prediction.
    recent: Vec<StrokePoint>,
}

/// Application state. Owns no GPU or platform resources.
pub struct App {
    pub canvas: CanvasSize,
    pub view: ViewTransform,
    pub show_ui: bool,
    /// The gallery is in front of the canvas.
    pub in_gallery: bool,
    pub show_stats: bool,
    /// Whether the active layer can be seen. Nobody means to draw on one that cannot.
    pub layer_visible: bool,
    pub pen: PenStatus,
    pub shelf: Shelf,
    pub finger_paint: FingerPaint,
    /// Pixels left clear around the fitted canvas: left, top, right, bottom.
    pub fit_inset: [f32; 4],
    eraser: Brush,
    erasing: bool,
    color: Hsv,
    /// Newest first.
    recent_colors: Vec<[f32; 3]>,
    /// The next press picks a colour.
    picking: bool,
    holding_picker: bool,
    /// The pointer that is picking right now.
    picker: Option<u64>,
    notice: Option<&'static str>,
    file_requests: Vec<FileRequest>,
    viewport: Vec2,
    pixels_per_point: f32,
    fingers: Vec<Finger>,
    touch: Option<TouchGesture>,
    navigation: Option<Navigation>,
    drawing: Option<Drawing>,
    /// Something was painted since the last check.
    painted: bool,
    ops: Vec<CanvasOp>,
    /// Keep fitting the canvas on resize until the user moves the view.
    auto_fit: bool,
}

impl App {
    pub fn new(canvas: CanvasSize) -> Self {
        let viewport = Vec2::splat(1.0);
        Self {
            canvas,
            view: ViewTransform::fit(canvas, viewport),
            show_ui: true,
            in_gallery: false,
            show_stats: false,
            layer_visible: true,
            pen: PenStatus::default(),
            shelf: Shelf::default(),
            finger_paint: FingerPaint::default(),
            fit_inset: [0.0; 4],
            eraser: Brush::eraser(),
            erasing: false,
            color: Hsv {
                h: 0.64,
                s: 0.44,
                v: 0.16,
            },
            recent_colors: Vec::new(),
            picking: false,
            holding_picker: false,
            picker: None,
            notice: None,
            file_requests: Vec::new(),
            viewport,
            pixels_per_point: 1.0,
            fingers: Vec::new(),
            touch: None,
            navigation: None,
            drawing: None,
            painted: false,
            ops: Vec::new(),
            auto_fit: true,
        }
    }

    pub fn ui_shown(&self) -> bool {
        self.show_ui || self.in_gallery
    }

    pub fn viewport(&self) -> Vec2 {
        self.viewport
    }

    pub fn set_viewport(&mut self, size: Vec2, pixels_per_point: f32) {
        if self.auto_fit {
            self.view = self.fitted(size);
        } else {
            self.view.pan += (size - self.viewport) * 0.5;
        }
        self.viewport = size;
        self.pixels_per_point = pixels_per_point;
    }

    /// Update the clear margins around the fitted canvas. Refits if the user has not moved it.
    pub fn set_fit_inset(&mut self, inset: [f32; 4]) {
        if self.fit_inset != inset {
            self.fit_inset = inset;
            if self.auto_fit {
                self.view = self.fitted(self.viewport);
            }
        }
    }

    fn fitted(&self, viewport: Vec2) -> ViewTransform {
        let [left, top, right, bottom] = self.fit_inset;
        if self.fit_inset == [0.0; 4] {
            return ViewTransform::fit(self.canvas, viewport);
        }
        let room = (viewport - Vec2::new(left + right, top + bottom)).max(Vec2::ONE);
        let mut view = ViewTransform::fit(self.canvas, room);
        view.pan += Vec2::new(left, top);
        view
    }

    pub fn active_brush(&self) -> &Brush {
        if self.erasing {
            &self.eraser
        } else {
            self.shelf.brush()
        }
    }

    pub fn active_brush_mut(&mut self) -> &mut Brush {
        if self.erasing {
            &mut self.eraser
        } else {
            self.shelf.brush_mut()
        }
    }

    pub fn choose_brush(&mut self, index: usize) {
        self.shelf.choose(index);
        self.set_mode(ToolMode::Paint);
    }

    pub fn mode(&self) -> ToolMode {
        if self.picking || self.holding_picker {
            ToolMode::Pick
        } else if self.erasing {
            ToolMode::Erase
        } else {
            ToolMode::Paint
        }
    }

    pub fn set_mode(&mut self, mode: ToolMode) {
        self.picking = mode == ToolMode::Pick;
        if !self.picking {
            self.erasing = mode == ToolMode::Erase;
        }
    }

    /// sRGB-encoded.
    pub fn color(&self) -> [f32; 3] {
        self.color.to_rgb()
    }

    pub fn hsv(&self) -> Hsv {
        self.color
    }

    pub fn set_color(&mut self, color: Hsv) {
        self.color = color;
    }

    pub fn set_rgb(&mut self, color: [f32; 3]) {
        self.color = Hsv::from_rgb(color, self.color);
    }

    pub fn recent_colors(&self) -> &[[f32; 3]] {
        &self.recent_colors
    }

    fn remember_color(&mut self) {
        let color = self.color();
        self.recent_colors.retain(|c| *c != color);
        self.recent_colors.insert(0, color);
        self.recent_colors.truncate(RECENT_COLORS);
    }

    /// Start over with a different document.
    pub fn set_canvas(&mut self, size: CanvasSize) {
        self.release_pointers();
        self.ops.clear();
        self.canvas = size;
        self.act(Action::FitView);
    }

    pub fn file(&mut self, request: FileRequest) {
        self.file_requests.push(request);
    }

    pub fn take_file_requests(&mut self) -> Vec<FileRequest> {
        std::mem::take(&mut self.file_requests)
    }

    /// Something the user should be told, once.
    pub fn take_notice(&mut self) -> Option<&'static str> {
        self.notice.take()
    }

    /// Ignored during a stroke, like undo.
    pub fn layer(&mut self, op: LayerOp) {
        if self.drawing.is_none() {
            self.ops.push(CanvasOp::Layer(op));
        }
    }

    pub fn is_drawing(&self) -> bool {
        self.drawing.is_some()
    }

    /// Whether a stroke started or finished since the last call.
    pub fn take_painted(&mut self) -> bool {
        std::mem::take(&mut self.painted)
    }

    /// Canvas work since the last call.
    pub fn take_ops(&mut self) -> Vec<CanvasOp> {
        std::mem::take(&mut self.ops)
    }

    /// The part of the stroke that is not final yet: the pending spline segment, continued to
    /// where the pen should be `ahead` from its last sample.
    pub fn tail(&self, ahead: Duration) -> Vec<Dab> {
        let mut dabs = Vec::new();
        if let Some(drawing) = &self.drawing {
            let mut stroke = drawing.stroke.clone();
            if let Some(point) = predict(&drawing.recent, ahead.as_secs_f64()) {
                stroke.push(point, &mut dabs);
            }
            stroke.finish(&mut dabs);
        }
        dabs
    }

    /// Forget held pointers, for when their "up" events will never arrive. Keeps what was
    /// drawn so far.
    pub fn release_pointers(&mut self) {
        self.fingers.clear();
        self.touch = None;
        self.navigation = None;
        self.picker = None;
        self.holding_picker = false;
        self.end_stroke();
    }

    /// Returns whether the frame needs redrawing.
    pub fn handle(&mut self, event: InputEvent) -> bool {
        match event {
            InputEvent::Pointer(sample) => self.pointer(sample),
            InputEvent::Wheel { pos, steps, rotate } => {
                if rotate {
                    self.navigate(pos, Vec2::ZERO, 1.0, steps * 5f32.to_radians());
                } else {
                    self.navigate(pos, Vec2::ZERO, 1.15f32.powf(steps), 0.0);
                }
                true
            }
            InputEvent::Action(action) => {
                self.act(action);
                true
            }
            InputEvent::Key(press) => {
                press.action.into_iter().for_each(|action| self.act(action));
                press.action.is_some()
            }
            InputEvent::PointerLeft => false,
            InputEvent::HoldPicker(held) => {
                let before = self.mode();
                self.holding_picker = held;
                self.mode() != before
            }
        }
    }

    pub fn navigate(&mut self, pivot: Vec2, translate: Vec2, scale: f32, rotate: f32) {
        self.auto_fit = false;
        self.view.apply_gesture(pivot, translate, scale, rotate);
    }

    pub fn act(&mut self, action: Action) {
        if self.in_gallery && !matches!(action, Action::ToggleStats | Action::OpenFile) {
            // Meant for a canvas that cannot be seen.
            return;
        }
        let center = self.viewport * 0.5;
        match action {
            Action::FitView => {
                self.auto_fit = true;
                self.view = self.fitted(self.viewport);
            }
            Action::ActualSize => self.navigate(center, Vec2::ZERO, 1.0 / self.view.zoom, 0.0),
            Action::ResetRotation => self.navigate(center, Vec2::ZERO, 1.0, -self.view.rotation),
            Action::ToggleStats => self.show_stats = !self.show_stats,
            Action::ToggleUi => self.show_ui = !self.show_ui,
            // Undoing under a moving pen would only confuse.
            Action::Undo if self.drawing.is_none() => self.ops.push(CanvasOp::Undo),
            Action::Redo if self.drawing.is_none() => self.ops.push(CanvasOp::Redo),
            Action::Undo | Action::Redo => {}
            Action::NextBrush => {
                if self.mode() != ToolMode::Paint {
                    self.set_mode(ToolMode::Paint);
                } else {
                    self.shelf.choose_next();
                }
            }
            Action::UseEraser => self.set_mode(ToolMode::Erase),
            Action::PickColor => self.set_mode(ToolMode::Pick),
            Action::OpenFile => self.file(FileRequest::ChooseFile),
            Action::Save => self.file(FileRequest::Save),
            Action::SaveAs => self.file(FileRequest::SaveAs),
            Action::Export => self.file(FileRequest::Export),
            Action::BiggerBrush => self.scale_brush(1.15),
            Action::SmallerBrush => self.scale_brush(1.0 / 1.15),
        }
    }

    fn scale_brush(&mut self, factor: f32) {
        let brush = self.active_brush_mut();
        brush.size = (brush.size * factor).clamp(Brush::MIN_SIZE, Brush::MAX_SIZE);
    }

    fn pointer(&mut self, s: InputSample) -> bool {
        match s.tool {
            Tool::Pen | Tool::Eraser => self.pen(s),
            Tool::Mouse => self.mouse(s),
            Tool::Finger => self.finger(s),
        }
    }

    fn pen(&mut self, s: InputSample) -> bool {
        if let Some(last) = self.pen.last_seen {
            let gap = s.timestamp.saturating_sub(last).as_secs_f64();
            if (1e-5..0.1).contains(&gap) {
                let rate = 1.0 / gap;
                let previous = self.pen.samples_per_second;
                self.pen.samples_per_second = if previous == 0.0 {
                    rate
                } else {
                    // Averaging the gaps, not the rates, survives uneven delivery.
                    1.0 / (0.95 / previous + 0.05 * gap)
                };
            }
        }
        self.pen.last_seen = Some(s.timestamp);
        self.pen.pressure = s.pressure;
        self.pen.tilt = s.tilt;
        if s.phase == Phase::Down {
            // Whatever the hand was doing until now was an accident.
            self.fingers.clear();
            self.touch = None;
            self.picker = None;
            if self
                .drawing
                .as_ref()
                .is_some_and(|d| d.tool == Tool::Finger)
            {
                self.cancel_stroke();
            }
        }
        self.draw(s)
    }

    fn mouse(&mut self, s: InputSample) -> bool {
        if s.button == PointerButton::Primary {
            return self.draw(s);
        }
        match s.phase {
            Phase::Down if self.navigation.is_none() => {
                self.navigation = Some(Navigation {
                    id: s.pointer_id,
                    rotate: s.button == PointerButton::Secondary,
                    pos: s.pos,
                });
            }
            Phase::Move => {
                let Some(nav) = self.navigation.as_mut().filter(|n| n.id == s.pointer_id) else {
                    return false;
                };
                let (from, rotate) = (std::mem::replace(&mut nav.pos, s.pos), nav.rotate);
                if rotate {
                    let center = self.viewport * 0.5;
                    let angle = signed_angle(from - center, s.pos - center);
                    self.navigate(center, Vec2::ZERO, 1.0, angle);
                } else {
                    self.navigate(from, s.pos - from, 1.0, 0.0);
                }
                return true;
            }
            Phase::Up | Phase::Cancel => {
                self.navigation.take_if(|n| n.id == s.pointer_id);
            }
            _ => {}
        }
        false
    }

    /// Whether a touch right now is more likely a resting hand.
    fn guarding_against_palm(&self, now: Duration) -> bool {
        self.pen
            .last_seen
            .is_some_and(|seen| now.saturating_sub(seen) < PALM_GUARD)
            || self
                .drawing
                .as_ref()
                .is_some_and(|d| matches!(d.tool, Tool::Pen | Tool::Eraser))
    }

    fn finger(&mut self, s: InputSample) -> bool {
        let index = self.fingers.iter().position(|f| f.id == s.pointer_id);
        match (s.phase, index) {
            (Phase::Down, None) => self.finger_down(s),
            (Phase::Move, Some(index)) => {
                self.fingers[index].latest = s.pos;
                if self.drawing.is_some() || self.picker == Some(s.pointer_id) {
                    return self.draw(s);
                }
                let slop = SLOP * self.pixels_per_point;
                let Some(touch) = &mut self.touch else {
                    return false;
                };
                if !touch.moved {
                    touch.moved = self.fingers.iter().any(|f| f.pos.distance(f.latest) > slop);
                    if !touch.moved {
                        return false;
                    }
                }
                // After crossing the slop this first catches up with every finger.
                (0..self.fingers.len()).fold(false, |redraw, i| self.pinch(i) | redraw)
            }
            (Phase::Up | Phase::Cancel, Some(index)) => {
                self.fingers.remove(index);
                let redraw = self.draw(s);
                if self.fingers.is_empty()
                    && let Some(touch) = self.touch.take()
                    && s.phase == Phase::Up
                    && !touch.moved
                    && s.timestamp.saturating_sub(touch.started) < TAP_TIME
                {
                    match touch.most_fingers {
                        2 => self.act(Action::Undo),
                        3 => self.act(Action::Redo),
                        _ => return redraw,
                    }
                    return true;
                }
                redraw
            }
            _ => false,
        }
    }

    fn finger_down(&mut self, s: InputSample) -> bool {
        if self.guarding_against_palm(s.timestamp) {
            // Not tracked, so the rest of this contact is ignored too.
            return false;
        }
        let mut redraw = false;
        if let Some(drawing) = &self.drawing {
            let young = s.timestamp.saturating_sub(drawing.started) < GESTURE_GRACE;
            if drawing.tool != Tool::Finger || !young {
                return false;
            }
            self.cancel_stroke();
            redraw = true;
        }
        self.fingers.push(Finger {
            id: s.pointer_id,
            pos: s.pos,
            latest: s.pos,
        });
        let count = self.fingers.len();
        if count > 1 {
            // A gesture, so leave the picking to the next touch.
            self.picker = None;
        }
        let touch = self.touch.get_or_insert(TouchGesture {
            started: s.timestamp,
            most_fingers: 0,
            moved: false,
        });
        touch.most_fingers = touch.most_fingers.max(count);
        let finger_paints = match self.finger_paint {
            FingerPaint::UntilPen => self.pen.last_seen.is_none(),
            FingerPaint::Always => true,
            FingerPaint::Never => false,
        };
        if touch.most_fingers == 1 && finger_paints {
            redraw |= self.draw(s);
        }
        redraw
    }

    /// Apply what finger `index` did since last time. Only the first two fingers count.
    fn pinch(&mut self, index: usize) -> bool {
        if self.fingers.len() < 2 || index >= 2 {
            return false;
        }
        // One finger moves at a time, so the other one is the fixed point.
        let anchor = self.fingers[1 - index].pos;
        let finger = &mut self.fingers[index];
        let from = std::mem::replace(&mut finger.pos, finger.latest);
        let (a, b) = (from - anchor, finger.latest - anchor);
        // Fingers this close together give a meaningless scale and angle.
        if a == b || a.length() < 8.0 || b.length() < 8.0 {
            return false;
        }
        self.navigate(
            anchor,
            Vec2::ZERO,
            b.length() / a.length(),
            signed_angle(a, b),
        );
        true
    }

    /// Returns false if this is not about picking.
    fn pick(&mut self, s: &InputSample) -> bool {
        if s.phase == Phase::Down && self.picker.is_none() && self.mode() == ToolMode::Pick {
            self.picker = Some(s.pointer_id);
        }
        if self.picker != Some(s.pointer_id) {
            return false;
        }
        match s.phase {
            Phase::Down | Phase::Move => {
                let pos = self.view.to_canvas(s.pos);
                // Only the latest position counts.
                self.ops.retain(|op| !matches!(op, CanvasOp::Pick(_)));
                self.ops.push(CanvasOp::Pick(pos));
            }
            Phase::Up | Phase::Cancel => {
                self.picker = None;
                self.picking = false;
            }
            Phase::Hover => {}
        }
        true
    }

    fn draw(&mut self, s: InputSample) -> bool {
        if self.drawing.is_none() && self.pick(&s) {
            return true;
        }
        let point = StrokePoint {
            pos: self.view.to_canvas(s.pos),
            pressure: s.pressure,
            tilt: s.tilt,
            azimuth: s.azimuth - self.view.rotation,
            time: s.timestamp.as_secs_f64(),
        };
        if s.phase == Phase::Down {
            if self.drawing.is_some() {
                return false;
            }
            if !self.layer_visible {
                self.notice = Some("This layer is hidden");
                return true;
            }
            if s.tool != Tool::Finger {
                self.painted = true;
            }
            let erase = self.erasing || s.tool == Tool::Eraser;
            let brush = if erase {
                self.eraser.clone()
            } else {
                self.active_brush().clone()
            };
            if !erase {
                self.remember_color();
            }
            self.ops.push(CanvasOp::Begin(Paint {
                color: self.color(),
                opacity: brush.opacity,
                erase,
                tip: brush.tip.clone(),
            }));
            self.drawing = Some(Drawing {
                pointer_id: s.pointer_id,
                tool: s.tool,
                started: s.timestamp,
                // Any number will do, as long as no two strokes scatter alike.
                stroke: Stroke::new(brush, s.timestamp.as_nanos() as u64),
                recent: Vec::new(),
            });
            self.extend_stroke(point);
            return true;
        }
        if self
            .drawing
            .as_ref()
            .is_none_or(|d| d.pointer_id != s.pointer_id)
        {
            return false;
        }
        match s.phase {
            Phase::Move => self.extend_stroke(point),
            Phase::Up => {
                // Pens report no pressure when lifting, which must not thin out the end.
                let pressure = self
                    .drawing
                    .as_ref()
                    .and_then(|d| d.recent.last())
                    .map_or(point.pressure, |last| last.pressure);
                self.extend_stroke(StrokePoint { pressure, ..point });
                self.end_stroke();
            }
            Phase::Cancel => self.cancel_stroke(),
            Phase::Down | Phase::Hover => return false,
        }
        true
    }

    fn extend_stroke(&mut self, point: StrokePoint) {
        let Some(drawing) = &mut self.drawing else {
            return;
        };
        if drawing.recent.len() == 64 {
            drawing.recent.drain(..32);
        }
        drawing.recent.push(point);
        let mut dabs = Vec::new();
        drawing.stroke.push(point, &mut dabs);
        if !dabs.is_empty() {
            self.ops.push(CanvasOp::Dabs(dabs));
        }
    }

    fn end_stroke(&mut self) {
        if let Some(drawing) = self.drawing.take() {
            self.painted = true;
            let mut dabs = Vec::new();
            drawing.stroke.finish(&mut dabs);
            if !dabs.is_empty() {
                self.ops.push(CanvasOp::Dabs(dabs));
            }
            self.ops.push(CanvasOp::End);
        }
    }

    fn cancel_stroke(&mut self) {
        if self.drawing.take().is_some() {
            self.ops.push(CanvasOp::Cancel);
        }
    }
}

/// Exact, unlike `Vec2::angle_to`, whose approximation visibly drifts when summed over a
/// gesture. Zero if either vector is zero.
fn signed_angle(from: Vec2, to: Vec2) -> f32 {
    from.perp_dot(to).atan2(from.dot(to))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(tool: Tool, id: u64, phase: Phase, x: f32, y: f32, ms: u64) -> InputEvent {
        InputEvent::Pointer(InputSample {
            pointer_id: id,
            tool,
            phase,
            button: PointerButton::Primary,
            pos: Vec2::new(x, y),
            pressure: 1.0,
            tilt: 0.0,
            azimuth: 0.0,
            timestamp: Duration::from_millis(ms),
        })
    }

    fn touch(id: u64, phase: Phase, x: f32, y: f32, ms: u64) -> InputEvent {
        sample(Tool::Finger, id, phase, x, y, ms)
    }

    fn app() -> App {
        let mut app = App::new(CanvasSize::new(4096, 4096));
        app.set_viewport(Vec2::new(1600.0, 1000.0), 1.0);
        app
    }

    /// Short names of the pending operations, without the dabs.
    fn ops(app: &mut App) -> Vec<&'static str> {
        app.take_ops()
            .iter()
            .filter_map(|op| match op {
                CanvasOp::Begin(p) if p.erase => Some("begin erasing"),
                CanvasOp::Begin(_) => Some("begin"),
                CanvasOp::Dabs(_) => None,
                CanvasOp::End => Some("end"),
                CanvasOp::Cancel => Some("cancel"),
                CanvasOp::Undo => Some("undo"),
                CanvasOp::Redo => Some("redo"),
                CanvasOp::Pick(_) => Some("pick"),
                CanvasOp::Layer(_) => Some("layer"),
            })
            .collect()
    }

    #[test]
    fn pinch_keeps_canvas_points_under_both_fingers() {
        let mut app = app();
        app.handle(touch(1, Phase::Down, 600.0, 500.0, 0));
        app.handle(touch(2, Phase::Down, 900.0, 500.0, 10));
        let grabbed =
            [Vec2::new(600.0, 500.0), Vec2::new(900.0, 500.0)].map(|p| app.view.to_canvas(p));
        for i in 1..=50 {
            let t = i as f32;
            app.handle(touch(1, Phase::Move, 600.0 - 3.0 * t, 500.0 + 2.0 * t, 20));
            app.handle(touch(2, Phase::Move, 900.0 + 2.0 * t, 500.0 - 5.0 * t, 20));
        }
        let now = grabbed.map(|p| app.view.to_screen(p));
        assert!(now[0].distance(Vec2::new(450.0, 600.0)) < 0.5, "{}", now[0]);
        assert!(
            now[1].distance(Vec2::new(1000.0, 250.0)) < 0.5,
            "{}",
            now[1]
        );
        assert!(app.view.rotation < -0.1);
    }

    #[test]
    fn the_finger_left_after_a_pinch_does_nothing() {
        let mut app = app();
        app.handle(touch(1, Phase::Down, 600.0, 500.0, 0));
        app.handle(touch(2, Phase::Down, 900.0, 500.0, 0));
        app.handle(touch(2, Phase::Move, 950.0, 500.0, 50));
        app.handle(touch(1, Phase::Up, 600.0, 500.0, 60));
        app.take_ops();
        let before = app.view;
        app.handle(touch(2, Phase::Move, 700.0, 300.0, 70));
        app.handle(touch(2, Phase::Up, 700.0, 300.0, 80));
        assert_eq!(app.view, before);
        assert!(ops(&mut app).is_empty());
    }

    #[test]
    fn coincident_fingers_do_not_break_the_view() {
        let mut app = app();
        app.handle(touch(1, Phase::Down, 600.0, 500.0, 0));
        app.handle(touch(2, Phase::Down, 600.0, 500.0, 0));
        app.handle(touch(2, Phase::Move, 600.0, 500.0, 0));
        app.handle(touch(2, Phase::Move, 700.0, 500.0, 0));
        assert!(app.view.pan.is_finite() && app.view.zoom.is_finite());
        assert!(app.view.rotation.is_finite());
    }

    #[test]
    fn two_finger_tap_undoes_and_three_finger_tap_redoes() {
        for (fingers, expected) in [(2, "undo"), (3, "redo")] {
            let mut app = app();
            let before = app.view;
            for id in 0..fingers {
                let x = 300.0 + 90.0 * id as f32;
                app.handle(touch(id, Phase::Down, x, 500.0, 10 * id));
                // Nobody holds perfectly still.
                app.handle(touch(id, Phase::Move, x + 4.0, 503.0, 10 * id + 5));
            }
            for id in 0..fingers {
                app.handle(touch(id, Phase::Up, 300.0, 500.0, 100 + 10 * id));
            }
            // The first finger starts a dot, which the second one takes back.
            assert_eq!(ops(&mut app), ["begin", "cancel", expected]);
            assert_eq!(app.view, before, "a tap must not move the canvas");
        }
    }

    #[test]
    fn slow_or_moving_fingers_are_not_a_tap() {
        for (x, up) in [(300.0, 400), (340.0, 100)] {
            let mut app = app();
            app.handle(touch(1, Phase::Down, 300.0, 500.0, 0));
            app.handle(touch(2, Phase::Down, 600.0, 500.0, 0));
            app.handle(touch(1, Phase::Move, x, 500.0, 50));
            app.handle(touch(1, Phase::Up, x, 500.0, up));
            app.handle(touch(2, Phase::Up, 600.0, 500.0, up));
            assert_eq!(ops(&mut app), ["begin", "cancel"]);
        }
    }

    #[test]
    fn fingers_draw_only_until_a_pen_shows_up() {
        let mut app = app();
        app.handle(touch(1, Phase::Down, 300.0, 500.0, 0));
        app.handle(touch(1, Phase::Move, 400.0, 500.0, 400));
        // A finger that lands late is an accident, not a pinch.
        app.handle(touch(2, Phase::Down, 900.0, 500.0, 500));
        app.handle(touch(1, Phase::Up, 500.0, 500.0, 600));
        assert_eq!(ops(&mut app), ["begin", "end"]);

        app.handle(sample(Tool::Pen, 9, Phase::Hover, 0.0, 0.0, 1000));
        app.handle(touch(1, Phase::Down, 300.0, 500.0, 5000));
        app.handle(touch(1, Phase::Move, 400.0, 500.0, 5010));
        app.handle(touch(1, Phase::Up, 400.0, 500.0, 5020));
        assert!(ops(&mut app).is_empty());
    }

    #[test]
    fn palms_are_ignored_around_pen_use() {
        let mut app = app();
        // The hand lands first and starts a mark...
        app.handle(touch(1, Phase::Down, 900.0, 800.0, 0));
        // ...which the pen wipes away.
        app.handle(sample(Tool::Pen, 9, Phase::Down, 500.0, 400.0, 100));
        let before = app.view;
        // More of the hand touches down and slides along while drawing.
        app.handle(touch(2, Phase::Down, 950.0, 850.0, 150));
        app.handle(touch(1, Phase::Move, 700.0, 800.0, 200));
        app.handle(touch(2, Phase::Move, 800.0, 700.0, 200));
        app.handle(sample(Tool::Pen, 9, Phase::Move, 600.0, 400.0, 210));
        app.handle(sample(Tool::Pen, 9, Phase::Up, 600.0, 400.0, 220));
        // Two contacts right after lifting would otherwise be an undo tap.
        app.handle(touch(3, Phase::Down, 900.0, 800.0, 300));
        app.handle(touch(4, Phase::Down, 950.0, 850.0, 310));
        app.handle(touch(3, Phase::Up, 900.0, 800.0, 350));
        app.handle(touch(4, Phase::Up, 950.0, 850.0, 360));
        assert_eq!(ops(&mut app), ["begin", "cancel", "begin", "end"]);
        assert_eq!(app.view, before);
        // Once the pen is away, gestures work again.
        for id in [5, 6] {
            app.handle(touch(id, Phase::Down, 300.0 * id as f32, 500.0, 1000));
        }
        for id in [5, 6] {
            app.handle(touch(id, Phase::Up, 300.0 * id as f32, 500.0, 1050));
        }
        assert_eq!(ops(&mut app), ["undo"]);
    }

    #[test]
    fn picking_follows_the_finger_and_yields_to_the_pen() {
        let picked = |app: &mut App| match app.take_ops().as_slice() {
            [CanvasOp::Pick(pos)] => app.view.to_screen(*pos).round(),
            other => panic!("{other:?}"),
        };
        let mut app = app();
        app.handle(InputEvent::Action(Action::PickColor));
        app.handle(touch(1, Phase::Down, 300.0, 500.0, 0));
        app.handle(touch(1, Phase::Move, 400.0, 500.0, 50));
        assert_eq!(picked(&mut app), Vec2::new(400.0, 500.0));
        // It was the palm, and the pen comes next. The palm's "up" goes unnoticed.
        app.handle(sample(Tool::Pen, 9, Phase::Down, 600.0, 400.0, 100));
        app.handle(touch(1, Phase::Up, 400.0, 500.0, 120));
        assert_eq!(picked(&mut app), Vec2::new(600.0, 400.0));
        app.handle(sample(Tool::Pen, 9, Phase::Up, 600.0, 400.0, 150));
        assert_eq!(app.mode(), ToolMode::Paint);
    }

    #[test]
    fn the_eraser_end_erases_without_switching_tools() {
        let mut app = app();
        app.handle(sample(Tool::Eraser, 9, Phase::Down, 500.0, 400.0, 0));
        app.handle(sample(Tool::Eraser, 9, Phase::Up, 500.0, 400.0, 10));
        assert_eq!(ops(&mut app), ["begin erasing", "end"]);
        assert_eq!(app.active_brush().name, "Ink");
    }

    #[test]
    fn lifting_the_pen_does_not_thin_out_the_end() {
        let mut app = app();
        app.handle(sample(Tool::Pen, 9, Phase::Down, 500.0, 400.0, 0));
        app.handle(sample(Tool::Pen, 9, Phase::Move, 600.0, 400.0, 10));
        let InputEvent::Pointer(mut up) = sample(Tool::Pen, 9, Phase::Up, 600.0, 400.0, 20) else {
            unreachable!()
        };
        up.pressure = 0.0;
        app.handle(InputEvent::Pointer(up));
        let full = app.active_brush().size * 0.5;
        for op in app.take_ops() {
            if let CanvasOp::Dabs(dabs) = op {
                assert!(dabs.iter().all(|d| (d.radii.x - full).abs() < 0.01));
            }
        }
    }

    #[test]
    fn strokes_land_under_the_pointer_and_the_tail_reaches_ahead() {
        let mut app = app();
        app.navigate(Vec2::splat(300.0), Vec2::ZERO, 3.0, 0.8);
        for i in 0..20u64 {
            let phase = if i == 0 { Phase::Down } else { Phase::Move };
            let x = 400.0 + 8.0 * i as f32;
            app.handle(sample(Tool::Pen, 9, phase, x, 500.0, i * 4));
        }
        let end = |app: &App, ahead| {
            let tail = app.tail(Duration::from_millis(ahead));
            app.view.to_screen(tail.last().unwrap().pos)
        };
        // Dabs can stop up to one spacing short of the pointer.
        assert!(end(&app, 0).distance(Vec2::new(552.0, 500.0)) < 2.0);
        assert!(end(&app, 8).distance(Vec2::new(568.0, 500.0)) < 2.0);
        assert!(app.is_drawing());
    }

    #[test]
    fn losing_focus_keeps_the_stroke() {
        let mut app = app();
        app.handle(sample(Tool::Mouse, 1, Phase::Down, 500.0, 400.0, 0));
        app.release_pointers();
        assert_eq!(ops(&mut app), ["begin", "end"]);
        assert!(!app.handle(sample(Tool::Mouse, 1, Phase::Move, 600.0, 400.0, 10)));
    }

    #[test]
    fn resize_refits_only_until_the_user_navigates() {
        let mut app = app();
        app.set_viewport(Vec2::new(800.0, 800.0), 1.0);
        assert_eq!(app.view, ViewTransform::fit(app.canvas, Vec2::splat(800.0)));
        app.handle(InputEvent::Wheel {
            pos: Vec2::splat(100.0),
            steps: 3.0,
            rotate: false,
        });
        let zoom = app.view.zoom;
        let center = app.view.to_canvas(Vec2::splat(400.0));
        app.set_viewport(Vec2::new(1000.0, 600.0), 1.0);
        assert_eq!(app.view.zoom, zoom);
        assert!(app.view.to_canvas(Vec2::new(500.0, 300.0)).distance(center) < 0.1);
    }

    #[test]
    fn view_and_brush_actions() {
        let mut app = app();
        app.navigate(Vec2::splat(300.0), Vec2::ZERO, 3.0, 0.8);
        app.handle(InputEvent::Action(Action::ResetRotation));
        assert!(app.view.rotation.abs() < 1e-5);
        app.handle(InputEvent::Action(Action::ActualSize));
        assert!((app.view.zoom - 1.0).abs() < 1e-5);
        app.handle(InputEvent::Action(Action::FitView));
        assert_eq!(app.view, ViewTransform::fit(app.canvas, app.viewport()));

        app.handle(InputEvent::Action(Action::UseEraser));
        assert_eq!(app.active_brush().name, "Eraser");
        app.handle(InputEvent::Action(Action::NextBrush));
        assert_eq!(app.active_brush().name, "Ink");
        app.handle(InputEvent::Action(Action::NextBrush));
        assert_eq!(app.active_brush().name, "Pencil");
        for _ in 0..100 {
            app.handle(InputEvent::Action(Action::BiggerBrush));
        }
        assert_eq!(app.active_brush().size, Brush::MAX_SIZE);
    }

    #[test]
    fn finger_paint_settings_and_take_painted() {
        let mut app = app();
        // UntilPen: finger draws before pen, stops after pen.
        assert_eq!(app.finger_paint, FingerPaint::UntilPen);
        app.handle(touch(1, Phase::Down, 300.0, 500.0, 0));
        assert!(!app.take_painted(), "finger Down waits for stroke end");
        app.handle(touch(1, Phase::Cancel, 300.0, 500.0, 10));
        assert!(!app.take_painted(), "cancelled stroke never painted");

        app.handle(touch(1, Phase::Down, 300.0, 500.0, 20));
        app.handle(touch(1, Phase::Up, 300.0, 500.0, 30));
        assert!(app.take_painted(), "completed finger dot painted");
        assert!(!app.take_painted());

        // Pen sets painted on Down immediately.
        app.handle(sample(Tool::Pen, 9, Phase::Down, 400.0, 400.0, 100));
        assert!(app.take_painted());
        app.handle(sample(Tool::Pen, 9, Phase::Up, 410.0, 400.0, 110));
        assert!(app.take_painted());
        app.take_ops();

        // After pen was seen, UntilPen ignores single finger.
        app.handle(touch(2, Phase::Down, 300.0, 500.0, 600));
        app.handle(touch(2, Phase::Up, 300.0, 500.0, 620));
        assert!(ops(&mut app).is_empty());

        // Always allows finger even after pen was seen.
        app.finger_paint = FingerPaint::Always;
        app.handle(touch(3, Phase::Down, 300.0, 500.0, 700));
        app.handle(touch(3, Phase::Up, 300.0, 500.0, 720));
        assert_eq!(ops(&mut app), ["begin", "end"]);
        assert!(app.take_painted());

        // Never blocks finger even before any pen was seen.
        let mut fresh = self::app();
        fresh.finger_paint = FingerPaint::Never;
        fresh.handle(touch(1, Phase::Down, 300.0, 500.0, 0));
        fresh.handle(touch(1, Phase::Up, 300.0, 500.0, 20));
        assert!(ops(&mut fresh).is_empty());
        assert!(!fresh.take_painted());
    }
}
