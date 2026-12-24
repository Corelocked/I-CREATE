use crate::adjust_view::Adjusting;
use crate::crop::CropGrip;
use crate::tools::{Grip, ring, shape_dabs, striped};
use crate::{Crop, FileRequest, Placement, SelectionOp, Shelf, Symmetry, ToolMode};
use brush_engine::{Brush, Dab, Paint, Smear, Stroke, StrokePoint, Warp, WarpKind, predict};
use brush_io::BrushId;
use core_engine::{
    Adjustment, Background, CanvasSize, Combine, Hsv, InputSample, Layer, LayerId, Phase,
    PointerButton, Tool, ViewTransform,
};
use glam::{Affine2, IVec2, Vec2};
use gpu_renderer::Mark;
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
/// Points on the outline of a selection are at least this far apart, in pixels of the screen.
const LASSO_STEP: f32 = 2.0;
/// Selecting less than this, in points, was a tap.
const LEAST_SELECTION: f32 = 5.0;
/// Width of the lines around selections, in points.
const OUTLINE: f32 = 1.5;
/// Colour of the lines that show the symmetry.
const GUIDE: [f32; 4] = [0.94, 0.45, 0.25, 0.7];

/// Clear space around the canvas while cropping, in points: left, top, right, bottom. All edges
/// have to be within reach, beside everything that is in front of the canvas.
const CROP_ROOM: [f32; 4] = [96.0, 96.0, 96.0, 150.0];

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
    UseTool(ToolMode),
    Selection(SelectionOp),
    /// See the canvas as in a mirror, without changing it.
    MirrorView,
    /// Put down what is being moved, or keep the new colours.
    Confirm,
    /// Put it back to where it was, or keep the old ones.
    Abandon,
}

/// Work for the canvas, in order.
#[derive(Clone, Debug, PartialEq)]
pub enum CanvasOp {
    Begin(Paint),
    /// A stroke that changes the paint it goes over.
    BeginSmear(Smear),
    /// A stroke that moves the paint it goes over.
    BeginWarp(Warp),
    Dabs(Vec<Dab>),
    End,
    Cancel,
    Undo,
    Redo,
    /// Read the colour at a canvas position and pass it to [`App::set_rgb`].
    Pick(Vec2),
    Layer(LayerOp),
    /// What is inside a line that ends where it began.
    Select {
        around: Vec<Vec2>,
        how: Combine,
    },
    /// The area of one colour around a position.
    SelectColor {
        at: Vec2,
        tolerance: f32,
        how: Combine,
    },
    FillColor {
        at: Vec2,
        tolerance: f32,
        paint: Paint,
    },
    /// What is inside of any of these lines, each of which ends where it began.
    FillShapes {
        shapes: Vec<Vec<Vec2>>,
        paint: Paint,
    },
    /// Fill all that is selected.
    FillSelected(Paint),
    /// Anything but filling.
    Selection(SelectionOp),
    /// Pick up paint to move it, and pass where it is to [`App::lifted`].
    Lift,
    /// Put it down where it is now.
    Place,
    /// Put it back to where it was.
    PutBack,
    /// Pass where the selection is to [`App::frame`].
    FrameSelection,
    /// Make the canvas another part of the plane, starting at a pixel of the one there is.
    Crop {
        origin: IVec2,
        size: CanvasSize,
    },
    /// Scale all layers.
    Resize(CanvasSize),
    /// Get ready to change colours, and tell [`App::adjust_ready`].
    Adjust,
    /// Change them for good, or not at all.
    EndAdjust(Option<Adjustment>),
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
    /// Mirror the whole canvas, left to right or upside down.
    Flip {
        vertical: bool,
    },
    /// The changes since the last one of these are a single undo step.
    Commit,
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
    work: Work,
    /// Recent samples, for prediction.
    recent: Vec<StrokePoint>,
    /// Works on paint that is there already, which cannot be taken back in part.
    smears: bool,
}

/// What a pointer on the canvas is doing. Positions are on the canvas.
enum Work {
    Stroke(Stroke),
    /// Liquify that goes on while the pen stays where it is.
    Press {
        radius: f32,
        at: Vec2,
        /// Up to where it was done.
        done: Vec2,
        pressure: f32,
    },
    Shape {
        tool: ToolMode,
        brush: Brush,
        seed: u64,
        from: Vec2,
        to: Vec2,
    },
    /// To select what is inside, or to fill it.
    Lasso(ToolMode, Vec<Vec2>),
    Box {
        from: Vec2,
        to: Vec2,
    },
    /// Choosing the middle of the symmetry.
    Center,
    /// Filling, or selecting a colour, once it is up again.
    Tap(ToolMode, Vec2),
    Move {
        grip: Grip,
        from: Vec2,
        start: Placement,
    },
    /// Choosing what to crop.
    Frame {
        grip: CropGrip,
        from: Vec2,
        start: Crop,
    },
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
    /// Smooths out a shaky hand with every brush, 0..=1. Brushes can have more of their own.
    pub stabilizer: f32,
    /// How a new selection changes the one before.
    pub combine: Combine,
    /// How different a colour may be to count as the same, 0..=1.
    pub tolerance: f32,
    /// Whether anything is selected.
    pub has_selection: bool,
    pub symmetry: Symmetry,
    /// Keep how each drawing came to be.
    pub record_timelapse: bool,
    pub liquify: WarpKind,
    /// The lasso that fills takes paint away instead.
    pub lasso_erases: bool,
    /// The next press puts the middle of the symmetry there.
    pub placing_center: bool,
    /// The brush maker is in front of the canvas.
    pub in_maker: bool,
    /// Ask how large the picture should be.
    pub asks_for_size: bool,
    /// If that is for a new brush, the one that was chosen before.
    chosen_before: Option<BrushId>,
    /// Never `Pick`.
    tool: ToolMode,
    /// Paint that was picked up.
    moving: Option<Placement>,
    /// What will be left of the canvas, or added to it.
    crop: Option<Crop>,
    /// What was seen before choosing that, unless all of it was.
    view_before_crop: Option<ViewTransform>,
    /// Colours that are not decided yet.
    adjusting: Option<Adjusting>,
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
            stabilizer: 0.0,
            combine: Combine::Replace,
            tolerance: 0.1,
            has_selection: false,
            symmetry: Symmetry::new(canvas),
            record_timelapse: true,
            liquify: WarpKind::Push,
            lasso_erases: false,
            placing_center: false,
            in_maker: false,
            asks_for_size: false,
            chosen_before: None,
            tool: ToolMode::Paint,
            moving: None,
            crop: None,
            view_before_crop: None,
            adjusting: None,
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
        self.show_ui || self.in_gallery || self.in_maker
    }

    /// Change the chosen brush, or make a new one.
    pub fn open_maker(&mut self, new: bool) {
        self.place();
        self.chosen_before = new.then(|| self.shelf.id());
        if new {
            self.shelf.add_new();
        }
        self.set_mode(ToolMode::Paint);
        self.in_maker = true;
    }

    /// A new brush that is still `unchanged` is not kept.
    pub(crate) fn close_maker(&mut self, unchanged: bool) {
        self.in_maker = false;
        if let Some(before) = self.chosen_before.take()
            && unchanged
        {
            self.shelf.remove();
            let brushes = self.shelf.brushes();
            if let Some(index) = brushes.iter().position(|(id, _)| *id == before) {
                self.shelf.choose(index);
            }
        }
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
        if let Some(view) = &mut self.view_before_crop {
            view.pan += (size - self.viewport) * 0.5;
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
        let mut inset = self.fit_inset;
        if self.crop.is_some() {
            for (inset, room) in inset.iter_mut().zip(CROP_ROOM) {
                *inset = inset.max(room * self.pixels_per_point);
            }
        }
        let [left, top, right, bottom] = inset;
        let room = (viewport - Vec2::new(left + right, top + bottom)).max(Vec2::ONE);
        let mut view = ViewTransform::fit(self.canvas, room);
        if self.view.mirrored {
            view.mirror(room);
        }
        view.pan += Vec2::new(left, top);
        view
    }

    pub fn active_brush(&self) -> &Brush {
        match self.tool.own_brush() {
            Some(tool) => self.shelf.own(tool),
            None => self.shelf.brush(),
        }
    }

    pub fn active_brush_mut(&mut self) -> &mut Brush {
        match self.tool.own_brush() {
            Some(tool) => self.shelf.own_mut(tool),
            None => self.shelf.brush_mut(),
        }
    }

    /// The one that is chosen in the list of brushes.
    pub(crate) fn listed_brush_mut(&mut self) -> &mut Brush {
        match self.tool.chosen_brush() {
            Some(tool) => self.shelf.own_mut(tool),
            None => self.shelf.brush_mut(),
        }
    }

    pub fn choose_brush(&mut self, index: usize) {
        self.shelf.choose(index);
        self.set_mode(ToolMode::Paint);
    }

    pub fn mode(&self) -> ToolMode {
        if self.picking || self.holding_picker {
            ToolMode::Pick
        } else {
            self.tool
        }
    }

    pub fn set_mode(&mut self, mode: ToolMode) {
        if mode != ToolMode::Crop {
            self.leave_crop();
        }
        self.picking = mode == ToolMode::Pick;
        if self.picking || self.tool == mode {
            return;
        }
        if matches!(mode, ToolMode::Move | ToolMode::Adjust) && !self.layer_visible {
            self.notice = Some("This layer is hidden");
            return;
        }
        self.place();
        self.tool = mode;
        if mode == ToolMode::Move {
            self.ops.push(CanvasOp::Lift);
        } else if mode == ToolMode::Adjust {
            self.ops.push(CanvasOp::Adjust);
        } else if mode == ToolMode::Crop {
            self.start_crop();
        }
    }

    /// The answer to [`CanvasOp::Adjust`]: whether there is anything to adjust, or why not.
    pub fn adjust_ready(&mut self, result: Result<(), &'static str>) {
        if self.tool != ToolMode::Adjust {
            // Something else was chosen at the same moment.
            return;
        }
        match result {
            Ok(()) => self.adjusting = Some(Adjusting::default()),
            Err(notice) => {
                self.notice = Some(notice);
                self.put_down();
            }
        }
    }

    fn start_crop(&mut self) {
        self.placing_center = false;
        self.crop = Some(Crop::new(self.canvas));
        self.view_before_crop = (!self.auto_fit).then_some(self.view);
        self.act(Action::FitView);
        self.frame_selection();
    }

    pub(crate) fn frame_selection(&mut self) {
        if self.has_selection {
            self.ops.push(CanvasOp::FrameSelection);
        }
    }

    /// Scale the whole picture.
    pub fn resize(&mut self, size: CanvasSize) {
        if self.drawing.is_none() {
            self.place();
            self.leave_crop();
            self.ops.push(CanvasOp::Resize(size));
        }
    }

    pub fn crop(&self) -> Option<&Crop> {
        self.crop.as_ref()
    }

    pub fn crop_mut(&mut self) -> Option<&mut Crop> {
        self.crop.as_mut()
    }

    /// The answer to [`CanvasOp::FrameSelection`].
    pub fn frame(&mut self, bounds: Option<[IVec2; 2]>) {
        if let (Some(crop), Some(bounds)) = (&mut self.crop, bounds) {
            crop.set_frame(bounds);
        }
    }

    /// Crop the canvas to what was chosen.
    fn finish_crop(&mut self) {
        let crop = self.crop.filter(Crop::is_changed);
        self.leave_crop();
        if let Some(crop) = crop {
            let (origin, size) = (crop.origin(), crop.size());
            self.ops.push(CanvasOp::Crop { origin, size });
        }
    }

    /// Go on painting without cropping. Returns false if that is what happens already.
    pub fn leave_crop(&mut self) -> bool {
        if self.crop.take().is_none() {
            return false;
        }
        self.drawing
            .take_if(|d| matches!(d.work, Work::Frame { .. }));
        self.tool = ToolMode::Paint;
        if let Some(mut view) = self.view_before_crop.take() {
            if view.mirrored != self.view.mirrored {
                view.mirror(self.viewport);
            }
            (self.view, self.auto_fit) = (view, false);
        } else if self.auto_fit {
            self.view = self.fitted(self.viewport);
        }
        true
    }

    /// The canvas has another size now, for example because of undo. `change` is from where
    /// something was to where it is.
    pub(crate) fn reshaped(&mut self, size: CanvasSize, change: Affine2) {
        self.leave_crop();
        // Whatever was just begun was meant for another place.
        self.cancel_stroke();
        let symmetry = &mut self.symmetry;
        let untouched = symmetry
            .center
            .abs_diff_eq(crate::symmetry::middle(self.canvas), 0.01);
        symmetry.center = if untouched && !symmetry.is_on() {
            crate::symmetry::middle(size)
        } else {
            change.transform_point2(symmetry.center)
        };
        self.canvas = size;
        self.auto_fit = true;
        self.view = self.fitted(self.viewport);
    }

    pub fn adjusting(&self) -> Option<&Adjusting> {
        self.adjusting.as_ref()
    }

    pub fn adjusting_mut(&mut self) -> Option<&mut Adjusting> {
        self.adjusting.as_mut()
    }

    /// The canvas shows something that may still be taken back.
    pub(crate) fn is_undecided(&self) -> bool {
        self.moving.is_some() || self.adjusting.is_some()
    }

    /// Whether undo has something to give up before it takes back any steps.
    pub(crate) fn can_abandon(&self) -> bool {
        self.is_undecided() || self.crop.is_some()
    }

    /// The answer to [`CanvasOp::Lift`]: the box around the paint, or why there is none.
    pub fn lifted(&mut self, result: Result<[Vec2; 2], &'static str>) {
        if self.tool != ToolMode::Move {
            // Something else was chosen at the same moment.
            return;
        }
        match result {
            Ok(bounds) => self.moving = Some(Placement::new(bounds)),
            Err(notice) => {
                self.notice = Some(notice);
                self.put_down();
            }
        }
    }

    /// A picture from outside is in the air now, over a layer of its own.
    pub fn place_picture(&mut self, start: Placement) {
        self.picking = false;
        self.placing_center = false;
        self.leave_crop();
        self.adjusting = None;
        self.tool = ToolMode::Move;
        self.moving = Some(start);
        // It has to be seen, and so do the buttons for it.
        self.painted = true;
        self.show_ui = true;
    }

    /// Finish moving or adjusting, and go on painting.
    pub fn place(&mut self) {
        if self.tool == ToolMode::Move {
            self.put_down();
            self.ops.push(CanvasOp::Place);
        } else if self.tool == ToolMode::Adjust {
            let adjustment = self.adjusting.unwrap_or_default().adjustment;
            self.put_down();
            self.ops.push(CanvasOp::EndAdjust(Some(adjustment)));
        }
    }

    /// Take the move back, or the new colours.
    pub fn put_back(&mut self) {
        if self.tool == ToolMode::Move {
            self.put_down();
            self.ops.push(CanvasOp::PutBack);
        } else if self.tool == ToolMode::Adjust {
            self.put_down();
            self.ops.push(CanvasOp::EndAdjust(None));
        }
    }

    /// Nothing is being moved or adjusted any more.
    pub(crate) fn put_down(&mut self) {
        self.drawing
            .take_if(|d| matches!(d.work, Work::Move { .. }));
        self.moving = None;
        self.adjusting = None;
        if matches!(self.tool, ToolMode::Move | ToolMode::Adjust) {
            self.tool = ToolMode::Paint;
        }
    }

    pub fn moving(&self) -> Option<&Placement> {
        self.moving.as_ref()
    }

    pub fn moving_mut(&mut self) -> Option<&mut Placement> {
        self.moving.as_mut()
    }

    /// From where the paint was to where it is.
    pub(crate) fn change(&self) -> Option<Affine2> {
        self.moving.as_ref().map(Placement::change)
    }

    /// Of the edge of the selection, in pixels.
    pub(crate) fn outline_width(&self) -> f32 {
        OUTLINE * self.pixels_per_point
    }

    /// What the tools show on top of the canvas.
    pub fn marks(&self) -> Vec<Mark> {
        let width = self.outline_width();
        let mut marks = Vec::new();
        for [from, to] in self.symmetry.guides(self.canvas) {
            marks.push(Mark {
                from,
                to,
                width,
                color: Some(GUIDE),
            });
        }
        marks.extend(match self.drawing.as_ref().map(|d| &d.work) {
            Some(Work::Lasso(tool, points)) => {
                let mut points = points.clone();
                points.push(points[0]);
                let lines = if *tool == ToolMode::LassoFill {
                    self.symmetry.repeat_line(points)
                } else {
                    vec![points]
                };
                lines.iter().flat_map(|line| striped(line, width)).collect()
            }
            // How far it reaches.
            Some(&Work::Press { radius, at, .. }) => ring(at, radius, width),
            Some(Work::Stroke(_)) if self.is_liquifying() => {
                let at = self.drawing.as_ref().and_then(|d| d.recent.last());
                at.map_or_else(Vec::new, |at| {
                    ring(at.pos, self.active_brush().size * 0.5, width)
                })
            }
            Some(&Work::Box { from, to }) => {
                let (a, b) = (Vec2::new(to.x, from.y), Vec2::new(from.x, to.y));
                striped(&[from, a, to, b, from], width)
            }
            _ => match (&self.moving, &self.crop) {
                (Some(moving), _) => moving.marks(&self.view, self.pixels_per_point),
                (_, Some(crop)) => crop.marks(&self.view, self.viewport, self.pixels_per_point),
                _ => Vec::new(),
            },
        });
        marks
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

    pub fn canvas_size(&self) -> CanvasSize {
        self.canvas
    }

    /// Start over with a different document.
    pub fn set_canvas(&mut self, size: CanvasSize) {
        self.release_pointers();
        self.ops.clear();
        self.put_down();
        self.leave_crop();
        self.canvas = size;
        self.symmetry.center = crate::symmetry::middle(size);
        self.placing_center = false;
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
            self.place();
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
        if let Some(drawing) = self.drawing.as_ref().filter(|d| !d.smears) {
            match &drawing.work {
                Work::Stroke(stroke) => {
                    let mut stroke = stroke.clone();
                    if let Some(point) = predict(&drawing.recent, ahead.as_secs_f64()) {
                        stroke.push(point, &mut dabs);
                    }
                    stroke.finish(&mut dabs);
                }
                Work::Shape {
                    tool,
                    brush,
                    seed,
                    from,
                    to,
                } if from != to => dabs = shape_dabs(*tool, brush, *seed, *from, *to),
                _ => {}
            }
        }
        self.symmetry.repeat(dabs)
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
                // Not all platforms have shortcuts.
                let asks = self.crop.is_some() || self.is_undecided();
                let action = press.action.or(match press.key {
                    Some(EditKey::Enter) if asks => Some(Action::Confirm),
                    Some(EditKey::Escape) if asks => Some(Action::Abandon),
                    _ => None,
                });
                action.into_iter().for_each(|action| self.act(action));
                action.is_some()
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
        if self.in_maker {
            return;
        }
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
            Action::Undo
                if self.drawing.is_none()
                    && matches!(self.tool, ToolMode::Move | ToolMode::Adjust) =>
            {
                self.put_back();
            }
            Action::Undo | Action::Redo if self.crop.is_some() => {
                if self.drawing.is_none() {
                    self.leave_crop();
                }
            }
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
            Action::UseTool(tool) => self.set_mode(tool),
            Action::Selection(op) => self.selection(op),
            Action::MirrorView => self.view.mirror(self.viewport),
            Action::Confirm if self.crop.is_some() => self.finish_crop(),
            Action::Abandon if self.crop.is_some() => drop(self.leave_crop()),
            Action::Confirm => self.place(),
            Action::Abandon => self.put_back(),
        }
    }

    /// Ignored during a stroke, like undo.
    pub fn selection(&mut self, op: SelectionOp) {
        if self.drawing.is_some() || !(self.has_selection || op == SelectionOp::All) {
            return;
        }
        self.place();
        let changes_paint = matches!(
            op,
            SelectionOp::Fill | SelectionOp::Erase | SelectionOp::Cut
        );
        if changes_paint && !self.layer_visible {
            self.notice = Some("This layer is hidden");
            return;
        }
        if op == SelectionOp::Fill {
            self.remember_color();
            let paint = self.plain_paint();
            self.ops.push(CanvasOp::FillSelected(paint));
        } else {
            self.ops.push(CanvasOp::Selection(op));
        }
    }

    /// The colour, as strong as the brush paints.
    fn plain_paint(&self) -> Paint {
        Paint {
            color: self.color(),
            opacity: self.shelf.brush().opacity,
            erase: false,
            tip: None,
            grain: None,
            sheet: None,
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
            // Nothing can go wrong with that.
            _ if self.crop.is_some() => true,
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
            azimuth: self.view.canvas_angle(s.azimuth),
            time: s.timestamp.as_secs_f64(),
            speed: 0.0,
        };
        if s.phase == Phase::Down {
            if self.drawing.is_some() {
                return false;
            }
            let tool = if s.tool == Tool::Eraser {
                // Not what the move was for.
                self.place();
                ToolMode::Erase
            } else {
                self.tool
            };
            if self.placing_center {
                self.drawing = Some(Drawing {
                    pointer_id: s.pointer_id,
                    tool: s.tool,
                    started: s.timestamp,
                    work: Work::Center,
                    recent: Vec::new(),
                    smears: false,
                });
                self.extend_stroke(point);
                return true;
            }
            if let Some(start) = self.crop {
                if let Some(grip) = start.grip(&self.view, s.pos, self.pixels_per_point) {
                    self.drawing = Some(Drawing {
                        pointer_id: s.pointer_id,
                        tool: s.tool,
                        started: s.timestamp,
                        work: Work::Frame {
                            grip,
                            from: point.pos,
                            start,
                        },
                        recent: Vec::new(),
                        smears: false,
                    });
                }
                return true;
            }
            if !self.layer_visible && !tool.selects() {
                self.notice = Some("This layer is hidden");
                return true;
            }
            // Any number will do, as long as no two strokes scatter alike.
            let seed = s.timestamp.as_nanos() as u64;
            let (from, to) = (point.pos, point.pos);
            let work = match tool {
                ToolMode::Lasso | ToolMode::LassoFill => Work::Lasso(tool, vec![from]),
                ToolMode::Box => Work::Box { from, to },
                ToolMode::Wand | ToolMode::Fill => Work::Tap(tool, from),
                ToolMode::Move => {
                    // Not picked up yet.
                    let Some(start) = self.moving else {
                        return true;
                    };
                    let grip = start.grip(&self.view, s.pos, self.pixels_per_point);
                    Work::Move { grip, from, start }
                }
                ToolMode::Adjust => {
                    // Fingers may be about to pinch.
                    let press = s.tool != Tool::Finger;
                    if press {
                        self.notice = Some("Choose Done or Cancel to go on painting");
                    }
                    return press;
                }
                ToolMode::Line | ToolMode::Rectangle | ToolMode::Ellipse => {
                    let brush = self.begin(tool, seed);
                    Work::Shape {
                        tool,
                        brush,
                        seed,
                        from,
                        to,
                    }
                }
                ToolMode::Liquify if self.liquify.in_place() => {
                    let brush = self.begin(tool, seed);
                    Work::Press {
                        radius: brush.size * 0.5,
                        at: from,
                        done: from,
                        pressure: s.pressure,
                    }
                }
                ToolMode::Paint
                | ToolMode::Erase
                | ToolMode::Smudge
                | ToolMode::Blur
                | ToolMode::Liquify
                | ToolMode::Crop
                | ToolMode::Pick => {
                    let brush = self.begin(tool, seed);
                    let scale = self.view.zoom / self.pixels_per_point;
                    Work::Stroke(Stroke::new(brush, seed).at_scale(scale))
                }
            };
            if s.tool != Tool::Finger {
                self.painted = true;
            }
            self.drawing = Some(Drawing {
                pointer_id: s.pointer_id,
                tool: s.tool,
                started: s.timestamp,
                work,
                recent: Vec::new(),
                smears: tool.smears().is_some() || tool == ToolMode::Liquify,
            });
            self.extend_stroke(point);
            // So that a quick tap does something.
            self.hold(Duration::from_millis(16));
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
                self.tap();
                self.end_stroke();
            }
            Phase::Cancel => self.cancel_stroke(),
            Phase::Down | Phase::Hover => return false,
        }
        true
    }

    pub(crate) fn varied_color(&self, brush: &Brush, seed: u64) -> [f32; 3] {
        let [h, s, v] = brush.color_shift(seed);
        let varied = Hsv {
            h: self.color.h + h,
            s: (self.color.s + s).clamp(0.0, 1.0),
            v: (self.color.v + v).clamp(0.0, 1.0),
        };
        varied.to_rgb()
    }

    /// Start a stroke or a shape on the canvas. Returns the brush for it.
    fn begin(&mut self, tool: ToolMode, seed: u64) -> Brush {
        let mut brush = match tool.own_brush() {
            Some(own) => self.shelf.own(own).clone(),
            None => self.shelf.brush().clone(),
        };
        brush.stabilizer = brush.stabilizer.max(self.stabilizer);
        if let Some(kind) = tool.smears() {
            self.ops.push(CanvasOp::BeginSmear(Smear {
                kind,
                strength: brush.opacity,
                tip: brush.tip.clone(),
                grain: brush.grain_image.clone(),
            }));
            return brush.for_smearing();
        }
        if tool == ToolMode::Liquify {
            self.ops.push(CanvasOp::BeginWarp(Warp {
                kind: self.liquify,
                strength: brush.opacity,
            }));
            return brush.for_smearing();
        }
        let erase = tool == ToolMode::Erase;
        if !erase {
            self.remember_color();
        }
        let color = self.varied_color(&brush, seed);
        self.ops.push(CanvasOp::Begin(brush.paint(color, erase)));
        brush
    }

    /// Fill, or select a colour, where the pointer was lifted.
    fn tap(&mut self) {
        let Some(&Work::Tap(tool, at)) = self.drawing.as_ref().map(|d| &d.work) else {
            return;
        };
        let tolerance = self.tolerance;
        if tool == ToolMode::Fill {
            self.remember_color();
            let paint = self.plain_paint();
            self.ops.push(CanvasOp::FillColor {
                at,
                tolerance,
                paint,
            });
        } else {
            self.ops.push(CanvasOp::SelectColor {
                at,
                tolerance,
                how: self.combine,
            });
        }
    }

    /// Does what liquify does in `time`, if it is one that goes on while the pen stays where it
    /// is. Has to be called for each frame, and returns whether another one is needed.
    pub fn hold(&mut self, time: Duration) -> bool {
        let Some(Work::Press {
            radius,
            at,
            done,
            pressure,
        }) = self.drawing.as_mut().map(|d| &mut d.work)
        else {
            return false;
        };
        let (from, way) = (*done, *at - *done);
        let count = (way.length() / (*radius * 0.2)).ceil().clamp(1.0, 50.0);
        // After a hiccup it should not jump.
        let time = time.as_secs_f32().min(0.05);
        let dab = Dab {
            radii: Vec2::splat(*radius),
            flow: time / count * (0.1 + 0.9 * *pressure),
            ..Dab::default()
        };
        *done = *at;
        let dabs = (1..=count as u32).map(|i| Dab {
            pos: from + way * (i as f32 / count),
            ..dab
        });
        let dabs = self.symmetry.repeat(dabs.collect());
        self.ops.push(CanvasOp::Dabs(dabs));
        true
    }

    /// What the opacity of the brush means for the tool.
    pub(crate) fn opacity_name(&self) -> &'static str {
        if self.tool.smears().is_some() || self.is_liquifying() {
            "Strength"
        } else {
            "Opacity"
        }
    }

    pub fn is_liquifying(&self) -> bool {
        self.tool == ToolMode::Liquify
    }

    /// `around` is a line on the canvas.
    fn fill_shape(&mut self, around: Vec<Vec2>) {
        let mut paint = self.plain_paint();
        if self.lasso_erases {
            (paint.erase, paint.opacity) = (true, 1.0);
        } else {
            self.remember_color();
        }
        let shapes = self.symmetry.repeat_line(around);
        self.ops.push(CanvasOp::FillShapes { shapes, paint });
    }

    /// `around` is a line on the canvas.
    fn select(&mut self, around: Vec<Vec2>) {
        let lo = around.iter().copied().reduce(Vec2::min).unwrap_or_default();
        let hi = around.iter().copied().reduce(Vec2::max).unwrap_or_default();
        let least = LEAST_SELECTION * self.pixels_per_point / self.view.zoom;
        if (hi - lo).max_element() >= least {
            let how = self.combine;
            self.ops.push(CanvasOp::Select { around, how });
        } else if self.combine == Combine::Replace && self.has_selection {
            // A tap somewhere else.
            self.ops.push(CanvasOp::Selection(SelectionOp::Nothing));
        }
    }

    fn extend_stroke(&mut self, point: StrokePoint) {
        let Some(drawing) = &mut self.drawing else {
            return;
        };
        if drawing.recent.len() == 64 {
            drawing.recent.drain(..32);
        }
        drawing.recent.push(point);
        match &mut drawing.work {
            Work::Stroke(stroke) => {
                let mut dabs = Vec::new();
                stroke.push(point, &mut dabs);
                if !dabs.is_empty() {
                    self.ops.push(CanvasOp::Dabs(self.symmetry.repeat(dabs)));
                }
            }
            Work::Center => {
                let size = Vec2::new(self.canvas.width as f32, self.canvas.height as f32);
                self.symmetry.center = point.pos.clamp(Vec2::ZERO, size);
            }
            Work::Press { at, pressure, .. } => {
                (*at, *pressure) = (point.pos, point.pressure);
            }
            Work::Lasso(_, points) => {
                let last = points.last().expect("it starts with one");
                if last.distance(point.pos) * self.view.zoom >= LASSO_STEP {
                    points.push(point.pos);
                }
            }
            Work::Shape { to, .. } | Work::Box { to, .. } | Work::Tap(_, to) => *to = point.pos,
            Work::Move { grip, from, start } => {
                self.moving = Some(start.dragged(*grip, *from, point.pos));
            }
            Work::Frame { grip, from, start } => {
                let scale = self.pixels_per_point / self.view.zoom;
                self.crop = Some(start.dragged(*grip, *from, point.pos, scale));
            }
        }
    }

    fn end_stroke(&mut self) {
        if let Some(drawing) = self.drawing.take() {
            if matches!(drawing.work, Work::Center) {
                self.placing_center = false;
                return;
            }
            if matches!(drawing.work, Work::Frame { .. }) {
                return;
            }
            self.painted = true;
            let mut dabs = Vec::new();
            match drawing.work {
                Work::Stroke(stroke) => stroke.finish(&mut dabs),
                Work::Shape { from, to, .. } if from == to => {
                    self.ops.push(CanvasOp::Cancel);
                    return;
                }
                Work::Shape {
                    tool,
                    brush,
                    seed,
                    from,
                    to,
                } => dabs = shape_dabs(tool, &brush, seed, from, to),
                Work::Lasso(ToolMode::LassoFill, points) => return self.fill_shape(points),
                Work::Lasso(_, points) => return self.select(points),
                Work::Press { .. } => {}
                Work::Box { from, to } => {
                    let (a, b) = (Vec2::new(to.x, from.y), Vec2::new(from.x, to.y));
                    return self.select(vec![from, a, to, b]);
                }
                Work::Tap(..) | Work::Move { .. } | Work::Center | Work::Frame { .. } => return,
            }
            if !dabs.is_empty() {
                self.ops.push(CanvasOp::Dabs(self.symmetry.repeat(dabs)));
            }
            self.ops.push(CanvasOp::End);
        }
    }

    fn cancel_stroke(&mut self) {
        match self.drawing.take().map(|d| d.work) {
            Some(Work::Stroke(_) | Work::Press { .. } | Work::Shape { .. }) => {
                self.ops.push(CanvasOp::Cancel)
            }
            Some(Work::Move { start, .. }) => self.moving = Some(start),
            Some(Work::Frame { start, .. }) => self.crop = Some(start),
            _ => {}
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
                CanvasOp::BeginSmear(_) => Some("begin smearing"),
                CanvasOp::BeginWarp(_) => Some("begin liquify"),
                CanvasOp::FillShapes { .. } => Some("fill shapes"),
                CanvasOp::Dabs(_) => None,
                CanvasOp::End => Some("end"),
                CanvasOp::Cancel => Some("cancel"),
                CanvasOp::Undo => Some("undo"),
                CanvasOp::Redo => Some("redo"),
                CanvasOp::Pick(_) => Some("pick"),
                CanvasOp::Layer(_) => Some("layer"),
                CanvasOp::Select { .. } => Some("select"),
                CanvasOp::SelectColor { .. } => Some("select colour"),
                CanvasOp::FillColor { .. } => Some("fill"),
                CanvasOp::FillSelected(_) => Some("fill selected"),
                CanvasOp::Selection(_) => Some("selection"),
                CanvasOp::Lift => Some("lift"),
                CanvasOp::Place => Some("place"),
                CanvasOp::PutBack => Some("put back"),
                CanvasOp::FrameSelection => Some("frame selection"),
                CanvasOp::Crop { .. } => Some("crop"),
                CanvasOp::Resize(_) => Some("resize"),
                CanvasOp::Adjust => Some("adjust"),
                CanvasOp::EndAdjust(Some(_)) => Some("keep colours"),
                CanvasOp::EndAdjust(None) => Some("old colours"),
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

    /// The one of the number pad, for example, is no shortcut.
    #[test]
    fn enter_and_escape_decide_everything_undecided() {
        for (key, moved, colours) in [
            (EditKey::Enter, "place", "keep colours"),
            (EditKey::Escape, "put back", "old colours"),
        ] {
            let mut app = app();
            let press = InputEvent::Key(KeyPress {
                key: Some(key),
                ..Default::default()
            });
            assert!(!app.handle(press));
            app.act(Action::UseTool(ToolMode::Move));
            app.lifted(Ok([Vec2::ZERO, Vec2::splat(9.0)]));
            assert!(app.handle(press));
            app.act(Action::UseTool(ToolMode::Adjust));
            app.adjust_ready(Ok(()));
            assert!(app.handle(press));
            assert_eq!(ops(&mut app), ["lift", moved, "adjust", colours]);
        }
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

    /// Press, move and lift with the pen.
    fn drag(app: &mut App, points: &[(f32, f32)]) {
        let last = points.len() - 1;
        for (i, &(x, y)) in points.iter().enumerate() {
            let ms = 1000 + 10 * i as u64;
            let phase = if i == 0 { Phase::Down } else { Phase::Move };
            app.handle(sample(Tool::Pen, 9, phase, x, y, ms));
            if i == last {
                app.handle(sample(Tool::Pen, 9, Phase::Up, x, y, ms + 5));
            }
        }
    }

    #[test]
    fn a_lasso_selects_and_a_tap_deselects() {
        let mut app = app();
        app.set_mode(ToolMode::Lasso);
        app.handle(sample(Tool::Pen, 9, Phase::Down, 500.0, 300.0, 0));
        app.handle(sample(Tool::Pen, 9, Phase::Move, 600.0, 400.0, 10));
        assert_eq!(app.marks().len(), 2, "there and back");
        app.handle(sample(Tool::Pen, 9, Phase::Cancel, 600.0, 400.0, 20));
        assert!(ops(&mut app).is_empty() && app.marks().is_empty());

        app.combine = Combine::Add;
        let path = [(500.0, 300.0), (700.0, 300.0), (700.0, 500.0)];
        drag(&mut app, &path);
        match app.take_ops().as_slice() {
            [CanvasOp::Select { around, how }] => {
                assert_eq!(*how, Combine::Add);
                let on_screen: Vec<_> = around.iter().map(|p| app.view.to_screen(*p)).collect();
                assert_eq!(on_screen.len(), 3);
                assert!(on_screen[1].distance(Vec2::new(700.0, 300.0)) < 0.1);
            }
            other => panic!("{other:?}"),
        }
        app.has_selection = true;
        drag(&mut app, &[(500.0, 300.0), (501.0, 300.0)]);
        assert!(ops(&mut app).is_empty(), "nothing to add");
        app.combine = Combine::Replace;
        app.set_mode(ToolMode::Box);
        drag(&mut app, &[(500.0, 300.0), (501.0, 300.0)]);
        let nothing = CanvasOp::Selection(SelectionOp::Nothing);
        assert_eq!(app.take_ops(), [nothing]);
        // It can be painted inside of it after that.
        app.set_mode(ToolMode::Paint);
        assert!(ops(&mut app).is_empty());
    }

    #[test]
    fn a_pinch_does_not_fill() {
        let mut app = app();
        app.set_mode(ToolMode::Fill);
        app.handle(touch(1, Phase::Down, 600.0, 500.0, 0));
        app.handle(touch(2, Phase::Down, 900.0, 500.0, 10));
        app.handle(touch(2, Phase::Up, 900.0, 500.0, 500));
        app.handle(touch(1, Phase::Up, 600.0, 500.0, 510));
        assert!(ops(&mut app).is_empty());
        app.handle(touch(1, Phase::Down, 600.0, 500.0, 1000));
        app.handle(touch(1, Phase::Up, 600.0, 500.0, 1100));
        assert_eq!(ops(&mut app), ["fill"]);
    }

    #[test]
    fn moving_ends_with_the_next_tool_or_is_taken_back() {
        let mut app = app();
        app.set_mode(ToolMode::Move);
        assert_eq!(ops(&mut app), ["lift"]);
        app.lifted(Ok([Vec2::splat(1000.0), Vec2::splat(3000.0)]));
        let middle = app.view.to_screen(Vec2::splat(2000.0));
        let zoom = app.view.zoom;
        let drag_right = |app: &mut App| {
            drag(
                app,
                &[(middle.x, middle.y), (middle.x + 200.0 * zoom, middle.y)],
            );
        };
        drag_right(&mut app);
        let moved = app.change().unwrap().translation;
        assert!(moved.distance(Vec2::new(200.0, 0.0)) <= 1.0, "{moved}");
        // The layers are about to change, which has to wait for this.
        app.layer(LayerOp::Add);
        assert_eq!(ops(&mut app), ["place", "layer"]);
        assert_eq!((app.mode(), app.moving()), (ToolMode::Paint, None));

        app.set_mode(ToolMode::Move);
        app.lifted(Ok([Vec2::splat(1000.0), Vec2::splat(3000.0)]));
        drag_right(&mut app);
        app.act(Action::Undo);
        assert_eq!(ops(&mut app), ["lift", "put back"]);

        app.set_mode(ToolMode::Move);
        app.lifted(Err("Nothing there"));
        assert_eq!(app.mode(), ToolMode::Paint);
        assert_eq!(app.take_notice(), Some("Nothing there"));
        app.layer_visible = false;
        app.set_mode(ToolMode::Move);
        assert_eq!(app.mode(), ToolMode::Paint);
    }

    #[test]
    fn colours_are_kept_or_taken_back_like_a_move() {
        let strong = Adjustment {
            saturation: 40.0,
            ..Default::default()
        };
        let start = |app: &mut App| {
            app.set_mode(ToolMode::Adjust);
            assert_eq!(app.take_ops(), [CanvasOp::Adjust]);
            app.adjust_ready(Ok(()));
            let adjusting = app.adjusting_mut().unwrap();
            assert!(adjusting.adjustment.is_neutral(), "always starts anew");
            adjusting.adjustment = strong;
        };
        let keep = CanvasOp::EndAdjust(Some(strong));
        let mut app = app();
        start(&mut app);
        app.act(Action::Confirm);
        assert_eq!(app.take_ops(), std::slice::from_ref(&keep));
        assert_eq!((app.mode(), app.adjusting()), (ToolMode::Paint, None));
        for action in [Action::Abandon, Action::Undo] {
            start(&mut app);
            app.act(action);
            assert_eq!(app.take_ops(), [CanvasOp::EndAdjust(None)]);
            assert_eq!((app.mode(), app.adjusting()), (ToolMode::Paint, None));
        }
        // Whatever comes next has to wait for it.
        start(&mut app);
        app.layer(LayerOp::Add);
        assert_eq!(
            app.take_ops(),
            [keep.clone(), CanvasOp::Layer(LayerOp::Add)]
        );
        start(&mut app);
        app.set_mode(ToolMode::Move);
        assert_eq!(app.take_ops(), [keep.clone(), CanvasOp::Lift]);
        app.set_mode(ToolMode::Paint);
        app.take_ops();

        // Nothing is painted until it is decided, but the view can be changed.
        start(&mut app);
        drag(&mut app, &[(500.0, 300.0), (700.0, 300.0)]);
        assert!(app.take_ops().is_empty() && !app.is_drawing());
        assert!(app.take_notice().is_some());
        app.finger_paint = FingerPaint::Always;
        let zoom = app.view.zoom;
        app.handle(touch(1, Phase::Down, 600.0, 500.0, 5000));
        app.handle(touch(2, Phase::Down, 900.0, 500.0, 5010));
        app.handle(touch(2, Phase::Move, 1200.0, 500.0, 5020));
        assert!(app.view.zoom > zoom * 1.5);
        app.handle(touch(1, Phase::Up, 600.0, 500.0, 5030));
        app.handle(touch(2, Phase::Up, 1200.0, 500.0, 5040));
        assert!(app.take_ops().is_empty() && app.take_notice().is_none());
        assert_eq!(app.adjusting().unwrap().adjustment, strong);
        // The other end of the pen erases.
        app.handle(sample(Tool::Eraser, 9, Phase::Down, 500.0, 400.0, 9000));
        app.handle(sample(Tool::Eraser, 9, Phase::Up, 500.0, 400.0, 9010));
        assert_eq!(ops(&mut app), ["keep colours", "begin erasing", "end"]);
    }

    #[test]
    fn colours_that_cannot_be_adjusted() {
        let mut app = app();
        app.set_mode(ToolMode::Adjust);
        app.adjust_ready(Err("Nothing there"));
        assert_eq!((app.mode(), app.adjusting()), (ToolMode::Paint, None));
        assert_eq!(app.take_notice(), Some("Nothing there"));
        app.take_ops();
        // Too late, as something else was chosen.
        app.set_mode(ToolMode::Adjust);
        app.set_mode(ToolMode::Move);
        app.adjust_ready(Err("Nothing there"));
        app.adjust_ready(Ok(()));
        assert_eq!((app.mode(), app.adjusting()), (ToolMode::Move, None));
        app.set_mode(ToolMode::Paint);
        app.layer_visible = false;
        app.set_mode(ToolMode::Adjust);
        assert_eq!(app.mode(), ToolMode::Paint);
        assert!(app.take_notice().is_some());
    }

    #[test]
    fn shapes_follow_the_pointer_until_it_is_lifted() {
        let mut app = app();
        app.set_mode(ToolMode::Line);
        app.handle(sample(Tool::Pen, 9, Phase::Down, 500.0, 300.0, 0));
        assert!(app.tail(Duration::ZERO).is_empty());
        for (x, y) in [(900.0, 700.0), (700.0, 300.0)] {
            app.handle(sample(Tool::Pen, 9, Phase::Move, x, y, 10));
            let tail = app.tail(Duration::from_millis(8));
            let end = app.view.to_screen(tail.last().unwrap().pos);
            assert!(end.distance(Vec2::new(x, y)) < 3.0, "{end}");
        }
        app.handle(sample(Tool::Pen, 9, Phase::Up, 700.0, 300.0, 20));
        assert_eq!(ops(&mut app), ["begin", "end"]);
        drag(&mut app, &[(500.0, 300.0)]);
        assert_eq!(ops(&mut app), ["begin", "cancel"], "that was a tap");
    }

    #[test]
    fn a_mirrored_view_stays_mirrored_when_it_is_fitted() {
        let mut app = app();
        app.set_fit_inset([100.0, 0.0, 0.0, 0.0]);
        let left = app.view.to_screen(Vec2::ZERO).x;
        app.act(Action::MirrorView);
        app.act(Action::FitView);
        let right = app.view.to_screen(Vec2::ZERO).x;
        let other = app.view.to_screen(Vec2::new(4096.0, 0.0)).x;
        assert!((other - left).abs() < 0.1 && right > left, "{left} {other}");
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

    #[test]
    fn smudging_uses_a_brush_of_its_own_and_shows_nothing_provisional() {
        let mut app = app();
        app.act(Action::UseTool(ToolMode::Smudge));
        assert_eq!(app.active_brush().name, "Smudge");
        app.active_brush_mut().size = 300.0;
        app.handle(sample(Tool::Pen, 1, Phase::Down, 500.0, 400.0, 0));
        app.handle(sample(Tool::Pen, 1, Phase::Move, 600.0, 400.0, 10));
        app.handle(sample(Tool::Pen, 1, Phase::Move, 700.0, 400.0, 20));
        assert!(app.tail(Duration::from_millis(10)).is_empty());
        app.handle(sample(Tool::Pen, 1, Phase::Up, 700.0, 400.0, 30));
        assert_eq!(ops(&mut app), ["begin smearing", "end"]);
        assert!(app.recent_colors().is_empty());
        app.act(Action::UseTool(ToolMode::Blur));
        assert_ne!(app.active_brush().size, 300.0);
    }

    #[test]
    fn symmetry_repeats_strokes_and_its_centre_can_be_moved() {
        let mut app = app();
        app.symmetry.kind = crate::SymmetryKind::LeftRight;
        app.symmetry.center = Vec2::new(2000.0, 0.0);
        app.handle(sample(Tool::Mouse, 1, Phase::Down, 500.0, 400.0, 0));
        app.handle(sample(Tool::Mouse, 1, Phase::Move, 560.0, 400.0, 10));
        let tail = app.tail(Duration::ZERO);
        app.handle(sample(Tool::Mouse, 1, Phase::Up, 560.0, 400.0, 20));
        let mut dabs = tail;
        for op in app.take_ops() {
            if let CanvasOp::Dabs(more) = op {
                dabs.extend(more);
            }
        }
        assert!(dabs.len() > 8);
        for pair in dabs.chunks(2) {
            assert!((pair[0].pos.x + pair[1].pos.x - 4000.0).abs() < 0.1);
            assert_eq!(pair[0].pos.y, pair[1].pos.y);
        }

        app.placing_center = true;
        app.handle(sample(Tool::Mouse, 1, Phase::Down, 500.0, 400.0, 30));
        app.handle(sample(Tool::Mouse, 1, Phase::Move, 700.0, 300.0, 40));
        app.handle(sample(Tool::Mouse, 1, Phase::Up, 700.0, 300.0, 50));
        let center = app.view.to_screen(app.symmetry.center);
        assert!(center.distance(Vec2::new(700.0, 300.0)) < 0.5, "{center}");
        assert!(!app.placing_center && ops(&mut app).is_empty());
        assert_eq!(app.marks().len(), 2);
        app.set_canvas(CanvasSize::new(100, 200));
        assert_eq!(app.symmetry.center, Vec2::new(50.0, 100.0));
    }

    #[test]
    fn cropping_waits_for_done() {
        let mut app = app();
        app.navigate(Vec2::ZERO, Vec2::ZERO, 3.0, 0.2);
        let view = app.view;
        // A pen was here, so fingers do not paint.
        app.handle(sample(Tool::Pen, 9, Phase::Hover, 0.0, 0.0, 0));
        app.layer_visible = false;
        app.act(Action::UseTool(ToolMode::Crop));
        assert_eq!(app.mode(), ToolMode::Crop);
        assert!(app.view != view, "all of it can be seen");
        assert_eq!(app.crop().unwrap().size(), app.canvas);

        // With a finger from the lower right corner.
        let screen = |app: &App, x, y| app.view.to_screen(Vec2::new(x, y));
        let from = screen(&app, 4096.0, 4096.0) - 8.0;
        let to = screen(&app, 2000.0, 1000.0) - 8.0;
        app.handle(touch(1, Phase::Down, from.x, from.y, 1000));
        app.handle(touch(1, Phase::Move, to.x, to.y, 1100));
        let CanvasSize { width, height } = app.crop().unwrap().size();
        assert!(width.abs_diff(2000) < 3 && height.abs_diff(1000) < 3);
        // A second one means zooming, and takes that back.
        app.handle(touch(2, Phase::Down, 700.0, 100.0, 1120));
        assert_eq!(app.crop().unwrap().size(), app.canvas);
        let zoom = app.view.zoom;
        app.handle(touch(2, Phase::Move, 100.0, 100.0, 1150));
        assert!(app.view.zoom > zoom);
        app.handle(touch(1, Phase::Up, to.x, to.y, 1160));
        app.handle(touch(2, Phase::Up, 100.0, 100.0, 1170));
        assert!(ops(&mut app).is_empty());

        // All ways to leave it at that.
        type Way = fn(&mut App);
        let ways: [Way; 7] = [
            |app| app.act(Action::Undo),
            |app| app.act(Action::Redo),
            |app| app.act(Action::Abandon),
            |app| app.act(Action::NextBrush),
            |app| app.act(Action::PickColor),
            |app| {
                app.handle(InputEvent::Key(KeyPress {
                    key: Some(EditKey::Escape),
                    ..Default::default()
                }));
            },
            // Nothing was chosen.
            |app| app.act(Action::Confirm),
        ];
        app.act(Action::Abandon);
        app.view = view;
        for way in ways {
            app.act(Action::UseTool(ToolMode::Crop));
            assert!(app.crop().is_some());
            way(&mut app);
            assert!(app.crop().is_none() && app.mode() != ToolMode::Crop);
            assert_eq!(app.view, view, "back to what was seen before");
            assert!(ops(&mut app).is_empty());
            app.set_mode(ToolMode::Paint);
        }

        app.has_selection = true;
        app.act(Action::UseTool(ToolMode::Crop));
        assert_eq!(ops(&mut app), ["frame selection"]);
        let bounds = [IVec2::new(10, 20), IVec2::new(210, 120)];
        app.frame(Some(bounds));
        app.handle(InputEvent::Key(KeyPress {
            key: Some(EditKey::Enter),
            ..Default::default()
        }));
        let crop = CanvasOp::Crop {
            origin: bounds[0],
            size: CanvasSize::new(200, 100),
        };
        assert_eq!(app.take_ops(), [crop]);
        assert!(app.crop().is_none());
    }

    #[test]
    fn the_view_from_before_cropping_follows() {
        let mut app = app();
        app.navigate(Vec2::ZERO, Vec2::new(30.0, 0.0), 3.0, 0.2);
        let (view, viewport) = (app.view, app.viewport());
        // The tablet is turned in the meantime.
        app.act(Action::UseTool(ToolMode::Crop));
        let turned = Vec2::new(viewport.y, viewport.x);
        app.set_viewport(turned, 1.0);
        app.act(Action::Abandon);
        let middle = view.to_canvas(viewport * 0.5);
        assert!(app.view.to_canvas(turned * 0.5).distance(middle) < 0.1);

        app.set_viewport(viewport, 1.0);
        app.act(Action::UseTool(ToolMode::Crop));
        app.act(Action::MirrorView);
        app.act(Action::Abandon);
        assert!(app.view.mirrored, "that was asked for");
        assert!(app.view.to_canvas(viewport * 0.5).distance(middle) < 0.1);
    }

    #[test]
    fn symmetry_stays_with_the_picture() {
        let mut app = app();
        let small = CanvasSize::new(1000, 500);
        let cut = Affine2::from_translation(Vec2::new(-100.0, -300.0));
        // Nobody chose the middle yet.
        app.reshaped(small, cut);
        assert_eq!(app.canvas, small);
        assert_eq!(app.symmetry.center, Vec2::new(500.0, 250.0));
        app.symmetry.kind = crate::SymmetryKind::LeftRight;
        app.symmetry.center.x = 50.0;
        let twice = Affine2::from_scale(Vec2::splat(2.0));
        app.reshaped(CanvasSize::new(2000, 1000), twice);
        assert_eq!(app.symmetry.center, Vec2::new(100.0, 500.0));
        app.reshaped(small, cut);
        assert_eq!(app.symmetry.center, Vec2::new(0.0, 200.0));
        app.reshaped(CanvasSize::new(2000, 1000), cut.inverse());
        assert_eq!(app.symmetry.center, Vec2::new(100.0, 500.0));
    }
}
