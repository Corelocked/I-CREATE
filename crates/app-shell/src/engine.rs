mod photoshop;
mod sharing;
mod stuck;
mod writing;

use self::sharing::Sharing;
use self::stuck::{Remedy, Stuck};
use self::writing::Writing;
use crate::adding::{Adding, Found, Loaded, Source};
use crate::files::{self, Document, Done, Saver, Stamp, Target};
use crate::film::{Film, Recorder};
use crate::fonts::{FontNews, PATIENCE};
use crate::gallery::{Gallery, GalleryOp, PictureKey, file_name};
use crate::gallery_view::GalleryInfo;
use crate::import::{self, Imported, import};
use crate::pad::Pad;
use crate::photo;
use crate::photoshop::{Converted, Reading, is_photoshop};
use crate::reference::Reference;
use crate::shelf::ShelfKeeper;
use crate::video::{self, Length, VideoMaker};
use crate::{
    App, AppUi, BrushPreviews, CanvasOp, FileCommand, FileRequest, FrameStats, Guides, InputEvent,
    Interface, LayerOp, Leave, Placement, SelectionOp, ShellRequest, StatsInfo, Summary,
    TextAnswer, ToolMode, UiInfo, fill_test_layers,
};
use brush_engine::TipImage;
use brush_io::BrushId;
use core_engine::{
    CanvasSize, InputSample, LayerId, LayerStack, Phase, PointerButton, Selection, Surface,
    TextBlock, Tool,
};
use document_io::Picture;
use glam::Vec2;
use gpu_renderer::{
    Acquired, AdjustError, GpuCanvas, GpuContext, GradientError, LiftError, PendingPixels,
    PictureError, PoolFull, PresentPreference, Renderer, TileBudget, WindowSurface, wgpu,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender, channel, sync_channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const STATS_INTERVAL: Duration = Duration::from_millis(250);
/// Save automatically once nothing has happened for this long...
const AUTOSAVE_PAUSE: Duration = Duration::from_secs(2);
/// ...but not more often than this.
const AUTOSAVE_INTERVAL: Duration = Duration::from_secs(30);
/// A longer pause between strokes than this does not count as time spent painting.
const LONGEST_THOUGHT: Duration = Duration::from_secs(60);
/// The most between the two clicks of one.
const DOUBLE_CLICK: Duration = Duration::from_millis(400);
const BENCH_WARM_UP: Duration = Duration::from_millis(500);
/// Tablet Back is ignored right after pen input to prevent accidental edge-gesture exits.
const BACK_PEN_GUARD: Duration = Duration::from_millis(500);
/// Second Back within this window leaves the canvas for the gallery on tablets.
const BACK_CONFIRM: Duration = Duration::from_secs(2);
/// Android ends apps that take several seconds to go to the background.
const PAUSE_PATIENCE: Duration = Duration::from_secs(2);
const READING: &str = "Reading the picture...";
const OUT_OF_MEMORY: &str = "Out of graphics memory. Merge or delete layers to go on";
const STROKE_CUT: &str =
    "One stroke that mixes colours cannot cover any more. Paint the rest with a new one";
const TOO_MANY_LAYERS: &str = "There is no room for more layers";
const NO_ROOM_FOR_MASK: &str =
    "Not enough graphics memory for this mask. Merge or delete layers first";

pub struct EngineConfig {
    pub interface: Interface,
    pub canvas: CanvasSize,
    pub budget: TileBudget,
    pub present: PresentPreference,
    /// Frames that may be queued for display. 1 responds a refresh sooner, 2 tolerates
    /// scheduling hiccups.
    pub frame_latency: u32,
    /// Play a scene for this long, then report through `on_bench_done`.
    pub bench: Option<(BenchScene, Duration)>,
    /// Fill this many layers for the scene, with the active one in the middle.
    pub bench_layers: usize,
    pub on_bench_done: Option<Box<dyn FnOnce(BenchReport) + Send>>,
    /// Where to keep the current state between runs.
    pub session: Option<PathBuf>,
    /// The folder with all artworks. Only for one instance at a time. Without it, documents are
    /// just files that the user opens and saves.
    pub gallery: Option<PathBuf>,
    /// A folder for brushes and palettes. They are only written there if there is a `session`,
    /// so that several windows do not get in each other's way.
    pub brushes: Option<PathBuf>,
    /// Where apps cannot write files wherever the user likes, they are written to this folder
    /// and then handed over.
    pub outbox: Option<PathBuf>,
    /// How to make videos, if the system can do that.
    pub video: Option<VideoMaker>,
    /// Called on the render thread. Has to return at once and answer through
    /// [`EngineHandle::file`].
    pub on_request: Box<dyn Fn(ShellRequest) + Send>,
    /// Called on the render thread when it cannot continue.
    pub on_error: Box<dyn Fn(String) + Send>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BenchScene {
    /// Spin and zoom a canvas with every tile in use.
    Navigate,
    /// Scribble with a very large brush, one stroke after the other.
    Draw,
}

#[derive(Clone, Debug)]
pub struct BenchReport {
    pub gpu: String,
    pub present_mode: String,
    pub size: (u32, u32),
    pub refresh_hz: f64,
    pub summary: Summary,
}

#[derive(Clone, Copy, Debug)]
pub struct SurfaceInfo {
    pub width: u32,
    pub height: u32,
    pub pixels_per_point: f32,
    pub refresh_hz: f64,
}

enum Message {
    Input(InputEvent),
    SurfaceCreated(wgpu::Surface<'static>, SurfaceInfo),
    SurfaceChanged(SurfaceInfo),
    /// Replies with the number of frames presented to the surface.
    SurfaceDestroyed(SyncSender<u64>),
    ReleasePointers,
    Pause,
    File(FileCommand),
    /// One that the gallery asked for, or `None` if there is none.
    Picture(PictureKey, Option<Picture>),
    /// How much of the video is done.
    VideoProgress(f32),
    /// With what would have stopped it.
    VideoDone(PathBuf, Result<(), String>, Arc<AtomicBool>),
    /// With what would have stopped it.
    PictureLoaded(Result<Found, String>, Arc<AtomicBool>),
    /// What the platform should do with a copy, or what went wrong.
    CopyReady(Result<ShellRequest, String>),
    /// With what would have stopped it.
    ReferenceReady(Result<Reference, String>, Arc<AtomicBool>),
    /// With what would have stopped it.
    PhotoshopRead(Result<Arc<Converted>, String>, Arc<AtomicBool>),
    /// Texts that were drawn, and everything else about fonts.
    Fonts(FontNews),
    Shutdown,
}

/// Feeds input from places that cannot reach the [`EngineHandle`]. Never blocks.
#[derive(Clone)]
pub struct InputSender(Sender<Message>);

impl InputSender {
    pub fn send(&self, event: InputEvent) {
        // Fails only once the engine is gone, when input no longer matters.
        let _ = self.0.send(Message::Input(event));
    }
}

/// Owned by the platform's UI thread. Nothing here waits for rendering, except
/// [`EngineHandle::surface_destroyed`] and dropping the handle.
pub struct EngineHandle {
    sender: Sender<Message>,
    thread: Option<JoinHandle<()>>,
}

impl EngineHandle {
    pub fn spawn(instance: wgpu::Instance, config: EngineConfig) -> Self {
        let (sender, receiver) = channel();
        let own_sender = sender.clone();
        let thread = std::thread::Builder::new()
            .name("render".into())
            .spawn(move || Engine::new(instance, config, own_sender, receiver).run())
            .expect("could not start the render thread");
        Self {
            sender,
            thread: Some(thread),
        }
    }

    pub fn input(&self, event: InputEvent) {
        self.send(Message::Input(event));
    }

    pub fn input_sender(&self) -> InputSender {
        InputSender(self.sender.clone())
    }

    /// Hand over a new surface. Create it on the platform's UI thread: window handles are
    /// not valid anywhere else on Windows.
    pub fn surface_created(&self, surface: wgpu::Surface<'static>, info: SurfaceInfo) {
        self.send(Message::SurfaceCreated(surface, info));
    }

    pub fn surface_changed(&self, info: SurfaceInfo) {
        self.send(Message::SurfaceChanged(info));
    }

    /// Returns once the GPU no longer uses the surface, as Android's `surfaceDestroyed`
    /// requires. Yields the number of frames that were presented to it, or `None` if the
    /// render thread is gone.
    pub fn surface_destroyed(&self) -> Option<u64> {
        let (reply, done) = sync_channel(1);
        self.send(Message::SurfaceDestroyed(reply));
        done.recv().ok()
    }

    pub fn release_pointers(&self) {
        self.send(Message::ReleasePointers);
    }

    /// The program may be ended without notice from now on, so everything is saved.
    pub fn pause(&self) {
        self.send(Message::Pause);
    }

    pub fn file(&self, command: FileCommand) {
        self.send(Message::File(command));
    }

    /// Whether anything sent here still has an effect.
    pub fn is_running(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }

    fn send(&self, message: Message) {
        // The thread only ends early after reporting through `on_error`.
        let _ = self.sender.send(message);
    }
}

impl Drop for EngineHandle {
    fn drop(&mut self) {
        self.send(Message::Shutdown);
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            log::error!("the render thread panicked");
        }
    }
}

/// A picture that belongs to a brush.
#[derive(Clone, Copy)]
enum Part {
    Tip,
    Paper,
}

/// Records how the document comes to be.
struct Timelapse {
    recorder: Recorder,
    size: (u32, u32),
    /// A picture that is not here yet, and its size.
    pending: Option<(PendingPixels, (u32, u32))>,
    /// The canvas revision that was seen last.
    seen: u64,
    /// Since the last picture.
    changes: usize,
}

impl Timelapse {
    fn new(film: Film, revision: u64) -> Self {
        Self {
            size: film.size(),
            seen: revision,
            // One of the empty canvas.
            changes: if film.is_empty() { usize::MAX } else { 0 },
            pending: None,
            recorder: Recorder::new(film),
        }
    }

    /// Whether to come back soon, even if nothing happens.
    fn is_waiting(&self) -> bool {
        self.pending.is_some() || (self.is_due() && self.recorder.is_busy())
    }

    fn is_due(&self) -> bool {
        self.changes >= self.recorder.stride()
    }

    fn collect(&mut self, renderer: &Renderer, wait: bool) {
        self.pending = match self.pending.take() {
            Some((pending, size)) if wait => {
                self.recorder.picture(pending.wait(&renderer.gpu), size);
                None
            }
            Some((pending, size)) => match pending.try_take(&renderer.gpu) {
                Ok(pixels) => {
                    pixels
                        .into_iter()
                        .for_each(|p| self.recorder.picture(p, size));
                    None
                }
                Err(pending) => Some((pending, size)),
            },
            None => None,
        };
    }

    /// With `all`, even the last change is in it afterwards.
    fn update(&mut self, renderer: &mut Renderer, all: bool) {
        self.collect(renderer, all);
        let revision = renderer.canvas.revision();
        if self.seen != revision {
            self.seen = revision;
            self.changes = self.changes.saturating_add(1);
        }
        let due = if all {
            self.changes > 0
        } else {
            self.is_due() && self.pending.is_none() && !self.recorder.is_busy()
        };
        if due {
            self.changes = 0;
            let size = Film::fit(self.size, renderer.canvas.size());
            self.pending = Some((renderer.picture(size, true), size));
            if all {
                self.collect(renderer, true);
            }
        }
    }
}

struct VideoJob {
    thread: JoinHandle<()>,
    stop: Arc<AtomicBool>,
}

struct Active {
    surface: WindowSurface,
    info: SurfaceInfo,
    frames: u64,
}

struct Bench {
    scene: BenchScene,
    /// Seconds of input already played.
    played: f64,
    duration: Duration,
    started: Option<Instant>,
    /// Since when nothing can be drawn, for example because the window is minimised.
    paused: Option<Instant>,
    stats: Option<FrameStats>,
}

struct Engine {
    // Kept outside the renderer because the device is only created with the first surface.
    instance: wgpu::Instance,
    /// For threads that have something to tell this one.
    sender: Sender<Message>,
    receiver: Receiver<Message>,
    config: EngineConfig,
    app: App,
    ui: AppUi,
    renderer: Option<Renderer>,
    active: Option<Active>,
    stuck: Stuck,
    stats: FrameStats,
    /// When the numbers in the overlay were last updated.
    stats_drawn: Option<Instant>,
    /// Something in the overlay changed since then.
    stats_stale: bool,
    /// The interface has to be drawn again at a new size.
    ui_lost: bool,
    bench: Option<Bench>,
    document: Document,
    gallery: Option<Gallery>,
    /// The setting for all brushes that is on disk.
    stabilizer: f32,
    /// Once there was something to show.
    previews: Option<BrushPreviews>,
    /// The user asked for the save that is going on.
    announce: bool,
    last_stroke: Option<Instant>,
    /// When the last frame was.
    last_hold: Option<Instant>,
    saver: Saver,
    timelapse: Timelapse,
    /// The one that is being made.
    video: Option<VideoJob>,
    video_length: Length,
    shelf_keeper: Option<ShelfKeeper>,
    /// Waiting for the user to choose a picture.
    tip_for: Option<(BrushId, Part)>,
    /// A picture that is about to get a layer.
    adding: Option<Adding>,
    /// A drawing that is about to be opened.
    photoshop: Option<Reading>,
    sharing: Sharing,
    writing: Writing,
    /// To try brushes on in the brush maker.
    pad: Pad,
    /// Where the platform was told that something can be typed.
    typing: Option<[f32; 4]>,
    writes_lines: bool,
    /// The pictures in the layers panel have to wait for the end of a stroke.
    pictures_wait: bool,
    /// The canvas revision in the session file.
    session_revision: u64,
    last_autosave: Instant,
    /// To be done once the document is saved.
    after_save: Option<Leave>,
    /// The last version of an artwork that was handed over for saving.
    handed_over: Option<(PathBuf, u64)>,
    /// The guides that were handed over with it, or came with the file.
    saved_guides: Option<Guides>,
    /// When the canvas took the place of the gallery.
    arrived: Option<Instant>,
    /// Pointer that was pressed too early to be meant for the canvas.
    too_early: Option<u64>,
    last_input: Instant,
    /// When pen or eraser input was last seen (even over the interface).
    last_pen_at: Option<Instant>,
    /// When the user first pressed Back on the tablet canvas.
    back_asked: Option<Instant>,
    /// The stroke on screen extends past the last sample.
    predicting: bool,
    dirty: bool,
    running: bool,
}

impl Engine {
    fn new(
        instance: wgpu::Instance,
        config: EngineConfig,
        sender: Sender<Message>,
        receiver: Receiver<Message>,
    ) -> Self {
        Self {
            instance,
            sender,
            receiver,
            app: {
                let mut app = App::new(config.canvas);
                app.can_share = config.outbox.is_some();
                app
            },
            ui: {
                let mut ui = AppUi::new(config.interface);
                ui.film.can_save = config.video.is_some();
                ui
            },
            renderer: None,
            active: None,
            stuck: Stuck::default(),
            stats: FrameStats::rolling(60.0),
            stats_drawn: None,
            stats_stale: false,
            ui_lost: true,
            bench: config.bench.map(|(scene, duration)| Bench {
                scene,
                played: 0.0,
                duration,
                started: None,
                paused: None,
                stats: None,
            }),
            document: Document::default(),
            gallery: None,
            stabilizer: 0.0,
            previews: None,
            announce: false,
            last_stroke: None,
            last_hold: None,
            saver: Saver::default(),
            timelapse: Timelapse::new(Film::new(config.canvas), 0),
            video: None,
            video_length: Length::default(),
            shelf_keeper: None,
            tip_for: None,
            adding: None,
            photoshop: None,
            sharing: Sharing::default(),
            writing: Writing::default(),
            pad: Pad::default(),
            typing: None,
            writes_lines: false,
            pictures_wait: false,
            session_revision: 0,
            last_autosave: Instant::now(),
            after_save: None,
            handed_over: None,
            saved_guides: None,
            arrived: None,
            too_early: None,
            last_input: Instant::now(),
            last_pen_at: None,
            back_asked: None,
            predicting: false,
            dirty: false,
            running: true,
            config,
        }
    }

    fn run(mut self) {
        self.open_shelf();
        self.open_gallery();
        while self.running {
            let result = if self.active.is_some() && (self.dirty || self.bench.is_some()) {
                self.frame()
            } else {
                self.idle()
            };
            if let Err(error) = result {
                (self.config.on_error)(error);
                // The canvas may still be fine, for example if only the window is gone.
                self.destroy_surface();
                self.finish_saving();
                break;
            }
        }
    }

    /// Nothing to draw: sleep until something happens.
    fn idle(&mut self) -> Result<(), String> {
        // Input often arrives slower than the display refreshes. Short gaps are still motion.
        let refresh_hz = self.active.as_ref().map_or(60.0, |a| a.info.refresh_hz);
        match self
            .receiver
            .recv_timeout(Duration::from_secs_f64(2.0 / refresh_hz))
        {
            Ok(message) => return self.handle(message),
            Err(RecvTimeoutError::Disconnected) => {
                self.running = false;
                return Ok(());
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
        self.stats.pause();
        if self.predicting && self.active.is_some() {
            // The pen stopped: take back what it was expected to draw.
            self.dirty = true;
            return Ok(());
        }
        if self.pictures_wait && self.active.is_some() && !self.is_layer_busy() {
            // Nothing else may ask for another frame.
            self.dirty = true;
            return Ok(());
        }
        if self.stats_stale && self.active.is_some() {
            // Motion ended between updates: one more frame to show where it ended.
            self.stats_drawn = None;
            self.dirty = true;
            return Ok(());
        }
        if self.active.is_some()
            && let Some(renderer) = &mut self.renderer
            && renderer.canvas.maintain(&renderer.gpu)
        {
            // Come back soon to collect what is on its way to RAM.
            return Ok(());
        }
        if self.can_record() && self.timelapse.is_waiting() {
            self.record();
            return Ok(());
        }
        if self.overview_is_due() {
            self.update_overview();
            return Ok(());
        }
        // What comes after saving would end a stroke, so that waits.
        if self.saver.is_busy() && !self.app.is_drawing() {
            self.pump_saver();
            return Ok(());
        }
        self.keep_shelf();
        let ui_shown = self.active.is_some() && self.app.ui_shown();
        let ui_due = self.ui.due().filter(|_| ui_shown);
        let autosave_due = self.autosave_due();
        if autosave_due.is_some_and(|due| due <= Instant::now()) {
            self.autosave();
            return Ok(());
        }
        let message = match ui_due.into_iter().chain(autosave_due).min() {
            None => self
                .receiver
                .recv()
                .map_err(|_| RecvTimeoutError::Disconnected),
            Some(due) => {
                let left = due.saturating_duration_since(Instant::now());
                self.receiver.recv_timeout(left)
            }
        };
        match message {
            Ok(message) => self.handle(message),
            Err(RecvTimeoutError::Timeout) => {
                self.dirty |= ui_shown && self.ui.needs_run();
                Ok(())
            }
            Err(RecvTimeoutError::Disconnected) => {
                self.running = false;
                Ok(())
            }
        }
    }

    fn handle(&mut self, message: Message) -> Result<(), String> {
        match message {
            Message::Input(event) => self.input(event),
            Message::SurfaceCreated(surface, info) => self.create_surface(surface, info)?,
            Message::SurfaceChanged(info) => self.resize(info),
            Message::SurfaceDestroyed(reply) => {
                let frames = self.destroy_surface();
                let _ = reply.send(frames);
            }
            Message::ReleasePointers => {
                self.app.release_pointers();
                self.ui.release_pointers();
                self.pad.release();
                self.too_early = None;
                self.dirty = true;
            }
            Message::Pause => {
                self.stuck.is_over();
                self.pad.release();
                self.app.release_pointers();
                self.app.place();
                self.update_canvas(Duration::ZERO);
                self.keep_shelf();
                // Those that come later are saved later, if the program is still there.
                self.finish_redrawing(PAUSE_PATIENCE);
                self.save_everything();
            }
            Message::File(command) => self.file_command(command),
            Message::Picture(key, picture) => {
                self.ui.show_picture(key, picture);
                self.dirty |= self.app.in_gallery;
            }
            Message::VideoProgress(share) => {
                if self.video.is_some() {
                    self.ui.film.making = Some(share);
                    self.ui.invalidate();
                    self.dirty |= self.active.is_some();
                }
            }
            Message::VideoDone(path, result, stop) => {
                // Those that were stopped are of no interest any more.
                if self
                    .video
                    .as_ref()
                    .is_some_and(|v| Arc::ptr_eq(&v.stop, &stop))
                {
                    self.video_done(path, result);
                }
            }
            Message::PictureLoaded(result, stop) => self.picture_loaded(result, &stop),
            Message::CopyReady(request) => self.copy_ready(request),
            Message::ReferenceReady(result, stop) => self.reference_ready(result, &stop),
            Message::PhotoshopRead(result, stop) => self.photoshop_read(result, &stop),
            Message::Fonts(news) => self.font_news(news),
            Message::Shutdown => {
                self.stop_video();
                self.adding.take().into_iter().for_each(Adding::finish);
                self.photoshop.take().into_iter().for_each(Reading::finish);
                self.destroy_surface();
                self.finish_saving();
                self.finish_fonts();
                self.running = false;
            }
        }
        Ok(())
    }

    fn input(&mut self, event: InputEvent) {
        self.last_input = Instant::now();
        if let InputEvent::Pointer(sample) = &event
            && matches!(sample.tool, Tool::Pen | Tool::Eraser)
        {
            self.last_pen_at = Some(self.last_input);
        }
        if let InputEvent::Pointer(sample) = &event
            && self.app.in_maker
            && !self.ui.is_holding()
            && self.pad.input(&mut self.app, sample)
        {
            self.dirty = true;
            return;
        }
        // Even once hidden, the interface has to see the end of what started on it.
        let taken = (self.app.ui_shown() || self.ui.is_holding())
            && match &event {
                InputEvent::Pointer(sample) => self.ui.pointer(sample, self.app.is_drawing()),
                InputEvent::Wheel { pos, steps, .. } => self.ui.wheel(*pos, *steps),
                InputEvent::Key(press) if self.ui.key(press) => true,
                InputEvent::PointerLeft => {
                    self.ui.pointer_left();
                    true
                }
                InputEvent::Action(_) | InputEvent::Key(_) | InputEvent::HoldPicker(_) => {
                    self.ui.invalidate();
                    false
                }
            };
        if taken
            && let InputEvent::Pointer(sample) = &event
            && matches!(sample.tool, Tool::Pen | Tool::Eraser)
        {
            // Keep one pen record across interface and canvas so palms don't slip through.
            self.app.pen.last_seen = Some(sample.timestamp);
        }
        let action = matches!(event, InputEvent::Action(_) | InputEvent::Key(_));
        let covered = self.app.in_gallery || self.app.in_maker;
        if !taken && (action || !covered) && !self.is_too_early(&event) {
            let crop = self.app.crop().copied();
            let moved = self.app.moving().map(Placement::is_changed);
            let writing = self.app.texting().map(|t| (t.focus, t.block.pos));
            let asks = self.app.text_question();
            self.dirty |= self.app.handle(event);
            // Its size is shown, and whether there is anything to reset.
            if self.app.crop().copied() != crop
                || self.app.moving().map(Placement::is_changed) != moved
                || self.app.texting().map(|t| (t.focus, t.block.pos)) != writing
                || self.app.text_question() != asks
            {
                self.ui.invalidate();
            }
        }
        self.dirty |= self.app.ui_shown() && self.ui.needs_run();
    }

    fn create_surface(
        &mut self,
        surface: wgpu::Surface<'static>,
        info: SurfaceInfo,
    ) -> Result<(), String> {
        self.destroy_surface();
        // A window that is still being typed in, like the one for a name, is told again.
        self.tell_typing(None, false);
        if self.renderer.is_none() {
            let gpu = GpuContext::new(self.instance.clone(), Some(&surface))?;
            let mut renderer = Renderer::new(gpu, self.config.canvas, self.config.budget);
            if self.config.bench.is_some() {
                fill_test_layers(&mut renderer, self.config.bench_layers)
                    .map_err(|e| e.to_string())?;
            }
            self.renderer = Some(renderer);
            self.restore_session();
            if self.config.session.is_none() && self.config.bench.is_none() {
                self.ui.notify("Automatic saving is off in this window");
            }
            self.take_early();
        }
        let renderer = self.renderer.as_ref().expect("created above");
        let surface = WindowSurface::new(
            &renderer.gpu,
            surface,
            info.width,
            info.height,
            self.config.present,
            self.config.frame_latency,
        )?;
        self.active = Some(Active {
            surface,
            info,
            frames: 0,
        });
        self.surface_info_changed(info);
        Ok(())
    }

    fn destroy_surface(&mut self) -> u64 {
        let frames = self.active.take().map_or(0, |active| active.frames);
        self.pad.release();
        self.app.release_pointers();
        self.app.place();
        self.update_canvas(Duration::ZERO);
        if let Some(renderer) = &self.renderer {
            renderer.gpu.wait_idle();
        }
        self.pause_stats();
        frames
    }

    /// Drawing is on hold for reasons that say nothing about performance.
    fn pause_stats(&mut self) {
        self.stats.pause();
        if let Some(bench) = &mut self.bench {
            bench.paused.get_or_insert_with(Instant::now);
            if let Some(stats) = &mut bench.stats {
                stats.pause();
            }
        }
    }

    fn resize(&mut self, info: SurfaceInfo) {
        if let (Some(active), Some(renderer)) = (&mut self.active, &self.renderer) {
            active
                .surface
                .resize(&renderer.gpu, info.width, info.height);
            active.info = info;
            self.surface_info_changed(info);
        }
    }

    fn surface_info_changed(&mut self, info: SurfaceInfo) {
        self.app.set_viewport(
            Vec2::new(info.width as f32, info.height as f32),
            info.pixels_per_point,
        );
        self.stats = FrameStats::rolling(info.refresh_hz);
        self.ui_lost = true;
        self.dirty = true;
    }

    fn frame(&mut self) -> Result<(), String> {
        let (Some(active), Some(renderer)) = (&self.active, &self.renderer) else {
            return Ok(());
        };
        let frame = match active.surface.acquire(&renderer.gpu) {
            Acquired::Frame(frame) => frame,
            Acquired::Skip => {
                // Typically an occluded window.
                self.pause_stats();
                return self.hold_off(Duration::from_millis(16));
            }
            Acquired::Late => {
                self.unstick();
                self.pause_stats();
                return self.hold_off(self.stuck.pause());
            }
            Acquired::Lost => return Err("the window surface was lost".into()),
        };
        self.stuck.is_over();
        let started = Instant::now();

        // Acquiring blocks for most of a refresh, so read input after it to draw the newest
        // state. Anything that would invalidate `frame` has to wait until it is presented.
        let mut deferred = None;
        while let Ok(message) = self.receiver.try_recv() {
            match message {
                Message::Input(event) => self.input(event),
                other => {
                    deferred = Some(other);
                    break;
                }
            }
        }
        self.step_bench(started);
        // Everything drained so far is about to be drawn.
        self.dirty = false;
        let refresh = Duration::from_secs_f64(1.0 / self.stats.refresh_hz());
        let moving = self.app.is_drawing() && self.last_input.elapsed() < refresh * 2;
        self.predicting = moving;
        self.place_picture();
        self.run_ui();
        self.update_pad();
        let since = self.last_hold.replace(started).unwrap_or(started);
        let held = self.app.hold(started - since);
        self.update_canvas(if moving {
            // When this frame will be seen.
            refresh * self.config.frame_latency
        } else {
            Duration::ZERO
        });
        self.dirty |= held;
        // Saving would end a stroke, so that waits. The frame that ends it comes by here too.
        if !self.app.is_drawing() {
            for request in self.app.take_file_requests() {
                self.file_request(request);
            }
            self.leave_for_photoshop();
        }
        self.update_layer_pictures();
        self.draw(&frame);
        if let Some(renderer) = &self.renderer {
            renderer.gpu.queue.present(frame);
        }

        let cpu = started.elapsed();
        self.stats.record(started, cpu);
        if let Some(stats) = self.bench.as_mut().and_then(|b| b.stats.as_mut()) {
            stats.record(started, cpu);
        }
        if let Some(active) = &mut self.active {
            active.frames += 1;
        }
        self.finish_bench(started);
        self.record();
        self.update_overview();
        // Something in the interface is moving.
        self.dirty |= self.app.ui_shown() && self.ui.needs_run();
        self.dirty |= self.can_place_picture() || self.can_leave_for_photoshop();
        if self.saver.is_busy() && !self.app.is_drawing() {
            self.pump_saver();
        }
        match deferred {
            Some(message) => self.handle(message),
            None => Ok(()),
        }
    }

    /// Nothing can be shown right now. Don't spin; stay dirty and retry shortly.
    fn hold_off(&mut self, pause: Duration) -> Result<(), String> {
        let mut next = self.receiver.recv_timeout(pause).ok();
        // All of it, as another attempt can take a second, and the platform may be waiting
        // for an answer behind any number of pen samples.
        while let Some(message) = next {
            self.handle(message)?;
            next = self.receiver.try_recv().ok().filter(|_| self.running);
        }
        Ok(())
    }

    /// The screen did not take another picture. That should pass, but if it does not, the
    /// app would look frozen for ever.
    fn unstick(&mut self) {
        let (Some(active), Some(renderer)) = (&self.active, &self.renderer) else {
            return;
        };
        let gpu = &renderer.gpu;
        let remedy = self.stuck.missed(Instant::now(), gpu.is_busy());
        if remedy != Remedy::Wait {
            log::warn!("the screen takes no pictures, trying to {remedy:?} the surface");
        }
        let renew = match remedy {
            Remedy::Wait => false,
            Remedy::Configure => !active.surface.reconfigure(gpu),
            Remedy::Renew => true,
        };
        if renew {
            (self.config.on_request)(ShellRequest::RenewSurface);
        }
    }

    fn update_pad(&mut self) {
        if let Some(renderer) = &mut self.renderer {
            let shown = self.app.in_maker.then(|| self.ui.pad()).flatten();
            self.pad.place(shown);
            let clear = self.ui.maker.take_clear();
            self.pad.update(&self.app, renderer, clear);
        }
    }

    /// Bring the canvas up to date with the app, predicting the stroke `ahead`.
    fn update_canvas(&mut self, ahead: Duration) {
        let ops = self.app.take_ops();
        if self.app.mode() == ToolMode::Text {
            self.start_fonts();
        }
        let Some(renderer) = &mut self.renderer else {
            return;
        };
        let (gpu, canvas) = (&renderer.gpu, &mut renderer.canvas);
        // Undo, colours and layers all show in the interface.
        if ops.iter().any(|op| !matches!(op, CanvasOp::Dabs(_))) {
            self.ui.invalidate();
            self.dirty = true;
        }
        if ops.iter().any(|op| matches!(op, CanvasOp::Dabs(_))) {
            let pause = self
                .last_stroke
                .replace(Instant::now())
                .map(|t| t.elapsed());
            self.document.painted += pause.filter(|t| *t < LONGEST_THOUGHT).unwrap_or_default();
        }
        let mut warning = None;
        // There is no step for a text that could not be drawn.
        let mut unwritten = false;
        for op in ops {
            if !writing::leaves_texts_alone(&op) {
                self.writing.finish_redrawing(gpu, canvas, PATIENCE);
            }
            match op {
                CanvasOp::Undo if std::mem::take(&mut unwritten) => {}
                CanvasOp::Begin(paint) => canvas.begin_stroke(gpu, paint),
                CanvasOp::BeginSmear(smear) => canvas.begin_smear(gpu, smear),
                CanvasOp::BeginWarp(warp) => canvas.begin_warp(gpu, warp),
                CanvasOp::Dabs(dabs) => canvas.add_dabs(&dabs),
                CanvasOp::End => canvas.end_stroke(gpu),
                CanvasOp::Cancel => canvas.cancel_stroke(),
                CanvasOp::Undo => drop(canvas.undo(gpu)),
                CanvasOp::Redo => drop(canvas.redo(gpu)),
                CanvasOp::Pick(pos) => {
                    if let Some(color) = canvas.color_at(gpu, pos) {
                        self.app.set_rgb(color);
                    }
                }
                CanvasOp::Layer(op) => {
                    warning = change_layers(gpu, canvas, op).err().or(warning);
                }
                CanvasOp::Lift => {
                    let is_folder = canvas.layers().active().is_folder();
                    let lifted = canvas.begin_move(gpu).map_err(|e| match e {
                        LiftError::Empty if is_folder => "There is no paint to move in this folder",
                        LiftError::Empty => "There is no paint to move on this layer",
                        LiftError::TooLarge => "This is too large to be moved in one piece",
                    });
                    self.app.lifted(lifted);
                }
                CanvasOp::Place => canvas.end_move(gpu, true),
                CanvasOp::PutBack => canvas.end_move(gpu, false),
                CanvasOp::FrameSelection => {
                    self.app.frame(canvas.selection().map(|s| s.bounds()));
                }
                CanvasOp::Crop { origin, size } => {
                    warning = reshaped(canvas.crop(gpu, origin, size), canvas).or(warning);
                }
                CanvasOp::Resize(size) => {
                    warning = reshaped(canvas.resize(gpu, size), canvas).or(warning);
                }
                CanvasOp::Adjust => {
                    let ready = canvas.begin_adjust(gpu).map_err(|e| match e {
                        AdjustError::Empty if canvas.selection().is_some() => {
                            "There is no paint to adjust where you selected"
                        }
                        AdjustError::Empty => "There is no paint to adjust on this layer",
                        AdjustError::PoolFull => {
                            "Not enough graphics memory to adjust this. Merge or delete layers first"
                        }
                    });
                    self.app.adjust_ready(ready);
                }
                CanvasOp::EndAdjust(adjustment) => {
                    if let Some(adjustment) = adjustment {
                        canvas.set_adjust(adjustment, false);
                    }
                    canvas.end_adjust(gpu, adjustment.is_some());
                }
                CanvasOp::Gradient => {
                    let ready = canvas.begin_gradient(gpu).map_err(gradient_notice);
                    self.app.gradient_ready(ready);
                }
                CanvasOp::EndGradient(gradient) => {
                    let keep = gradient.is_some();
                    gradient.into_iter().for_each(|g| canvas.set_gradient(g));
                    canvas.end_gradient(gpu, keep);
                }
                CanvasOp::FindText(at) => {
                    let found = canvas.text_at(at);
                    let found = found.and_then(|id| text_of(canvas, id));
                    if found.is_none() && canvas.layers().layers().len() >= LayerStack::MAX_LAYERS {
                        warning = Some(TOO_MANY_LAYERS);
                    } else {
                        self.app.text_found(at, found);
                    }
                }
                CanvasOp::OpenText(id) => {
                    if let Some(found) = text_of(canvas, id) {
                        self.app.text_found(Vec2::ZERO, Some(found));
                    }
                }
                CanvasOp::EndText { layer, text } => {
                    let before = canvas.revision();
                    let ended = self.writing.end(gpu, canvas, layer, text);
                    unwritten = ended.is_err() && canvas.revision() == before;
                    warning = ended.err().or(warning);
                }
                op => warning = use_selection(gpu, canvas, op).err().or(warning),
            }
            // Before the next one puts it down.
            if let Some(change) = self.app.change() {
                canvas.set_move(change);
            }
            if let Some(adjusting) = self.app.adjusting() {
                canvas.set_adjust(adjusting.adjustment, false);
            }
            if let Some(gradient) = self.app.gradient_fill() {
                canvas.set_gradient(gradient);
            }
        }
        self.dirty |= self.writing.show_redrawn(gpu, canvas);
        // Undo can do that as well.
        if let Some(change) = canvas.take_reshaped() {
            self.app.reshaped(canvas.size(), change);
        }
        if let Some(change) = self.app.change() {
            canvas.set_move(change);
        }
        if let Some(adjusting) = self.app.adjusting() {
            // Without the button, nobody can let go of it.
            let original = adjusting.original && self.app.ui_shown();
            canvas.set_adjust(adjusting.adjustment, original);
        }
        if let Some(gradient) = self.app.gradient_fill() {
            canvas.set_gradient(gradient);
        }
        canvas.flush_move(gpu);
        if (self.app.moving().is_some() && !canvas.is_moving())
            || (self.app.adjusting().is_some() && !canvas.is_adjusting())
            || (self.app.gradient().is_some() && !canvas.is_filling())
        {
            // Saving, for example, puts it down.
            self.app.put_down();
            self.ui.invalidate();
            self.dirty = true;
        }
        if self.writing.is_over(&self.app, canvas) {
            // The same, but not without the last words.
            self.app.place();
            self.ui.invalidate();
            self.dirty = true;
        }
        self.writing.follow(&mut self.app, gpu, canvas);
        if !self.app.is_liquifying() {
            canvas.end_warp();
        }
        canvas.set_marks(gpu, &self.app.marks(), self.app.outline_width());
        canvas.set_tail(self.app.tail(ahead));
        canvas.flush_stroke(gpu);
        canvas.maintain(gpu);
        self.app.look_at_layers(canvas.layers());
        self.app.has_selection = canvas.selection().is_some();
        // Every frame may run out again, and a warning asks for another frame.
        if canvas.take_ran_out() && self.ui.notice_text() != Some(OUT_OF_MEMORY) {
            warning = Some(OUT_OF_MEMORY);
        }
        if canvas.take_stroke_cut() && self.ui.notice_text() != Some(STROKE_CUT) {
            warning.get_or_insert(STROKE_CUT);
        }
        if canvas.take_text_lost() {
            warning.get_or_insert(writing::TEXT_LOST);
        }
        let blurred = canvas.take_blurred_texts();
        self.sharpen_texts(blurred);
        warning.into_iter().for_each(|text| self.warn(text));
    }

    /// Show in the layers panel what is painted on each. Not during strokes, which would make
    /// them slower and the pictures out of date at once, and not while colours are adjusted,
    /// as only what is in view has them.
    fn update_layer_pictures(&mut self) {
        let wanted = self.app.ui_shown() && self.ui.layer_pictures.are_wanted();
        let busy = self.is_layer_busy();
        self.pictures_wait = wanted && busy;
        if let Some(renderer) = &mut self.renderer
            && self.app.ui_shown()
            && !busy
        {
            self.dirty |= self.ui.update_layer_pictures(renderer);
        }
    }

    fn is_layer_busy(&self) -> bool {
        let app = &self.app;
        app.is_drawing() || app.adjusting().is_some() || app.gradient().is_some()
    }

    /// Tell the user something that should not be missed, even if the interface is hidden.
    fn warn(&mut self, text: impl Into<String>) {
        self.app.show_ui = true;
        self.ui.notify(text);
        self.dirty |= self.active.is_some();
    }

    /// Let the interface react to input, and redraw it if anything in it changed.
    fn run_ui(&mut self) {
        if let Some(notice) = self.app.take_notice() {
            self.warn(notice);
        }
        if !self.app.ui_shown() {
            self.ui_lost = true;
            self.stats_stale = false;
            return;
        }
        let (Some(active), Some(renderer)) = (&self.active, &mut self.renderer) else {
            return;
        };
        let show_stats = self.app.show_stats;
        let due = |t: Option<Instant>| t.is_none_or(|t| t.elapsed() >= STATS_INTERVAL);
        let stats_due = show_stats && due(self.stats_drawn);
        self.stats_stale = show_stats && !stats_due;
        if !(self.ui_lost || stats_due || self.ui.needs_run()) {
            return;
        }
        if let Some(own) = self.gallery.as_mut().and_then(|g| g.take_found_plans()) {
            self.ui.new_canvas.set_own(own);
        }
        let memory = renderer.canvas.memory_use();
        let (gpu, present_mode) = (
            renderer.gpu.describe(),
            format!("{:?}", active.surface.present_mode()),
        );
        let info = UiInfo {
            layers: renderer.canvas.layers(),
            // Putting back what is being moved counts too.
            undo_steps: memory.undo_steps,
            redo_steps: memory.redo_steps,
            document: &self.document.name(),
            gallery: self.gallery.as_ref().map(|gallery| GalleryInfo {
                artworks: &gallery.artworks,
                folders: &gallery.folders,
                kept: self
                    .document
                    .path
                    .as_ref()
                    .is_none_or(|path| gallery.contains(path)),
                open: self.document.path.as_deref(),
            }),
            unsaved: self.document.saved != Some(renderer.canvas.revision()),
            stats: show_stats.then(|| StatsInfo {
                gpu: &gpu,
                present_mode: &present_mode,
                refresh_hz: active.info.refresh_hz,
                memory,
                summary: self.stats.summary(),
            }),
        };
        let pixels_per_point = active.info.pixels_per_point;
        let covered = |app: &App| app.in_gallery || app.in_maker;
        let was_covered = covered(&self.app);
        let frame = self.ui.run(&mut self.app, &info, pixels_per_point);
        if was_covered && !covered(&self.app) {
            self.arrived = Some(Instant::now());
        }
        renderer.update_ui(active.surface.size(), frame);
        for (id, brush) in self.ui.take_wanted_strokes() {
            let gpu = &renderer.gpu;
            let previews = (self.previews).get_or_insert_with(|| BrushPreviews::new(gpu));
            if let Some(picture) = previews.draw(gpu, &brush) {
                self.ui.show_stroke(id, brush, &picture);
            }
        }
        self.tell_typing(self.ui.text_field(), self.ui.writes_lines());
        self.serve_fonts();
        if let Some(gallery) = &mut self.gallery {
            for key in self.ui.gallery.take_wanted() {
                gallery.ask_for(key);
            }
            if let Some(canvases) = self.ui.new_canvas.take_changes() {
                gallery.set_canvases(canvases);
            }
            if let Some(tablet) = self.ui.take_tablet_changes() {
                gallery.set_tablet(tablet);
            }
            // Not for every step of a slider.
            if !self.ui.is_holding() && self.app.stabilizer != self.stabilizer {
                self.stabilizer = self.app.stabilizer;
                gallery.set_stabilizer(self.stabilizer);
            }
            gallery.set_records(self.app.record_timelapse);
        }
        self.ui_lost = false;
        if show_stats {
            self.stats_drawn = Some(Instant::now());
            self.stats_stale = false;
        }
        self.keep_reference();
    }

    /// Tell the platform where something can be typed, and whether that can have several lines.
    fn tell_typing(&mut self, typing: Option<[f32; 4]>, lines: bool) {
        if self.typing == typing {
            return;
        }
        // Android may have made a new window since the last field, which knows nothing of it.
        let is_new = self.typing.is_none();
        self.typing = typing;
        if typing.is_some() && (is_new || self.writes_lines != lines) {
            self.writes_lines = lines;
            (self.config.on_request)(ShellRequest::KeyboardLines(lines));
        }
        (self.config.on_request)(ShellRequest::Keyboard(typing));
    }

    fn draw(&mut self, frame: &wgpu::SurfaceTexture) {
        let (Some(active), Some(renderer)) = (&self.active, &mut self.renderer) else {
            return;
        };
        let size = active.surface.size();
        let target = frame.texture.create_view(&Default::default());
        renderer.render(
            &target,
            active.surface.format(),
            size,
            &self.app.view,
            self.app.ui_shown(),
        );
    }

    /// The second half of a double click that opened an artwork is no brush stroke.
    fn is_too_early(&mut self, event: &InputEvent) -> bool {
        let InputEvent::Pointer(sample) = event else {
            return false;
        };
        if sample.phase == Phase::Down {
            let early = self.arrived.is_some_and(|t| t.elapsed() < DOUBLE_CLICK);
            // Also forgets an earlier press that never ended.
            if early || self.too_early == Some(sample.pointer_id) {
                self.too_early = early.then_some(sample.pointer_id);
            }
            return early;
        }
        let early = self.too_early == Some(sample.pointer_id);
        if early && matches!(sample.phase, Phase::Up | Phase::Cancel) {
            self.too_early = None;
        }
        early
    }

    fn leave_gallery(&mut self) {
        if std::mem::take(&mut self.app.in_gallery) {
            self.arrived = Some(Instant::now());
        }
    }

    /// Whether the canvas still is what the user wants to see when opening `path`.
    fn is_open(&self, path: &Path) -> bool {
        self.is_kept()
            && self.document.path.as_deref() == Some(path)
            && (self.is_unsaved() || self.saver.is_saving(path) || !self.document.was_replaced())
    }

    fn file_request(&mut self, request: FileRequest) {
        let had_selection = self.app.has_selection;
        if request == FileRequest::ChooseFonts {
            // For the text that is being written.
            self.choose_fonts();
            return;
        }
        // What is being moved belongs to the document where it is now.
        self.app.place();
        self.app.leave_crop();
        self.update_canvas(Duration::ZERO);
        self.finish_redrawing(PATIENCE);
        self.after_save = None;
        let name = self.document.name();
        match request {
            FileRequest::Leave(Leave::Open(path)) if self.is_open(&path) => {
                // It never left. Unless the file did, and then it is needed again.
                if !self.saver.is_saving(&path) && self.document.was_touched() {
                    (self.document.saved, self.document.stamp) = (None, None);
                }
                self.leave_gallery();
            }
            FileRequest::Leave(leave) => {
                if self.is_unsaved() && self.is_kept() {
                    self.save_kept();
                    self.after_save = Some(leave);
                } else if self.is_unsaved() {
                    self.app.show_ui = true;
                    self.ui.ask_before(leave);
                } else {
                    self.leave(leave);
                }
            }
            FileRequest::ChooseFile => (self.config.on_request)(ShellRequest::ChooseFileToOpen),
            FileRequest::Discard(leave) => self.leave(leave),
            FileRequest::SaveThen(leave) => {
                self.file_request(FileRequest::Save);
                self.after_save = Some(leave);
            }
            FileRequest::Save if self.is_kept() => {
                self.announce = true;
                self.save_kept();
            }
            FileRequest::Save => match self.document.path.clone() {
                Some(path) if !self.saver.is_saving(&path) && self.document.was_replaced() => {
                    self.warn(format!("{name} was changed by another program"));
                    self.file_request(FileRequest::SaveAs);
                }
                Some(path) => self.save(Target::Document(path)),
                None => self.file_request(FileRequest::SaveAs),
            },
            FileRequest::SaveAs if self.config.outbox.is_some() => {
                if let Some(path) = self.outgoing(&name, document_io::EXTENSION) {
                    self.save(Target::Copy(path));
                }
            }
            FileRequest::SaveAs => (self.config.on_request)(ShellRequest::ChooseFileToSave(name)),
            FileRequest::Export if self.config.outbox.is_some() => {
                if let Some(path) = self.outgoing(&name, "png") {
                    self.export(path);
                }
            }
            FileRequest::Export => (self.config.on_request)(ShellRequest::ChooseFileToExport(name)),
            FileRequest::ExportPhotoshop if self.config.outbox.is_some() => {
                if let Some(path) = self.outgoing(&name, "psd") {
                    self.export_photoshop(path);
                }
            }
            FileRequest::ExportPhotoshop => {
                (self.config.on_request)(ShellRequest::ChooseFileToExportPhotoshop(name));
            }
            FileRequest::ShowTimelapse => {
                if let Ok(film) = self.whole_film().recv() {
                    self.ui.open_film(film);
                }
            }
            FileRequest::SaveVideo(length) => {
                self.video_length = length;
                if self.config.outbox.is_none() {
                    (self.config.on_request)(ShellRequest::ChooseFileToSaveVideo(name));
                } else if let Some(path) = self.outgoing(&name, "mp4") {
                    self.make_video(path);
                }
            }
            FileRequest::StopVideo => self.stop_video(),
            FileRequest::ForgetTimelapse => {
                self.start_film(None);
                // The file still has it.
                self.document.saved = None;
                self.session_revision = u64::MAX;
                self.ui.film.close();
                self.ui.notify("The timelapse starts from here now");
            }
            FileRequest::ShowGallery => self.show_gallery(),
            FileRequest::ShowBrushes => {
                self.show_gallery();
                self.ui.gallery.show_brushes();
            }
            FileRequest::Keep => self.keep_document(),
            FileRequest::Gallery(op) => self.change_gallery(&op),
            FileRequest::ShowFile(path) => {
                (self.config.on_request)(ShellRequest::ShowFile(path));
            }
            FileRequest::Import => (self.config.on_request)(ShellRequest::ChooseFilesToImport),
            FileRequest::ImportCodes => {
                (self.config.on_request)(ShellRequest::ChoosePicturesWithCodes);
            }
            FileRequest::ExportBrush => {
                let name = file_name(&self.app.shelf.brush().name);
                if self.config.outbox.is_some() {
                    if let Some(path) = self.outgoing(&name, brush_io::EXTENSION) {
                        self.export_brush(path);
                    }
                    return;
                }
                (self.config.on_request)(ShellRequest::ChooseFileToExportBrush(name));
            }
            FileRequest::ChooseTip => {
                self.tip_for = Some((self.app.shelf.id(), Part::Tip));
                (self.config.on_request)(ShellRequest::ChooseTip);
            }
            FileRequest::ChoosePaper => {
                self.tip_for = Some((self.app.shelf.id(), Part::Paper));
                (self.config.on_request)(ShellRequest::ChooseTip);
            }
            FileRequest::TipFromCanvas => match self.tip_from_canvas() {
                Ok(tip) => {
                    self.app.shelf.set_tip(self.app.shelf.id(), Arc::new(tip));
                    self.ui.notify("This is what the tip looks like now");
                }
                Err(e) => self.warn(e),
            },
            FileRequest::AddPicture => {
                if self.has_room_for_layer() {
                    (self.config.on_request)(ShellRequest::ChoosePicture);
                }
            }
            // It would be the whole layer now.
            FileRequest::Copy(crate::Copying::Layer | crate::Copying::Cut)
                if had_selection && !self.app.has_selection =>
            {
                self.warn("What you moved is put down now. Select it again to copy it");
            }
            FileRequest::Copy(what) => self.copy(what),
            FileRequest::Paste => self.paste(),
            FileRequest::Share => {
                if let Some(path) = self.outgoing(&name, "png") {
                    self.share(path);
                }
            }
            FileRequest::ChooseReference => {
                (self.config.on_request)(ShellRequest::ChooseReference);
            }
            FileRequest::ShowOverview => self.show_overview(),
            FileRequest::ChooseFonts => unreachable!("handled above"),
        }
        self.dirty = true;
    }

    /// The platform's answer to a request, or something it wants by itself.
    fn file_command(&mut self, command: FileCommand) {
        if command == FileCommand::Back
            && self.config.interface == Interface::Tablet
            && self.app.is_drawing()
        {
            return;
        }
        // These come by themselves, maybe in the middle of a stroke.
        let command = match command {
            FileCommand::Copied(result) => return self.copied(result),
            FileCommand::Pasted(result) => return self.pasted(result),
            command => command,
        };
        if command != FileCommand::Back && !self.is_about_fonts(&command) {
            self.app.place();
        }
        // Whatever is still on its way to the canvas belongs to the document.
        if self.app.is_drawing() {
            self.app.release_pointers();
        }
        self.update_canvas(Duration::ZERO);
        // Neither of these needs them.
        if !matches!(command, FileCommand::Back | FileCommand::Cancelled) {
            self.finish_redrawing(PATIENCE);
        }
        match command {
            FileCommand::Open(path) if is_photoshop(&path) => self.open_photoshop(path),
            FileCommand::Open(path) => self.file_request(FileRequest::Leave(Leave::Open(path))),
            FileCommand::SaveAs(path) if self.is_kept() => {
                if self.document.path.as_ref() == Some(&path) {
                    self.save_kept();
                } else {
                    self.save(Target::Copy(path));
                }
            }
            FileCommand::SaveAs(path) => self.save(Target::Document(path)),
            FileCommand::Export(path) => self.export(path),
            FileCommand::ExportPhotoshop(path) => self.export_photoshop(path),
            FileCommand::SaveVideo(path) => self.make_video(path),
            FileCommand::Import(mut paths) => {
                if let Some(index) = paths.iter().position(|path| is_photoshop(path)) {
                    self.open_photoshop(paths.swap_remove(index));
                    let count = paths.len();
                    // Their pictures are no brushes.
                    paths.retain(|path| !is_photoshop(path));
                    if paths.len() < count {
                        (self.ui).notify("Photoshop files can only be opened one at a time");
                    }
                }
                let fonts: Vec<_> = paths.extract_if(.., |p| is_font(p)).collect();
                if !fonts.is_empty() {
                    self.import_fonts(fonts);
                }
                if !paths.is_empty() {
                    self.import(&paths, import);
                }
            }
            FileCommand::ImportCodes(paths) => self.import(&paths, import::import_codes),
            FileCommand::Dropped(paths) => {
                let is_artwork = |path: &PathBuf| {
                    let extension = path.extension();
                    extension.is_some_and(|e| e == document_io::EXTENSION) || is_photoshop(path)
                };
                let (artworks, mut others): (Vec<_>, Vec<_>) =
                    paths.into_iter().partition(is_artwork);
                if artworks.is_empty() && self.canvas_shown() {
                    let pictures: Vec<_> =
                        others.extract_if(.., |p| photo::is_picture(p)).collect();
                    let more = pictures.len() > 1;
                    if let Some(path) = pictures.into_iter().next() {
                        self.add_picture(Source::File(path));
                    }
                    if more && self.adding.is_some() {
                        self.ui.notify("Pictures can only be added one at a time");
                    }
                }
                match artworks.into_iter().next() {
                    Some(path) if is_photoshop(&path) => self.open_photoshop(path),
                    Some(path) => self.file_request(FileRequest::Leave(Leave::Open(path))),
                    None => {}
                }
                let fonts: Vec<_> = others.extract_if(.., |p| is_font(p)).collect();
                if !fonts.is_empty() {
                    self.import_fonts(fonts);
                }
                // All at once, so that there is one message about all of them.
                if !others.is_empty() {
                    self.import(&others, import);
                }
            }
            FileCommand::ExportBrush(path) => self.export_brush(path),
            FileCommand::SetTip(path) => self.set_tip(&path),
            FileCommand::AddPicture(path) => self.add_picture(Source::File(path)),
            FileCommand::SetReference(path) => self.choose_reference(path),
            FileCommand::Shared(path) if is_photoshop(&path) => self.open_photoshop(path),
            FileCommand::ImportFonts(paths) => self.import_fonts(paths),
            FileCommand::Shared(path) => self.shared(path),
            FileCommand::Copied(_) | FileCommand::Pasted(_) => unreachable!("handled above"),
            FileCommand::Quit => self.file_request(FileRequest::Leave(Leave::Quit)),
            FileCommand::Back => {
                let resting = self
                    .last_pen_at
                    .is_some_and(|t| t.elapsed() < BACK_PEN_GUARD);
                if self.app.answer_text(TextAnswer::Cancel) {
                    self.ui.invalidate();
                } else if !self.ui.go_back() {
                    if self.app.is_moving_guide() {
                        if !resting || self.config.interface == Interface::Desktop {
                            self.app.leave_guide(true);
                            self.ui.invalidate();
                        }
                    } else if self.app.crop().is_some() {
                        if !resting || self.config.interface == Interface::Desktop {
                            self.app.leave_crop();
                            self.ui.invalidate();
                        }
                    } else if self.app.texting().is_some() {
                        self.app.place();
                        self.ui.invalidate();
                    } else if self.app.in_gallery || self.gallery.is_none() {
                        (self.config.on_request)(ShellRequest::Quit);
                    } else if self.config.interface == Interface::Tablet {
                        if resting {
                            return;
                        }
                        if self.back_asked.is_some_and(|t| t.elapsed() < BACK_CONFIRM) {
                            self.back_asked = None;
                            self.ui.clear_notice();
                            self.file_request(FileRequest::ShowGallery);
                        } else {
                            self.back_asked = Some(Instant::now());
                            self.ui.notify("Go back once more for the gallery");
                        }
                    } else {
                        self.file_request(FileRequest::ShowGallery);
                    }
                }
            }
            FileCommand::Cancelled => {
                self.after_save = None;
                self.go_on_writing();
            }
        }
        self.dirty = true;
    }

    /// A place in the outbox.
    fn outgoing(&mut self, name: &str, extension: &str) -> Option<PathBuf> {
        let folder = self.config.outbox.clone()?;
        if let Err(e) = std::fs::create_dir_all(&folder) {
            self.warn(format!("Could not save {name}: {e}"));
            return None;
        }
        Some(folder.join(format!("{name}.{extension}")))
    }

    /// Tell the user about a finished file, or let them decide what happens to it.
    fn written(&mut self, path: PathBuf, what: &str) {
        if self
            .config
            .outbox
            .as_ref()
            .is_some_and(|f| path.starts_with(f))
        {
            (self.config.on_request)(ShellRequest::HandOver(path));
        } else {
            self.ui.notify(format!("{what} {}", path.display()));
        }
    }

    /// Take the next picture for the timelapse, if there is something new to see.
    fn record(&mut self) {
        if !self.app.record_timelapse {
            self.timelapse.pending = None;
        }
        let can_record = self.can_record();
        if let Some(renderer) = self.renderer.as_mut().filter(|_| can_record) {
            self.timelapse.update(renderer, false);
        }
    }

    fn can_record(&self) -> bool {
        self.app.record_timelapse
            && self.bench.is_none()
            && !self.app.is_drawing()
            && !self.app.is_undecided()
    }

    /// The timelapse up to what can be seen now.
    fn whole_film(&mut self) -> Receiver<Film> {
        if let Some(renderer) = &mut self.renderer
            && self.app.record_timelapse
            && self.bench.is_none()
        {
            self.timelapse.update(renderer, true);
        }
        self.timelapse.recorder.copy()
    }

    /// For another document, with what was recorded of it so far.
    fn start_film(&mut self, path: Option<&Path>) {
        let Some(renderer) = &self.renderer else {
            return;
        };
        let size = renderer.canvas.size();
        let film = path.and_then(|path| match document_io::read_timelapse(path) {
            Ok(bytes) => Film::read(&bytes?),
            Err(e) => {
                log::error!("could not read the timelapse: {e}");
                None
            }
        });
        let film = film.unwrap_or_else(|| Film::new(size));
        self.timelapse = Timelapse::new(film, renderer.canvas.revision());
    }

    fn make_video(&mut self, path: PathBuf) {
        if self.video.is_some() {
            self.warn("One video is still being made");
            return;
        }
        let Some(maker) = self.config.video.clone() else {
            self.warn("This device cannot make videos");
            return;
        };
        let film = self.whole_film();
        let (sender, length) = (self.sender.clone(), self.video_length);
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let make = move || {
            let mut told = 0;
            let progress = |share: f32| {
                let percent = (share * 100.0) as u32;
                if percent != told {
                    told = percent;
                    let _ = sender.send(Message::VideoProgress(share));
                }
            };
            let film = film.recv().map_err(|e| e.to_string());
            let result = film.and_then(|film| {
                video::make(&film, length, path.clone(), &maker, &stopped, progress)
            });
            let _ = sender.send(Message::VideoDone(path, result, stopped));
        };
        match std::thread::Builder::new().name("video".into()).spawn(make) {
            Ok(thread) => {
                self.video = Some(VideoJob { thread, stop });
                self.ui.film.making = Some(0.0);
            }
            Err(e) => self.warn(format!("Could not make a video: {e}")),
        }
    }

    fn video_done(&mut self, path: PathBuf, result: Result<(), String>) {
        self.video = None;
        self.ui.film.making = None;
        match result {
            Ok(()) => self.written(path, "Saved"),
            Err(e) => self.warn(format!("Could not make the video: {e}")),
        }
        self.ui.invalidate();
        self.dirty |= self.active.is_some();
    }

    fn stop_video(&mut self) {
        if let Some(job) = self.video.take() {
            job.stop.store(true, Ordering::Relaxed);
            if job.thread.join().is_err() {
                log::error!("the video thread panicked");
            }
            self.ui.film.making = None;
            self.ui.invalidate();
        }
    }

    fn export(&mut self, path: PathBuf) {
        if let Some(renderer) = &mut self.renderer
            && self.saver.export(renderer, path).is_err()
        {
            // Says the same, but not what it was for.
            renderer.canvas.take_ran_out();
            self.warn("Not enough graphics memory to export. Merge or delete layers first");
        }
    }

    fn export_brush(&mut self, path: PathBuf) {
        let saved = brush_io::write_brushes([self.app.shelf.brush()])
            .and_then(|bytes| Ok(std::fs::write(&path, bytes)?));
        match saved {
            Ok(()) => self.written(path, "Exported"),
            Err(e) => self.warn(format!("Could not save {}: {e}", path.display())),
        }
    }

    fn open_shelf(&mut self) {
        let Some(folder) = &self.config.brushes else {
            return;
        };
        match ShelfKeeper::open(folder) {
            Ok((keeper, shelf, problems)) => {
                self.app.shelf = shelf;
                self.shelf_keeper = self.config.session.is_some().then_some(keeper);
                for problem in &problems {
                    log::error!("a brush or palette could not be read: {problem}");
                }
                if !problems.is_empty() {
                    let count = problems.len();
                    self.ui
                        .notify(format!("{count} brush files could not be read"));
                }
            }
            Err(e) => {
                log::error!("could not open {}: {e}", folder.display());
                self.ui.notify(format!("Brushes will not be saved: {e}"));
            }
        }
    }

    fn keep_shelf(&mut self) {
        let Some(keeper) = &mut self.shelf_keeper else {
            return;
        };
        keeper.sync(&self.app.shelf);
        if let Some(e) = keeper.failure() {
            self.warn(format!("Could not save the brushes: {e}"));
        }
    }

    fn import(
        &mut self,
        paths: &[PathBuf],
        mut read: impl FnMut(&Path) -> Result<Imported, String>,
    ) {
        // Each set with its name. Brushes that came alone are together.
        let (mut sets, mut single) = (Vec::new(), Vec::new());
        let (mut palettes, mut failed) = (Vec::new(), None);
        let (mut unreadable, mut damaged, mut simplified) = (0, 0, 0);
        for path in paths {
            match read(path) {
                Ok(imported) => {
                    unreadable += imported.unreadable;
                    damaged += imported.damaged;
                    simplified += imported.simplified;
                    if imported.brushes.len() > 1 {
                        let name = path.file_stem().unwrap_or_default();
                        sets.push((name.to_string_lossy().into_owned(), imported.brushes));
                    } else {
                        single.extend(imported.brushes);
                    }
                    palettes.extend(imported.palettes);
                }
                Err(e) => {
                    log::error!("could not import {}: {e}", path.display());
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    failed = Some(format!("{name}: {e}"));
                }
            }
        }
        let all = sets.iter().flat_map(|(_, set)| set).chain(&single);
        let missing = all.filter(|b| b.missing_tip.is_some()).count();
        let mut brushes = 0;
        if single.len() > 1 {
            sets.push(("Imported brushes".into(), single));
        } else {
            brushes += self.app.shelf.add(single);
        }
        let mut first = (brushes > 0).then(|| self.app.shelf.id());
        for (name, set) in sets {
            let count = self.app.shelf.add_to_folder(set, &name);
            if count > 0 {
                first.get_or_insert(self.app.shelf.id());
            }
            brushes += count;
        }
        if let Some(first) = first {
            self.app.shelf.choose_id(first);
        }
        let palettes = self.app.shelf.add_palettes(palettes);
        if brushes > 0 {
            self.app.set_mode(ToolMode::Paint);
            if self.app.in_gallery {
                self.ui.gallery.show_brushes();
            }
        }
        let count = |n: usize, one: &str, more: &str| match n {
            1 => format!("1 {one}"),
            _ => format!("{n} {more}"),
        };
        let new_brushes = count(brushes, "brush", "brushes");
        let new_palettes = count(palettes, "palette", "palettes");
        let mut parts = Vec::new();
        if brushes > 0 && palettes > 0 {
            parts.push(format!("Imported {new_brushes} and {new_palettes}"));
        } else if brushes > 0 {
            parts.push(format!("Imported {new_brushes}"));
        } else if palettes > 0 {
            parts.push(format!("Imported {new_palettes}"));
        } else if failed.is_none() {
            parts.push("You have all of this already".into());
        }
        if missing > 0 && brushes > 0 {
            parts.push(match missing {
                1 => "The picture of the tip is not included, so you have to add it".into(),
                _ => format!("{missing} come without the picture of their tip, so add it to them"),
            });
        }
        if simplified > 0 && brushes > 0 {
            parts.push(match simplified {
                1 => "1 uses effects that iCreate does not have, so it looks simpler".into(),
                _ => format!(
                    "{simplified} use effects that iCreate does not have, so they look simpler"
                ),
            });
        }
        if damaged > 0 {
            parts.push(format!(
                "{} could not be read",
                count(damaged, "brush", "brushes")
            ));
        }
        if unreadable > 0 {
            parts.push(format!(
                "{} could not be read",
                count(unreadable, "QR code", "QR codes")
            ));
        }
        parts.extend(failed);
        self.warn(parts.join(". "));
    }

    fn set_tip(&mut self, path: &Path) {
        let Some((id, part)) = self.tip_for.take() else {
            return;
        };
        let picture = import::read(path).and_then(|bytes| match part {
            Part::Tip => import::tip(&bytes),
            Part::Paper => import::paper(&bytes),
        });
        match (picture, part) {
            (Ok(tip), Part::Tip) => {
                let count = self.app.shelf.set_tip(id, Arc::new(tip));
                if count > 1 {
                    self.ui.notify(format!("{count} brushes use this tip"));
                }
            }
            (Ok(paper), Part::Paper) => self.app.shelf.set_paper(id, Arc::new(paper)),
            (Err(e), _) => self.warn(format!("Could not use {}: {e}", path.display())),
        }
    }

    /// Whether the canvas is in front, for something to be put on it.
    fn canvas_shown(&self) -> bool {
        self.renderer.is_some() && !self.app.in_gallery && !self.app.in_maker
    }

    /// Says so if not.
    fn has_room_for_layer(&mut self) -> bool {
        let layers = self.renderer.as_ref().map(|r| r.canvas.layers().layers());
        let has_room = layers.is_none_or(|layers| layers.len() < LayerStack::MAX_LAYERS);
        if !has_room {
            self.warn(TOO_MANY_LAYERS);
        }
        has_room
    }

    /// Start reading a picture. It gets its layer in [`place_picture`](Self::place_picture).
    fn add_picture(&mut self, source: Source) {
        if !self.canvas_shown() {
            // On Android the app may have ended while the picture was chosen.
            self.warn("Open an artwork first, then add the picture to it");
            return;
        }
        self.read_picture(source);
    }

    fn read_picture(&mut self, source: Source) {
        // In the gallery, it gets another canvas.
        if !self.app.in_gallery && !self.has_room_for_layer() {
            return;
        }
        let Some(renderer) = &self.renderer else {
            return;
        };
        let sender = self.sender.clone();
        let done = move |result, stop| drop(sender.send(Message::PictureLoaded(result, stop)));
        match Adding::start(renderer.gpu.clone(), source, done) {
            Ok(adding) => {
                self.adding = Some(adding);
                self.ui.notify_long(READING);
            }
            Err(e) => self.warn(format!("Could not add the picture: {e}")),
        }
    }

    fn picture_loaded(&mut self, result: Result<Found, String>, stop: &Arc<AtomicBool>) {
        // Those that were given up are of no interest any more.
        let Some(adding) = self.adding.as_mut().filter(|a| a.is(stop)) else {
            return;
        };
        if self.ui.notice_text() == Some(READING) {
            self.ui.clear_notice();
        }
        match result {
            Ok(Found::Picture(picture)) => {
                adding.loaded = Some(picture);
                self.dirty |= self.active.is_some();
                self.makes_canvas();
            }
            Ok(Found::Codes(codes)) => {
                let file = PathBuf::from(&adding.file);
                self.adding = None;
                let mut codes = Some(codes);
                self.import(&[file], |_| Ok(codes.take().unwrap_or_default()));
                self.ui.invalidate();
            }
            Err(e) => {
                let text = format!("Could not add {}: {e}", adding.file);
                self.adding = None;
                self.warn(text);
            }
        }
    }

    /// It was meant for the canvas that was shown so far.
    fn give_up_picture(&mut self) {
        if self.adding.take().is_some() && self.ui.notice_text() == Some(READING) {
            self.ui.clear_notice();
        }
    }

    /// Not in the middle of a stroke, or behind something else.
    fn can_place_picture(&self) -> bool {
        let loaded = self.adding.as_ref().is_some_and(|a| a.loaded.is_some());
        loaded && !self.app.is_drawing() && self.canvas_shown() && !self.ui.has_window()
    }

    /// Put a picture that is loaded on a new layer, and let the user move it.
    fn place_picture(&mut self) {
        if !self.can_place_picture() {
            return;
        }
        // What was being moved stays where it is.
        self.app.place();
        self.update_canvas(Duration::ZERO);
        self.finish_redrawing(PATIENCE);
        let adding = self.adding.take();
        let (Some(renderer), Some(adding)) = (&mut self.renderer, adding) else {
            return;
        };
        let Some(Loaded {
            picture,
            reduced,
            place,
        }) = &adding.loaded
        else {
            return;
        };
        let (width, height) = picture.size();
        let canvas = &mut renderer.canvas;
        let size = Vec2::new(width as f32, height as f32);
        let end = glam::ivec2(canvas.size().width as i32, canvas.size().height as i32);
        // Where it was copied, if all of it is on this canvas there.
        let place = place.filter(|at| {
            let last = at.saturating_add(glam::ivec2(width as i32, height as i32));
            *reduced == 1.0 && at.min_element() >= 0 && last.cmple(end).all()
        });
        let start = match place {
            Some(corner) => Placement::at(size, corner),
            None => Placement::fitted(size, *reduced, canvas.size()),
        };
        let added = canvas.begin_picture(&renderer.gpu, picture, &adding.name, start.change());
        match added {
            Ok(()) => {
                self.app.place_picture(start);
                let layers = canvas.layers();
                if !layers.is_shown(layers.active().id) {
                    self.warn("The picture is in a hidden folder. Show the folder to see it");
                }
            }
            Err(PictureError::TooManyLayers) => self.warn(TOO_MANY_LAYERS),
            Err(PictureError::OutOfMemory) => {
                // Says the same, but not what it was for.
                renderer.canvas.take_ran_out();
                self.warn(
                    "Not enough graphics memory for this picture. Merge or delete layers first",
                );
            }
        }
        self.ui.invalidate();
        self.dirty = true;
    }

    /// From what is selected, or from everything.
    fn tip_from_canvas(&mut self) -> Result<TipImage, String> {
        let renderer = self.renderer.as_mut().ok_or("There is no canvas yet")?;
        let canvas = &mut renderer.canvas;
        let pixels = canvas.flat_pixels(&renderer.gpu);
        let mut pixels = pixels.map_err(|_| "Out of graphics memory")?;
        let (width, height) = (canvas.size().width, canvas.size().height);
        if let Some(selection) = canvas.selection() {
            let background = canvas.layers().background;
            let mut empty = [0; 4];
            if background.visible {
                let [r, g, b] = background.color.map(|v| (v * 255.0).round() as u8);
                empty = [r, g, b, 255];
            }
            let places = (0..height).flat_map(|y| (0..width).map(move |x| (x, y)));
            for ((x, y), pixel) in places.zip(pixels.as_chunks_mut::<4>().0) {
                let inside = selection.at(x, y) as u32;
                for (v, e) in pixel.iter_mut().zip(empty) {
                    *v = ((*v as u32 * inside + e as u32 * (255 - inside)) / 255) as u8;
                }
            }
        }
        brush_io::tip_from_pixels(width as usize, height as usize, pixels).map_err(|e| match e {
            brush_io::Error::Blank => "Paint the shape of the tip on the canvas first".into(),
            brush_io::Error::TooLarge => "The canvas is too large for that".into(),
            e => e.to_string(),
        })
    }

    fn is_unsaved(&self) -> bool {
        let painted = self
            .renderer
            .as_ref()
            .is_some_and(|r| self.document.saved != Some(r.canvas.revision()));
        painted || self.has_new_guides()
    }

    /// Whether the guides are not in the file. Only matters where that is kept up to date
    /// without asking, and never makes a file for a canvas that has none.
    fn has_new_guides(&self) -> bool {
        self.document.stamp.is_some()
            && self.saved_guides.as_ref() != Some(&self.app.guides)
            && self.is_kept()
    }

    /// For [`Meta::note`](document_io::Meta::note), if there is anything to say.
    fn note(&mut self, target: &Target, revision: u64) -> Option<String> {
        let note = match target {
            Target::Session(_) => Some(self.document.to_note(revision)),
            _ => None,
        };
        let guides = self.app.guides;
        if matches!(target, Target::Document(_)) {
            self.saved_guides = Some(guides);
        }
        if guides == Guides::new(self.app.canvas) {
            return note;
        }
        Some(guides.add_to_note(&note.unwrap_or_default()))
    }

    /// Those of the document that was just loaded, if it has any.
    fn load_guides(&mut self, note: &str) {
        if let Some(guides) = Guides::from_note(note) {
            self.app.guides = guides;
        }
        self.saved_guides = Some(self.app.guides);
    }

    /// Put the current document away, with everything that was not saved.
    fn leave(&mut self, leave: Leave) {
        if leave == Leave::Quit {
            (self.config.on_request)(ShellRequest::Quit);
            return;
        }
        // What is still being saved belongs to the old canvas.
        self.finish_jobs();
        let arriving = self.take_arriving(&leave);
        let Some(renderer) = &mut self.renderer else {
            return;
        };
        let mut note = String::new();
        let mut told = None;
        match leave {
            Leave::New(new) => {
                renderer.canvas = GpuCanvas::new(&renderer.gpu, new.size, self.config.budget);
                let mut layers = LayerStack::default();
                layers.background = new.background;
                renderer.canvas.load_layers(layers);
                self.document = Document {
                    // Nothing is there until something is painted.
                    path: (self.gallery.as_ref()).map(|g| g.free_path(&new.name, None)),
                    saved: Some(renderer.canvas.revision()),
                    title: (!new.name.trim().is_empty()).then(|| file_name(&new.name)),
                    ..Default::default()
                };
            }
            Leave::Open(path) => {
                // Before reading it, so that changes in the meantime do not go unnoticed.
                let stamp = Stamp::of(&path);
                let meta = match files::load(renderer, &path, self.config.budget) {
                    Ok(meta) => meta,
                    Err(e) => {
                        self.warn(format!("Could not open {}: {e}", path.display()));
                        if self.is_kept() && self.document.path.as_ref() == Some(&path) {
                            // Then the canvas has the only good copy. It gets a file of its own.
                            (self.document.saved, self.document.stamp) = (None, None);
                            self.leave_gallery();
                        }
                        return;
                    }
                };
                self.document = Document {
                    path: Some(path),
                    saved: Some(renderer.canvas.revision()),
                    stamp,
                    painted: Duration::from_secs(meta.painted),
                    title: None,
                };
                note = meta.note.unwrap_or_default();
            }
            Leave::Convert(converted) => {
                if !self.load_photoshop(&converted) {
                    return;
                }
                told = Some(converted.note.clone());
            }
            Leave::Quit => unreachable!("handled above"),
        }
        // The session file still holds the old document.
        self.session_revision = u64::MAX;
        self.leave_gallery();
        self.tidy_session();
        let file = self.document.stamp.and(self.document.path.clone());
        self.start_film(file.as_deref());
        self.canvas_replaced();
        self.load_guides(&note);
        self.open_reference(file.as_deref());
        self.adding = arriving;
        told.into_iter()
            .for_each(|text| self.ui.notify_to_read(text));
    }

    fn canvas_replaced(&mut self) {
        self.give_up_picture();
        self.give_up_photoshop();
        self.forget_redrawing();
        if let Some(renderer) = &mut self.renderer {
            self.ui.forget_layer_pictures(renderer);
            self.app.set_canvas(renderer.canvas.size());
            self.app.look_at_layers(renderer.canvas.layers());
            self.app.has_selection = renderer.canvas.selection().is_some();
        }
        self.ui.invalidate();
        self.dirty = true;
    }

    fn save(&mut self, target: Target) {
        let film = self.whole_film();
        let Some(revision) = self.renderer.as_ref().map(|r| r.canvas.revision()) else {
            return;
        };
        let note = self.note(&target, revision);
        let Some(renderer) = &mut self.renderer else {
            return;
        };
        let painted = self.document.painted.as_secs();
        self.saver.save(renderer, target, note, painted, Some(film));
    }

    fn pump_saver(&mut self) {
        if let Some(renderer) = &mut self.renderer {
            let done = self.saver.pump(renderer);
            self.all_saved(done);
        }
    }

    fn finish_jobs(&mut self) {
        if let Some(renderer) = &mut self.renderer {
            let done = self.saver.finish(renderer);
            self.all_saved(done);
        }
    }

    fn all_saved(&mut self, done: Vec<Done>) {
        let is_document = |done: &Done| matches!(done.target, Target::Document(_));
        let ended = done.iter().any(|d| is_document(d) && d.result.is_ok());
        for done in done {
            self.saved(done);
        }
        // Only now, as all of these belong to the document that is put away.
        let path = self.document.path.as_deref();
        if ended
            && !path.is_some_and(|path| self.saver.is_saving(path))
            && let Some(leave) = self.after_save.take()
        {
            self.file_request(FileRequest::Leave(leave));
        }
    }

    fn saved(&mut self, done: Done) {
        let failed = done.result.as_ref().err().map(|e| e.to_string());
        if let Some(e) = &failed {
            log::error!("saving to {:?} failed: {e}", done.target);
        }
        match (done.target, failed) {
            (Target::Session(_), None) => {}
            (Target::Session(_), Some(e)) => {
                // Try again, at the latest when the program ends.
                self.session_revision = u64::MAX;
                self.warn(format!("Automatic saving failed: {e}"));
            }
            (Target::Document(path), None) => {
                let outdated = std::mem::take(&mut self.sharing.outdated);
                self.document = Document {
                    painted: self.document.painted,
                    stamp: Stamp::of(&path),
                    path: Some(path),
                    saved: (!outdated).then_some(done.revision),
                    title: None,
                };
                if std::mem::take(&mut self.announce) || !self.is_kept() {
                    self.ui.notify(format!("Saved {}", self.document.name()));
                }
                if let Some(gallery) = &mut self.gallery {
                    gallery.scan();
                    self.ui.invalidate();
                }
                // Its note about the document is out of date.
                self.session_revision = u64::MAX;
                self.tidy_session();
            }
            (Target::Copy(path), None) => {
                self.written(path, "Saved a copy as");
            }
            (Target::Export(path), None) => {
                self.written(path, "Exported");
            }
            (Target::Share(path), None) => (self.config.on_request)(ShellRequest::Share(path)),
            (
                Target::Document(path)
                | Target::Copy(path)
                | Target::Export(path)
                | Target::Share(path),
                Some(e),
            ) => {
                self.announce = false;
                self.saved_guides = None;
                let leave = self.after_save.take();
                self.warn(format!("Could not save {}: {e}", path.display()));
                // Not stuck with it, if it can never be saved.
                if let Some(leave) = leave.filter(|_| self.is_kept()) {
                    self.ui.ask_before(leave);
                }
            }
        }
        self.dirty |= self.active.is_some();
    }

    /// Whether the document is in the gallery, where it is saved without asking.
    fn is_kept(&self) -> bool {
        let path = self.document.path.as_ref();
        path.is_some_and(|path| self.gallery.as_ref().is_some_and(|g| g.contains(path)))
    }

    fn save_kept(&mut self) {
        let (Some(gallery), Some(mut path)) = (&self.gallery, self.document.path.clone()) else {
            return;
        };
        if !self.saver.is_saving(&path) && self.document.was_replaced() {
            let name = self.document.name();
            path = gallery.free_path(&name, None);
            self.document.path = Some(path.clone());
            (self.document.saved, self.document.stamp) = (None, None);
            self.warn(format!(
                "{name} was changed by another program, so this is now {}",
                self.document.name()
            ));
        } else if gallery.lost_folder(&path) {
            path = gallery.free_path(&self.document.name(), None);
            self.document.path = Some(path.clone());
            (self.document.saved, self.document.stamp) = (None, None);
            let name = self.document.name();
            self.warn(format!(
                "The folder of {name} is gone, so it is outside now"
            ));
        }
        self.last_autosave = Instant::now();
        let revision = self.renderer.as_ref().map(|r| r.canvas.revision());
        let version = revision.map(|revision| (path.clone(), revision));
        // Once is enough.
        if !(self.saver.is_saving(&path) && self.handed_over == version) {
            self.handed_over = version;
            self.save(Target::Document(path));
        }
    }

    /// Move a document that is just a file, or none at all, into the gallery.
    fn keep_document(&mut self) {
        if self.gallery.is_some() && !self.is_kept() {
            self.finish_jobs();
            self.document.path = self
                .gallery
                .as_ref()
                .map(|g| g.free_path(&self.document.name(), None));
            (self.document.saved, self.document.stamp) = (None, None);
            self.announce = true;
            self.save_kept();
        }
    }

    fn open_gallery(&mut self) {
        let Some(folder) = &self.config.gallery else {
            return;
        };
        let sender = self.sender.clone();
        let loaded = move |key, picture| drop(sender.send(Message::Picture(key, picture)));
        match Gallery::open(folder, loaded) {
            Ok(gallery) => {
                self.ui.new_canvas.set_settings(gallery.canvases().clone());
                self.ui.set_tablet_settings(gallery.tablet().clone());
                self.stabilizer = gallery.stabilizer();
                self.app.stabilizer = self.stabilizer;
                self.app.record_timelapse = gallery.records();
                self.gallery = Some(gallery);
            }
            Err(e) => {
                log::error!("could not open {}: {e}", folder.display());
                self.ui.notify(format!("The gallery is not available: {e}"));
            }
        }
    }

    fn show_gallery(&mut self) {
        let Some(gallery) = &mut self.gallery else {
            return;
        };
        gallery.scan();
        self.give_up_picture();
        self.app.release_pointers();
        self.app.leave_guide(true);
        self.app.in_gallery = true;
        self.ui.invalidate();
        if self.is_kept() && self.is_unsaved() {
            self.save_kept();
        }
        // Saving may have given it another name.
        self.ui.gallery.select(self.document.path.clone());
    }

    fn change_gallery(&mut self, op: &GalleryOp) {
        let path = match op {
            GalleryOp::Rename(path, _)
            | GalleryOp::Duplicate(path)
            | GalleryOp::Move(path, _)
            | GalleryOp::Favorite(path, _)
            | GalleryOp::Delete(path)
            | GalleryOp::Erase(path) => Some(path),
            GalleryOp::AddFolder(_) => None,
            // The document may be in it.
            GalleryOp::RemoveFolder(_) => self.document.path.as_ref(),
        };
        let path = path.cloned();
        let is_current = path.is_some() && path == self.document.path && self.is_kept();
        if !matches!(op, GalleryOp::Favorite(..) | GalleryOp::AddFolder(_)) {
            // What is being written only gets its name at the end.
            self.finish_jobs();
        }
        if is_current && !matches!(op, GalleryOp::Favorite(..)) {
            if self.is_unsaved() {
                self.save_kept();
            }
            self.finish_jobs();
            if self.is_unsaved() {
                // It said why.
                return;
            }
        }
        let Some(gallery) = &mut self.gallery else {
            return;
        };
        let result = gallery.apply(op, self.document.path.as_deref());
        let name = self
            .document
            .path
            .as_ref()
            .and_then(|path| path.file_name());
        let moved = match (op, &result) {
            (GalleryOp::RemoveFolder(_), _) if is_current => {
                // Found by its contents, as it may have got another name.
                let stamp = self.document.stamp;
                let same = |a: &&crate::gallery::Artwork| Some(a.stamp) == stamp;
                let mut found = gallery.artworks.iter().filter(same);
                let exact = found.clone().find(|a| a.path.file_name() == name);
                exact.or_else(|| found.next()).map(|a| a.path.clone())
            }
            (_, Ok(moved)) => moved.clone(),
            (_, Err(_)) => None,
        };
        if let (Some(from), Some(to)) = (&path, &moved) {
            self.ui.gallery.moved(from, to);
        }
        let deletes = matches!(op, GalleryOp::Delete(_) | GalleryOp::Erase(_));
        let deleted = deletes && result.is_ok();
        if is_current && deleted {
            self.document = Document {
                saved: self.renderer.as_ref().map(|r| r.canvas.revision()),
                ..Default::default()
            };
        } else if is_current && moved.is_some() {
            self.document.path = moved;
        }
        match result {
            Ok(Some(_)) if deleted => self.ui.notify("Moved to Recently deleted"),
            Ok(_) => {}
            Err(e) => self.warn(format!("That did not work: {e}")),
        }
        self.ui.invalidate();
    }

    /// Remove the session file if there is nothing in it that is not elsewhere as well.
    fn tidy_session(&mut self) {
        let has_no_file = self.document.path.is_none();
        if self.gallery.is_some()
            && self.renderer.is_some()
            && !self.is_unsaved()
            && (self.is_kept() || has_no_file)
            && let Some(path) = &self.config.session
            && path.exists()
            && let Err(e) = std::fs::remove_file(path)
        {
            log::error!("could not remove {}: {e}", path.display());
        }
    }

    /// Whether the session file is out of date, as far as it matters.
    fn needs_session(&self) -> bool {
        let Some(renderer) = &self.renderer else {
            return false;
        };
        let has_document = self.document.path.is_some() || self.is_unsaved();
        self.config.session.is_some()
            && renderer.canvas.revision() != self.session_revision
            && (self.gallery.is_none() || has_document)
    }

    fn autosave(&mut self) {
        if self.is_kept() {
            self.save_kept();
        } else {
            self.save_session();
        }
    }

    /// When to save if nothing else happens, or `None` if everything is on disk.
    fn autosave_due(&self) -> Option<Instant> {
        let due = if self.is_kept() {
            self.is_unsaved()
        } else {
            self.needs_session()
        };
        // Saving would put down what is being moved, and keep colours that are not decided yet.
        (due && !self.app.is_drawing() && !self.app.is_undecided()).then(|| {
            let pause = self.last_input + AUTOSAVE_PAUSE;
            pause.max(self.last_autosave + AUTOSAVE_INTERVAL)
        })
    }

    fn save_session(&mut self) {
        let (Some(path), Some(renderer)) = (self.config.session.clone(), &self.renderer) else {
            return;
        };
        self.session_revision = renderer.canvas.revision();
        self.last_autosave = Instant::now();
        self.save(Target::Session(path));
    }

    /// Before the program ends.
    fn finish_saving(&mut self) {
        // There is no other document after this one.
        self.after_save = None;
        self.keep_shelf();
        // Waits for it to finish.
        self.shelf_keeper = None;
        self.finish_redrawing(PATIENCE);
        self.save_everything();
    }

    /// Returns once it is on disk.
    fn save_everything(&mut self) {
        self.finish_jobs();
        if self.is_kept() && self.is_unsaved() {
            self.save_kept();
            self.finish_jobs();
        }
        // Also the way out if the gallery is on a disk that is full.
        if self.needs_session() && !(self.is_kept() && !self.is_unsaved()) {
            self.save_session();
            self.finish_jobs();
        }
        self.tidy_session();
    }

    /// Continue where the last run ended.
    fn restore_session(&mut self) {
        let Some(renderer) = &mut self.renderer else {
            return;
        };
        self.document.saved = Some(renderer.canvas.revision());
        self.app.in_gallery = self.gallery.is_some();
        let Some(path) = self.config.session.as_ref().filter(|path| path.exists()) else {
            return;
        };
        let session = path.clone();
        match files::load(renderer, path, self.config.budget) {
            Ok(meta) => {
                let revision = renderer.canvas.revision();
                let note = meta.note.unwrap_or_default();
                self.document = Document {
                    painted: Duration::from_secs(meta.painted),
                    ..Document::from_note(&note, revision)
                };
                self.session_revision = revision;
                if self.document.was_touched() {
                    self.document.saved = None;
                    if self.document.was_replaced() {
                        let name = self.document.name();
                        let text = format!("{name} was changed by another program since last time");
                        self.ui.notify(text);
                    }
                }
                self.start_film(Some(&session));
                self.canvas_replaced();
                self.load_guides(&note);
                self.open_reference(Some(&session));
                if self.document.path.is_none() {
                    self.keep_document();
                }
                self.app.in_gallery = self.is_kept();
                self.ui.gallery.select(self.document.path.clone());
            }
            Err(e) => {
                log::error!("could not restore {}: {e}", path.display());
                // Out of the way of the next one, but not lost.
                let aside = path.with_extension("damaged.icreate");
                if let Err(e) = std::fs::rename(path, &aside) {
                    log::error!("could not move it aside: {e}");
                }
                self.ui
                    .notify(format!("The last picture could not be restored: {e}"));
            }
        }
    }

    fn step_bench(&mut self, now: Instant) {
        let (Some(bench), Some(active)) = (&mut self.bench, &self.active) else {
            return;
        };
        let started = bench.started.get_or_insert(now);
        if let Some(paused) = bench.paused.take() {
            // Continue where the scene left off. Before the first frame there is no scene yet.
            *started = (*started + now.saturating_duration_since(paused)).min(now);
        }
        let elapsed = now - *started;
        if elapsed >= BENCH_WARM_UP && bench.stats.is_none() {
            bench.stats = Some(FrameStats::full(active.info.refresh_hz));
        }
        if bench.scene == BenchScene::Draw {
            let now = elapsed.as_secs_f64();
            let from = std::mem::replace(&mut bench.played, now);
            self.scribble(from, now);
            return;
        }
        // One turn every four seconds, breathing between fit and about 3x.
        let t = elapsed.as_secs_f32();
        self.app.handle(InputEvent::Action(crate::Action::FitView));
        let center = self.app.viewport() * 0.5;
        let scale = 2.0 - (t * 0.8).cos();
        self.app
            .navigate(center, Vec2::ZERO, scale, t * std::f32::consts::FRAC_PI_2);
    }

    /// Play back a 240 Hz pen between two points in time.
    fn scribble(&mut self, from: f64, to: f64) {
        const RATE: f64 = 240.0;
        const SAMPLES_PER_STROKE: u64 = 360;
        if from == 0.0 {
            for _ in 0..2 {
                self.app
                    .handle(InputEvent::Action(crate::Action::NextBrush));
            }
            self.app.active_brush_mut().size = 500.0;
        }
        let viewport = self.app.viewport();
        for i in (from * RATE).ceil() as u64..(to * RATE).ceil() as u64 {
            let t = i as f32 / RATE as f32;
            let phase = match i % SAMPLES_PER_STROKE {
                0 => Phase::Down,
                n if n == SAMPLES_PER_STROKE - 1 => Phase::Up,
                _ => Phase::Move,
            };
            // Straight to the canvas, wherever the interface happens to be.
            self.last_input = Instant::now();
            self.app.handle(InputEvent::Pointer(InputSample {
                pointer_id: 0,
                tool: Tool::Pen,
                phase,
                button: PointerButton::Primary,
                pos: viewport * (0.5 + 0.4 * Vec2::new((t * 3.1).sin(), (t * 4.3).cos())),
                pressure: 0.6 + 0.4 * (t * 2.0).sin(),
                tilt: 0.0,
                azimuth: 0.0,
                timestamp: Duration::from_secs_f64(i as f64 / RATE),
            }));
        }
    }

    fn finish_bench(&mut self, now: Instant) {
        let over = self.bench.as_ref().is_some_and(|b| {
            b.started
                .is_some_and(|s| now - s >= b.duration + BENCH_WARM_UP)
        });
        if !over {
            return;
        }
        let bench = self.bench.take();
        if let (Some(stats), Some(done), Some(active), Some(renderer)) = (
            bench.and_then(|b| b.stats),
            self.config.on_bench_done.take(),
            &self.active,
            &self.renderer,
        ) {
            done(BenchReport {
                gpu: renderer.gpu.describe(),
                present_mode: format!("{:?}", active.surface.present_mode()),
                size: active.surface.size(),
                refresh_hz: active.info.refresh_hz,
                summary: stats.summary(),
            });
        }
    }
}

fn is_font(path: &Path) -> bool {
    let extension = path.extension().unwrap_or_default().to_ascii_lowercase();
    ["ttf", "otf", "ttc", "otc", "woff", "woff2"]
        .iter()
        .any(|e| extension == *e)
}

fn text_of(canvas: &GpuCanvas, id: LayerId) -> Option<(LayerId, Arc<TextBlock>)> {
    Some((id, canvas.layers().get(id)?.text.clone()?))
}

fn change_layers(
    gpu: &GpuContext,
    canvas: &mut GpuCanvas,
    op: LayerOp,
) -> Result<(), &'static str> {
    let active = canvas.layers().active().id;
    match op {
        LayerOp::Select(id) => {
            canvas.select_layer(gpu, id);
        }
        LayerOp::Add => {
            canvas.add_layer(gpu).ok_or(TOO_MANY_LAYERS)?;
        }
        LayerOp::Duplicate => {
            canvas.duplicate_layer(gpu, active).ok_or(TOO_MANY_LAYERS)?;
        }
        LayerOp::AddFolder => {
            canvas.add_folder(gpu).ok_or({
                if canvas.layers().layers().len() < LayerStack::MAX_LAYERS {
                    "There are too many folders inside of each other already"
                } else {
                    TOO_MANY_LAYERS
                }
            })?;
        }
        LayerOp::OpenFolder(id, open) => canvas.open_folder(id, open),
        LayerOp::SelectMask(id) => {
            canvas.select_mask(gpu, id);
        }
        LayerOp::AddMask => {
            canvas.add_mask(gpu, active).map_err(|_| NO_ROOM_FOR_MASK)?;
        }
        LayerOp::InvertMask => {
            canvas
                .invert_mask(gpu, active)
                .map_err(|_| NO_ROOM_FOR_MASK)?;
        }
        LayerOp::ApplyMask => {
            canvas
                .apply_mask(gpu, active)
                .map_err(|_| NO_ROOM_FOR_MASK)?;
        }
        LayerOp::TextToPaint => {
            canvas.text_to_paint(gpu, active);
        }
        LayerOp::RemoveMask => {
            canvas.remove_mask(gpu, active);
        }
        LayerOp::Clear if canvas.layers().surface() == Surface::Folder => {
            return Err("Folders have no paint. Delete removes one with everything in it");
        }
        LayerOp::Remove => {
            canvas.remove_layer(gpu, active);
        }
        LayerOp::Clear => {
            canvas.clear_layer(gpu, active);
        }
        LayerOp::MergeDown => {
            let merged = canvas.merge_down(gpu, active);
            merged.map_err(|_| "Not enough graphics memory to merge these layers")?;
        }
        LayerOp::Move(id, spot) => {
            canvas.move_layer(gpu, id, spot);
        }
        LayerOp::Update(new) => canvas.edit_layers(gpu, |layers| layers.update(new)),
        LayerOp::Background(new) => canvas.edit_layers(gpu, |layers| layers.background = new),
        LayerOp::Commit => canvas.commit_edit(),
        LayerOp::Flip { vertical } => {
            let flipped = canvas.flip(gpu, vertical);
            flipped.map_err(|_| "Not enough graphics memory to flip this canvas")?;
        }
    }
    Ok(())
}

/// What to say if cropping or resizing did not work.
fn reshaped(result: Result<(), PoolFull>, canvas: &mut GpuCanvas) -> Option<&'static str> {
    result.err().map(|_| {
        // Says the same, but not what it was for.
        canvas.take_ran_out();
        "Not enough graphics memory for this size. Merge or delete layers first"
    })
}

/// Why there cannot be a gradient.
fn gradient_notice(error: GradientError) -> &'static str {
    match error {
        GradientError::Nowhere => "There is nothing to fill here. The shape of the layer is locked",
        GradientError::PoolFull => {
            "Not enough graphics memory for a gradient here. Merge or delete layers first"
        }
    }
}

/// Everything about selections, and filling.
fn use_selection(
    gpu: &GpuContext,
    canvas: &mut GpuCanvas,
    op: CanvasOp,
) -> Result<(), &'static str> {
    let full = |_| "Not enough graphics memory for this";
    let size = canvas.size();
    let old = canvas.selection().cloned();
    let old = old.as_deref();
    match op {
        CanvasOp::Select { around, how } => {
            let new = Selection::polygon(size, &around);
            canvas.select(gpu, Selection::combine(old, new.as_ref(), how));
        }
        CanvasOp::SelectColor { at, tolerance, how } => {
            let new = canvas.flood(gpu, at, tolerance).map_err(full)?;
            canvas.select(gpu, Selection::combine(old, new.as_ref(), how));
        }
        CanvasOp::FillColor {
            at,
            tolerance,
            paint,
        } => {
            if let Some(area) = canvas.flood(gpu, at, tolerance).map_err(full)? {
                canvas.fill(gpu, &paint, area).map_err(full)?;
            }
        }
        CanvasOp::FillShapes { shapes, paint } => {
            let shapes = shapes.iter().map(|s| Selection::polygon(size, s));
            let add = |a: Option<Selection>, b: Option<Selection>| {
                Selection::combine(a.as_ref(), b.as_ref(), core_engine::Combine::Add)
            };
            if let Some(area) = shapes.fold(None, add) {
                canvas.fill(gpu, &paint, area).map_err(full)?;
            }
        }
        CanvasOp::FillSelected(paint) => {
            let everything = Selection::all(size);
            canvas.fill(gpu, &paint, everything).map_err(full)?;
        }
        CanvasOp::Selection(op) => match op {
            SelectionOp::All => canvas.select(gpu, Some(Selection::all(size))),
            SelectionOp::Nothing => canvas.select(gpu, None),
            SelectionOp::Invert => canvas.select(gpu, old.and_then(Selection::inverted)),
            SelectionOp::Erase => canvas.erase_selected(gpu).map_err(full)?,
            SelectionOp::Copy | SelectionOp::Cut => {
                let cut = op == SelectionOp::Cut;
                if !canvas.copy_selected(gpu, cut).map_err(full)? {
                    return Err("There is nothing to copy here, or no room for more layers");
                }
            }
            SelectionOp::Fill => unreachable!("that comes with its paint"),
        },
        _ => unreachable!("handled before"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Action, NewCanvas};
    use core_engine::Background;

    mod gradients;
    mod meeting;
    mod photoshop;
    mod sharing;
    mod writing;

    const BOTTOM: core_engine::Spot = core_engine::Spot {
        parent: None,
        at: 0,
    };

    struct Folder(PathBuf);

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn folder(name: &str) -> Folder {
        let name = format!("i-create-{}-engine-{name}", std::process::id());
        let folder = Folder(std::env::temp_dir().join(name));
        std::fs::create_dir_all(&folder.0).unwrap();
        folder
    }

    /// As it is after the first window appeared, but without one.
    fn engine(folder: &Folder, with_gallery: bool) -> Engine {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let config = EngineConfig {
            interface: Interface::Desktop,
            canvas: CanvasSize::new(300, 200),
            budget: TileBudget {
                gpu_tiles: 64,
                undo_gpu_tiles: 8,
                undo_ram_bytes: 1 << 20,
            },
            present: PresentPreference::Fifo,
            frame_latency: 1,
            bench: None,
            bench_layers: 0,
            on_bench_done: None,
            outbox: None,
            video: None,
            session: Some(folder.0.join("session.icreate")),
            gallery: with_gallery.then(|| folder.0.join("gallery")),
            brushes: None,
            on_request: Box::new(|_| ()),
            on_error: Box::new(|e| panic!("{e}")),
        };
        let gpu = GpuContext::new(instance.clone(), None).expect("this test needs a GPU adapter");
        let (sender, receiver) = channel();
        let renderer = Renderer::new(gpu, config.canvas, config.budget);
        let mut engine = Engine::new(instance, config, sender, receiver);
        engine.open_gallery();
        engine.renderer = Some(renderer);
        engine.restore_session();
        engine.app.set_viewport(Vec2::new(300.0, 200.0), 1.0);
        engine
    }

    fn small(name: &str, visible: bool) -> NewCanvas {
        NewCanvas {
            name: name.into(),
            size: CanvasSize::new(300, 200),
            background: Background {
                color: [1.0; 3],
                visible,
            },
        }
    }

    impl Engine {
        fn draw_line(&mut self) {
            assert!(!self.app.in_gallery);
            for (phase, x) in [
                (Phase::Down, 100.0),
                (Phase::Move, 150.0),
                (Phase::Up, 200.0),
            ] {
                self.app.handle(InputEvent::Pointer(InputSample {
                    pointer_id: 1,
                    tool: Tool::Mouse,
                    phase,
                    button: PointerButton::Primary,
                    pos: Vec2::new(x, 100.0),
                    pressure: 1.0,
                    tilt: 0.0,
                    azimuth: 0.0,
                    timestamp: Duration::ZERO,
                }));
            }
            self.update_canvas(Duration::ZERO);
            assert!(self.is_unsaved());
        }

        fn ask(&mut self, request: FileRequest) {
            self.file_request(request);
            // What the idle loop does, until nothing is left to do.
            while self.saver.is_busy() {
                self.pump_saver();
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        /// By how many pixels are not white.
        fn paint(&mut self) -> usize {
            let renderer = self.renderer.as_mut().unwrap();
            let pixels = renderer.canvas.flat_pixels(&renderer.gpu).unwrap();
            pixels.chunks(4).filter(|p| p[..3] != [255; 3]).count()
        }

        fn names(&self) -> Vec<&str> {
            let artworks = &self.gallery.as_ref().unwrap().artworks;
            let mut names: Vec<_> = artworks.iter().map(|a| a.name.as_str()).collect();
            names.sort();
            names
        }

        fn new_canvas(&mut self) {
            self.ask(FileRequest::Leave(Leave::New(small("", true))));
        }
    }

    #[test]
    fn artworks_are_saved_whichever_way_they_are_left() {
        let folder = folder("leave");
        let mut e = engine(&folder, true);
        assert!(e.app.in_gallery && e.autosave_due().is_none());
        e.new_canvas();
        assert_eq!(e.names(), [""; 0], "nothing is painted yet");
        e.draw_line();
        assert!(e.autosave_due().is_some());
        // For another new one...
        e.new_canvas();
        assert_eq!(e.names(), ["Untitled"]);
        assert_eq!(e.paint(), 0);
        e.draw_line();
        e.draw_line();
        // ...for the gallery...
        e.ask(FileRequest::ShowGallery);
        assert!(e.app.in_gallery && !e.is_unsaved());
        assert_eq!(e.names(), ["Untitled", "Untitled 2"]);
        let second = e.document.path.clone().unwrap();
        // ...for the same one again, which keeps its undo steps...
        e.ask(FileRequest::Leave(Leave::Open(second.clone())));
        assert_eq!(
            e.renderer.as_ref().unwrap().canvas.memory_use().undo_steps,
            2
        );
        e.app.set_rgb([1.0, 0.0, 0.0]);
        e.draw_line();
        let paint = e.paint();
        // ...and because the program ends.
        e.finish_saving();
        assert!(!folder.0.join("session.icreate").exists());
        drop(e);

        let mut e = engine(&folder, true);
        assert_eq!(e.names(), ["Untitled", "Untitled 2"]);
        e.ask(FileRequest::Leave(Leave::Open(second)));
        assert!(!e.app.in_gallery && !e.is_unsaved());
        assert_eq!(e.paint(), paint);
    }

    #[test]
    fn the_last_picture_from_before_there_was_a_gallery_moves_there_once() {
        let folder = folder("upgrade");
        let mut e = engine(&folder, false);
        assert!(!e.app.in_gallery);
        e.draw_line();
        let paint = e.paint();
        e.finish_saving();
        drop(e);
        assert!(folder.0.join("session.icreate").exists());
        for _ in 0..2 {
            let mut e = engine(&folder, true);
            e.finish_saving();
            assert_eq!(e.names(), ["Untitled"]);
            let path = e.gallery.as_ref().unwrap().artworks[0].path.clone();
            e.ask(FileRequest::Leave(Leave::Open(path)));
            assert_eq!(e.paint(), paint);
        }
    }

    #[test]
    fn files_from_elsewhere_stay_there_until_they_are_added() {
        let folder = folder("elsewhere");
        let file = folder.0.join("mine.icreate");
        let mut e = engine(&folder, true);
        e.new_canvas();
        e.draw_line();
        // A copy does not change where the artwork is.
        e.file_command(FileCommand::SaveAs(file.clone()));
        e.finish_jobs();
        assert!(e.is_kept() && file.exists());
        let before = std::fs::read(&file).unwrap();

        e.ask(FileRequest::Leave(Leave::Open(file.clone())));
        assert!(!e.is_kept() && !e.app.in_gallery);
        assert_eq!(e.names(), ["Untitled"]);
        e.app.set_rgb([1.0, 0.0, 0.0]);
        e.draw_line();
        // Not saved, so this asks first.
        e.new_canvas();
        assert_eq!(e.document.path.as_ref(), Some(&file));
        e.finish_saving();
        drop(e);
        assert!(std::fs::read(&file).unwrap() == before);

        let mut e = engine(&folder, true);
        assert!(!e.app.in_gallery && e.is_unsaved());
        e.ask(FileRequest::Keep);
        assert!(e.is_kept() && !e.is_unsaved());
        assert_eq!(e.names(), ["Untitled", "mine"]);
        assert!(std::fs::read(&file).unwrap() == before);
        assert!(!folder.0.join("session.icreate").exists());
    }

    #[test]
    fn the_open_artwork_can_be_changed_in_the_gallery() {
        let folder = folder("change");
        let mut e = engine(&folder, true);
        e.new_canvas();
        e.draw_line();
        e.ask(FileRequest::ShowGallery);
        let path = |e: &Engine| e.document.path.clone().unwrap();
        for op in [
            GalleryOp::Rename(path(&e), "Fox".into()),
            GalleryOp::AddFolder("Animals".into()),
        ] {
            e.ask(FileRequest::Gallery(op));
        }
        let op = GalleryOp::Move(path(&e), Some("Animals".into()));
        e.ask(FileRequest::Gallery(op));
        assert!(path(&e).ends_with("gallery/Animals/Fox.icreate"));
        // Goes on in the same file.
        let same = Leave::Open(path(&e));
        e.ask(FileRequest::Leave(same));
        e.draw_line();
        e.ask(FileRequest::ShowGallery);
        assert_eq!(e.names(), ["Fox"]);
        let op = GalleryOp::RemoveFolder("Animals".into());
        e.ask(FileRequest::Gallery(op));
        assert!(path(&e).ends_with("gallery/Fox.icreate") && path(&e).exists());

        // Another program writes to it: neither version gets lost.
        let same = Leave::Open(path(&e));
        e.ask(FileRequest::Leave(same));
        std::fs::write(path(&e), b"something else").unwrap();
        e.draw_line();
        e.ask(FileRequest::ShowGallery);
        assert_eq!(e.names(), ["Fox", "Fox 2"]);

        let op = GalleryOp::Delete(path(&e));
        e.ask(FileRequest::Gallery(op));
        assert!(e.document.path.is_none() && e.autosave_due().is_none());
        e.finish_saving();
        let artworks = &e.gallery.as_ref().unwrap().artworks;
        assert_eq!(artworks.iter().filter(|a| a.deleted).count(), 1);
        assert_eq!(artworks.len(), 2, "it came back");
    }

    #[test]
    fn a_new_canvas_is_what_was_asked_for() {
        let folder = folder("new");
        let mut e = engine(&folder, true);
        e.ask(FileRequest::Leave(Leave::New(small("My: fox", false))));
        assert!(!e.is_unsaved());
        e.draw_line();
        e.ask(FileRequest::ShowGallery);
        assert_eq!(e.names(), ["My fox"]);
        let path = e.document.path.clone().unwrap();
        drop(e);
        let mut e = engine(&folder, true);
        e.ask(FileRequest::Leave(Leave::Open(path)));
        let layers = e.renderer.as_ref().unwrap().canvas.layers();
        assert!(!layers.background.visible);
    }

    /// The way it works on Android.
    #[test]
    fn devices_without_free_access_to_files_work_too() {
        let folder = folder("outbox");
        let mut e = engine(&folder, true);
        let outbox = folder.0.join("out");
        let (sender, asked) = channel();
        e.config.outbox = Some(outbox.clone());
        e.config.on_request = Box::new(move |request| sender.send(request).unwrap());
        e.ask(FileRequest::Leave(Leave::New(small("Fox", true))));
        e.draw_line();
        for (request, name) in [
            (FileRequest::Export, "Fox.png"),
            (FileRequest::SaveAs, "Fox.icreate"),
        ] {
            e.ask(request);
            let file = outbox.join(name);
            assert!(file.is_file());
            assert_eq!(asked.try_recv(), Ok(ShellRequest::HandOver(file)));
        }
        e.ask(FileRequest::ExportBrush);
        let Ok(ShellRequest::HandOver(brush)) = asked.try_recv() else {
            panic!("the brush was not handed over")
        };
        assert!(brush.is_file());
        assert!(e.is_kept(), "it goes on in the gallery");

        // Nothing is lost if the system ends the app while it is out of sight.
        e.draw_line();
        assert!(e.is_unsaved());
        e.handle(Message::Pause).unwrap();
        assert!(!e.is_unsaved() && !e.saver.is_busy());

        // Back leads to the gallery first, and out of the app from there.
        e.file_command(FileCommand::Back);
        assert!(e.app.in_gallery && asked.try_recv().is_err());
        e.file_command(FileCommand::Back);
        assert_eq!(asked.try_recv(), Ok(ShellRequest::Quit));
    }

    #[test]
    fn masks_and_folders_work_from_the_app_to_the_file() {
        let folder = folder("masks");
        let mut e = engine(&folder, true);
        let op = |e: &mut Engine, op| {
            e.app.layer(op);
            e.update_canvas(Duration::ZERO);
        };
        let warned = |e: &mut Engine| {
            let app = e.app.take_notice().map(String::from);
            app.or_else(|| e.ui.notice_text().map(String::from))
        };
        e.new_canvas();
        e.draw_line();
        let line = e.pixels();
        let color = e.app.color();
        op(&mut e, LayerOp::AddMask);
        assert_eq!(e.app.surface, Surface::Mask);
        e.app.choose_mask_color(true);
        // The edges are soft.
        e.app.active_brush_mut().size *= 3.0;
        e.draw_line();
        assert_eq!(e.paint(), 0, "the mask hides the line");
        // White shows it again, and so does the way back.
        e.app.choose_mask_color(false);
        e.draw_line();
        assert_eq!(e.pixels(), line);
        e.act(Action::Undo);
        assert_eq!(e.paint(), 0);
        let copy = |e: &mut Engine, what| {
            e.act(Action::Selection(SelectionOp::All));
            e.act(Action::Selection(what));
        };
        copy(&mut e, SelectionOp::Copy);
        assert!(warned(&mut e).unwrap().contains("not its mask"));
        assert_eq!(e.layer_names().len(), 1);
        e.app.set_mode(ToolMode::Adjust);
        assert_eq!(e.app.mode(), ToolMode::Paint);
        assert!(warned(&mut e).unwrap().starts_with("Masks have no colours"));
        e.app.leave_mask();
        e.update_canvas(Duration::ZERO);
        assert_eq!((e.app.surface, e.app.color()), (Surface::Paint, color));

        // Nothing can be painted on a folder, but it can be moved with all that is in it.
        op(&mut e, LayerOp::AddFolder);
        assert_eq!(e.app.surface, Surface::Folder);
        let steps = e.undo_steps();
        e.draw_line();
        assert!(warned(&mut e).unwrap().starts_with("This is a folder"));
        copy(&mut e, SelectionOp::Cut);
        assert!(warned(&mut e).unwrap().starts_with("This is a folder"));
        op(&mut e, LayerOp::Clear);
        assert!(e.ui.notice_text().unwrap().starts_with("Folders have no"));
        e.act(Action::Selection(SelectionOp::Nothing));
        let layers = e.renderer.as_ref().unwrap().canvas.layers();
        let (id, inside) = (layers.active().id, layers.layers()[0].id);
        e.act(Action::UseTool(ToolMode::Move));
        let notice = warned(&mut e).unwrap();
        assert_eq!(notice, "There is no paint to move in this folder");
        assert!(e.undo_steps() >= steps);
        let into = core_engine::Spot {
            parent: Some(id),
            at: 1,
        };
        op(&mut e, LayerOp::Move(inside, into));
        op(&mut e, LayerOp::Select(inside));
        op(&mut e, LayerOp::InvertMask);
        let painted = e.paint();
        assert!(painted > 0);
        // Hidden with the folder, although its own eye is open.
        let mut hidden = e
            .renderer
            .as_ref()
            .unwrap()
            .canvas
            .layers()
            .get(id)
            .cloned();
        hidden.as_mut().unwrap().visible = false;
        op(&mut e, LayerOp::Update(hidden.unwrap()));
        op(&mut e, LayerOp::Commit);
        assert!(!e.app.layer_visible);
        e.act(Action::Undo);
        assert!(e.app.layer_visible);

        e.act(Action::UseTool(ToolMode::Paint));
        let pixels = e.pixels();
        e.save_everything();
        let path = e.document.path.clone().unwrap();
        drop(e);
        let mut e = engine(&folder, true);
        e.ask(FileRequest::Leave(Leave::Open(path)));
        assert_eq!(e.pixels(), pixels);
        assert_eq!(e.layer_names(), ["Layer 1", "Folder 1"]);
        op(&mut e, LayerOp::ApplyMask);
        assert_eq!(e.pixels(), pixels);
        op(&mut e, LayerOp::Select(id));
        op(&mut e, LayerOp::MergeDown);
        assert_eq!((e.pixels(), e.layer_names().len()), (pixels, 1));
    }

    #[test]
    fn files_that_hold_nothing_useful_are_refused_kindly() {
        let folder = folder("codes");
        let mut e = engine(&folder, true);
        let before = e.app.shelf.brushes().len();
        for (name, content) in [("a.jpg", &b"\xff\xd8\xff"[..]), ("b.txt", b"hello")] {
            let path = folder.0.join(name);
            std::fs::write(&path, content).unwrap();
            e.file_command(FileCommand::ImportCodes(vec![path.clone()]));
            e.file_command(FileCommand::Dropped(vec![path]));
        }
        assert_eq!(e.app.shelf.brushes().len(), before);
    }

    /// Impatient users do not wait for anything to be saved.
    impl Engine {
        fn drag(&mut self, points: &[(f32, f32)]) {
            let last = points.len();
            let ends = points.iter().chain(points.last());
            for (i, &(x, y)) in ends.enumerate() {
                self.app.handle(InputEvent::Pointer(InputSample {
                    pointer_id: 1,
                    tool: Tool::Mouse,
                    phase: match i {
                        0 => Phase::Down,
                        i if i == last => Phase::Up,
                        _ => Phase::Move,
                    },
                    button: PointerButton::Primary,
                    pos: Vec2::new(x, y),
                    pressure: 1.0,
                    tilt: 0.0,
                    azimuth: 0.0,
                    timestamp: Duration::ZERO,
                }));
                self.update_canvas(Duration::ZERO);
            }
        }

        fn act(&mut self, action: Action) {
            self.app.act(action);
            self.update_canvas(Duration::ZERO);
        }

        /// Without deciding anything.
        fn pixels_in_the_air(&mut self) -> Vec<u8> {
            let renderer = self.renderer.as_mut().unwrap();
            let size = renderer.canvas.size();
            renderer
                .picture((size.width, size.height), true)
                .wait(&renderer.gpu)
        }

        fn pixels(&mut self) -> Vec<u8> {
            let renderer = self.renderer.as_mut().unwrap();
            renderer.canvas.flat_pixels(&renderer.gpu).unwrap()
        }
    }

    #[test]
    fn while_nothing_can_be_shown_everything_is_still_answered() {
        let folder = folder("held-off");
        let mut e = engine(&folder, false);
        // Every attempt to show something can take a second, so one is all there is time for.
        for i in 0..200 {
            let pos = Vec2::new(i as f32, 50.0);
            let event = InputEvent::Wheel {
                pos,
                steps: 0.0,
                rotate: false,
            };
            e.sender.send(Message::Input(event)).unwrap();
        }
        let (reply, answer) = sync_channel(1);
        e.sender.send(Message::SurfaceDestroyed(reply)).unwrap();
        e.hold_off(Duration::from_millis(1)).unwrap();
        assert_eq!(answer.try_recv(), Ok(0), "Android is waiting for this");
    }

    #[test]
    fn tools_work_on_the_canvas_and_a_move_is_saved_where_it_is() {
        use crate::{SelectionOp, ToolMode};
        let folder = folder("tools");
        let mut e = engine(&folder, true);
        e.new_canvas();
        e.draw_line();
        let (line, count) = (e.pixels(), e.paint());

        // Only what is inside the lasso is erased.
        e.act(Action::UseTool(ToolMode::Lasso));
        e.drag(&[(150.0, 50.0), (260.0, 50.0), (260.0, 150.0), (150.0, 150.0)]);
        assert!(e.app.has_selection);
        e.act(Action::UseEraser);
        e.app.shelf.own_mut(crate::OwnBrush::Eraser).size = 100.0;
        e.drag(&[(100.0, 100.0), (200.0, 100.0)]);
        let half = e.paint();
        assert!(
            (count / 3..count * 2 / 3).contains(&half),
            "{half} of {count}"
        );
        e.act(Action::Undo);
        assert_eq!(e.pixels(), line);
        e.act(Action::Selection(SelectionOp::Nothing));
        assert!(!e.app.has_selection);

        // Picked up, moved, and taken back.
        e.act(Action::UseTool(ToolMode::Move));
        assert!(e.app.moving().is_some());
        e.drag(&[(130.0, 100.0), (130.0, 120.0), (130.0, 150.0)]);
        assert!(e.autosave_due().is_none(), "not while it is in the air");
        e.act(Action::Abandon);
        assert!(e.app.moving().is_none());
        assert_eq!(e.pixels(), line);

        // The same for its shape, and with undo.
        let bend = |e: &mut Engine| {
            e.act(Action::UseTool(ToolMode::Move));
            for handles in [crate::Handles::Distort, crate::Handles::Warp] {
                let moving = e.app.moving_mut().unwrap();
                moving.set_handles(handles);
                let steps = e.renderer.as_ref().unwrap().canvas.memory_use().undo_steps;
                let handle = e.app.marks().last().unwrap().from;
                let handle = e.app.view.to_screen(handle);
                let before = e.pixels_in_the_air();
                e.drag(&[
                    (handle.x, handle.y),
                    (handle.x + 5.0, handle.y),
                    (handle.x + 40.0, handle.y + 30.0),
                ]);
                assert_ne!(e.pixels_in_the_air(), before);
                let canvas = &e.renderer.as_ref().unwrap().canvas;
                assert_eq!(canvas.memory_use().undo_steps, steps);
            }
            assert!(e.app.moving().unwrap().is_changed());
            assert!(e.autosave_due().is_none() && !e.can_record());
        };
        for action in [Action::Abandon, Action::Undo] {
            bend(&mut e);
            e.act(action);
            assert_eq!(e.pixels(), line);
        }
        bend(&mut e);
        e.act(Action::Confirm);
        assert_ne!(e.pixels(), line);
        e.act(Action::Undo);
        assert_eq!(e.pixels(), line);

        // Leaving puts it down where it is.
        e.act(Action::UseTool(ToolMode::Move));
        e.drag(&[(130.0, 100.0), (130.0, 120.0), (130.0, 150.0)]);
        let moving = e.app.moving_mut().unwrap();
        moving.set_handles(crate::Handles::Distort);
        e.drag(&[(130.0, 100.0), (130.0, 140.0), (130.0, 145.0)]);
        e.ask(FileRequest::ShowGallery);
        let moved = e.pixels();
        assert_ne!(moved, line);
        let path = e.document.path.clone().unwrap();
        e.finish_saving();
        drop(e);
        let mut e = engine(&folder, true);
        e.ask(FileRequest::Leave(Leave::Open(path)));
        assert_eq!(e.pixels(), moved);

        // Twice is as before.
        for vertical in [false, true] {
            e.app.layer(LayerOp::Flip { vertical });
            e.update_canvas(Duration::ZERO);
            assert_ne!(e.pixels(), moved);
            e.act(Action::Undo);
            assert_eq!(e.pixels(), moved);
        }

        e.app.set_rgb([0.0, 0.0, 1.0]);
        e.act(Action::UseTool(ToolMode::Fill));
        e.drag(&[(150.0, 50.0)]);
        assert!(e.paint() > 40_000, "the background is filled");
    }

    impl Engine {
        fn add(&mut self, path: &Path) {
            self.file_command(FileCommand::AddPicture(path.into()));
            self.wait_for_picture();
        }

        /// What the loop does until the picture is on the canvas, or refused.
        fn wait_for_picture(&mut self) {
            while self.adding.as_ref().is_some_and(|a| a.loaded.is_none()) {
                let wait = Duration::from_secs(20);
                let message = self.receiver.recv_timeout(wait).expect("it never comes");
                self.handle(message).unwrap();
            }
            self.place_picture();
            self.update_canvas(Duration::ZERO);
        }

        fn layer_names(&self) -> Vec<String> {
            let layers = self.renderer.as_ref().unwrap().canvas.layers().layers();
            layers.iter().map(|l| l.name.clone()).collect()
        }

        fn undo_steps(&self) -> usize {
            let canvas = &self.renderer.as_ref().unwrap().canvas;
            canvas.memory_use().undo_steps
        }
    }

    fn blue_picture(folder: &Folder, name: &str, width: u32, height: u32) -> PathBuf {
        let path = folder.0.join(name);
        let rgba = [0, 0, 255, 255].repeat((width * height) as usize);
        let picture = Picture {
            width,
            height,
            rgba,
        };
        document_io::save_png(&picture, &path).unwrap();
        path
    }

    #[test]
    fn a_picture_becomes_a_layer_or_leaves_no_trace() {
        let folder = folder("photo");
        let mut e = engine(&folder, true);
        e.new_canvas();
        e.draw_line();
        e.save_everything();
        let (line, paint, steps) = (e.pixels(), e.paint(), e.undo_steps());
        let path = blue_picture(&folder, "My cat.png", 400, 400);
        let film = |e: &mut Engine| e.whole_film().recv().unwrap().len();
        let recorded = film(&mut e);

        e.add(&path);
        assert!(e.app.moving().is_some() && e.app.mode() == ToolMode::Move);
        assert_eq!(e.layer_names(), ["Layer 1", "My cat"]);
        assert!(e.autosave_due().is_none() && !e.can_record());
        e.drag(&[(150.0, 100.0), (150.0, 90.0), (120.0, 100.0)]);
        e.act(Action::Abandon);
        assert!(e.app.moving().is_none());
        assert_eq!(e.layer_names(), ["Layer 1"]);
        assert_eq!((e.pixels(), e.undo_steps()), (line.clone(), steps));
        assert!(!e.is_unsaved(), "nothing happened");
        // Undo does the same as long as it is in the air, and hidden layers are hidden again.
        let hide = |e: &mut Engine, visible| {
            let layers = e.renderer.as_ref().unwrap().canvas.layers();
            let mut layer = layers.active().clone();
            layer.visible = visible;
            e.app.layer(LayerOp::Update(layer));
            e.app.layer(LayerOp::Commit);
            e.update_canvas(Duration::ZERO);
        };
        hide(&mut e, false);
        e.add(&path);
        assert!(e.app.layer_visible);
        e.act(Action::Undo);
        assert!(!e.app.layer_visible);
        assert_eq!(e.layer_names(), ["Layer 1"]);
        hide(&mut e, true);

        let steps = e.undo_steps();
        e.add(&path);
        e.act(Action::Confirm);
        assert_eq!(e.undo_steps(), steps + 1);
        assert_eq!(e.app.mode(), ToolMode::Paint);
        assert!(e.is_unsaved() && e.can_record());
        assert!(film(&mut e) > recorded);
        // As high as the canvas, in the middle.
        let pixels = e.pixels();
        let at = |x: usize, y: usize| pixels[(y * 300 + x) * 4];
        assert_eq!(
            [at(49, 0), at(50, 0), at(249, 199), at(250, 199)],
            [255, 0, 0, 255]
        );
        e.act(Action::Undo);
        assert_eq!((e.pixels(), e.undo_steps()), (line, steps));
        assert_eq!(e.paint(), paint);
        e.act(Action::Redo);
        assert_eq!(e.pixels(), pixels);
    }

    #[test]
    fn whatever_ends_a_move_puts_the_picture_down() {
        let folder = folder("photo-ends");
        let mut e = engine(&folder, true);
        let path = blue_picture(&folder, "a.png", 50, 50);
        let ends: [fn(&mut Engine); 6] = [
            |e| e.ask(FileRequest::ShowGallery),
            |e| e.handle(Message::Pause).unwrap(),
            |e| assert_eq!(e.destroy_surface(), 0),
            |e| e.act(Action::UseTool(ToolMode::Fill)),
            |e| e.app.layer(LayerOp::Add),
            |e| e.save(Target::Copy(e.config.gallery.clone().unwrap().join("b"))),
        ];
        for end in ends {
            e.new_canvas();
            e.add(&path);
            assert!(e.app.moving().is_some());
            end(&mut e);
            e.update_canvas(Duration::ZERO);
            assert!(e.app.moving().is_none() && e.app.mode() != ToolMode::Move);
            assert_eq!(e.paint(), 2500);
            assert_eq!(e.layer_names()[1], "a");
            e.finish_jobs();
        }
        // The first one was saved with it.
        let first = e.gallery.as_ref().unwrap();
        let first = first.artworks.iter().find(|a| a.name == "Untitled");
        let first = first.unwrap().path.clone();
        e.ask(FileRequest::Leave(Leave::Open(first)));
        assert_eq!((e.paint(), e.layer_names().len()), (2500, 2));
    }

    #[test]
    fn layers_can_be_changed_while_a_picture_is_in_the_air() {
        let folder = folder("photo-layers");
        let mut e = engine(&folder, true);
        let path = blue_picture(&folder, "a.png", 50, 50);
        e.new_canvas();
        e.draw_line();
        let (before, steps) = (e.pixels(), e.undo_steps());
        // Each is a step of its own, after the one of the picture.
        let changes = [
            LayerOp::Remove,
            LayerOp::Duplicate,
            LayerOp::MergeDown,
            LayerOp::Move(core_engine::LayerId(2), BOTTOM),
            LayerOp::Flip { vertical: false },
        ];
        for change in changes {
            e.add(&path);
            e.app.layer(change.clone());
            e.update_canvas(Duration::ZERO);
            assert!(e.app.moving().is_none(), "{change:?}");
            assert_eq!(e.undo_steps(), steps + 2, "{change:?}");
            e.act(Action::Undo);
            assert_eq!(e.layer_names(), ["Layer 1", "a"], "{change:?}");
            assert_eq!(e.paint(), 2500 + before_outside(&before), "{change:?}");
            e.act(Action::Undo);
            assert_eq!((e.pixels(), e.undo_steps()), (before.clone(), steps));
        }
        // Taking the picture back does not take the way forward.
        e.act(Action::Undo);
        e.add(&path);
        e.act(Action::Abandon);
        e.act(Action::Redo);
        assert_eq!(e.pixels(), before);
    }

    /// Paint that a small picture in the middle does not cover.
    fn before_outside(pixels: &[u8]) -> usize {
        let painted = pixels
            .chunks(4)
            .enumerate()
            .filter(|(_, p)| p[..3] != [255; 3]);
        let outside =
            |i: usize| !((125..175).contains(&(i % 300)) && (75..125).contains(&(i / 300)));
        painted.filter(|(i, _)| outside(*i)).count()
    }

    #[test]
    fn pictures_only_land_on_a_canvas_that_can_be_seen() {
        let folder = folder("photo-drop");
        let mut e = engine(&folder, true);
        let path = blue_picture(&folder, "a.png", 50, 50);
        let brushes = e.app.shelf.brushes().len();
        // In the gallery, it is a tip as before.
        e.file_command(FileCommand::Dropped(vec![path.clone()]));
        assert!(e.adding.is_none());
        e.file_command(FileCommand::AddPicture(path.clone()));
        assert!(e.adding.is_none());

        let count = e.app.shelf.brushes().len();
        assert!(count >= brushes);
        e.new_canvas();
        e.file_command(FileCommand::Dropped(vec![path.clone(), path.clone()]));
        e.wait_for_picture();
        assert_eq!(e.app.shelf.brushes().len(), count);
        assert_eq!(e.layer_names(), ["Layer 1", "a"]);
        e.act(Action::Confirm);

        // It waits for the end of a stroke, and for the brush maker.
        e.file_command(FileCommand::AddPicture(path.clone()));
        e.app.in_maker = true;
        e.wait_for_picture();
        assert!(e.app.moving().is_none() && e.adding.is_some());
        assert_eq!(e.ui.notice_text(), None, "it is read");
        e.app.in_maker = false;
        assert!(e.can_place_picture());
        e.wait_for_picture();
        assert!(e.app.moving().is_some());
        e.act(Action::Abandon);

        // Another artwork does not get it.
        e.file_command(FileCommand::AddPicture(path.clone()));
        assert_eq!(e.ui.notice_text(), Some(READING));
        e.new_canvas();
        assert!(e.adding.is_none() && e.ui.notice_text() != Some(READING));
        while let Ok(message) = e.receiver.recv_timeout(Duration::from_millis(500)) {
            e.handle(message).unwrap();
        }
        e.wait_for_picture();
        assert_eq!(e.layer_names(), ["Layer 1"]);

        // Nothing changes if it cannot be read, or if there is no room.
        let bad = folder.0.join("bad.jpg");
        for content in [
            &b"\xff\xd8\xff\xe0 no"[..],
            b"hello",
            b"\0\0\0\x18ftypheic\0\0\0\0",
        ] {
            std::fs::write(&bad, content).unwrap();
            e.add(&bad);
            assert!(e.app.moving().is_none() && !e.is_unsaved());
            let notice = e.ui.notice_text().unwrap();
            assert!(notice.starts_with("Could not add bad.jpg: "), "{notice}");
        }
        e.add(&folder.0.join("gone.png"));
        assert!(e.adding.is_none());
        while e.layer_names().len() < LayerStack::MAX_LAYERS {
            e.app.layer(LayerOp::Add);
            e.update_canvas(Duration::ZERO);
        }
        e.add(&path);
        assert_eq!(e.ui.notice_text(), Some(TOO_MANY_LAYERS));
        assert!(e.app.moving().is_none());
    }

    #[test]
    fn nothing_is_overwritten_while_saving() {
        let folder = folder("hurry");
        let mut e = engine(&folder, true);
        e.new_canvas();
        e.draw_line();
        // Two versions are on their way when the program ends.
        e.file_request(FileRequest::ShowGallery);
        e.app.in_gallery = false;
        e.app.set_rgb([1.0, 0.0, 0.0]);
        e.draw_line();
        let paint = e.paint();
        e.file_request(FileRequest::Leave(Leave::New(small("", true))));
        e.finish_saving();
        drop(e);
        let mut e = engine(&folder, true);
        let old = e.gallery.as_ref().unwrap().artworks[0].path.clone();
        e.ask(FileRequest::Leave(Leave::Open(old.clone())));
        assert_eq!((e.names().len(), e.paint()), (1, paint));

        // Coming back under a name that another one is about to get.
        e.ask(FileRequest::Gallery(GalleryOp::Delete(old)));
        let gone = e.gallery.as_ref().unwrap().artworks[0].path.clone();
        e.new_canvas();
        e.app.set_rgb([0.0, 0.0, 1.0]);
        e.draw_line();
        e.file_request(FileRequest::ShowGallery);
        e.ask(FileRequest::Gallery(GalleryOp::Move(gone, None)));
        assert_eq!(e.names(), ["Untitled", "Untitled 2"]);
    }

    #[test]
    fn an_empty_canvas_does_not_hide_an_artwork() {
        let folder = folder("empty");
        let mut e = engine(&folder, true);
        e.new_canvas();
        e.draw_line();
        let paint = e.paint();
        e.ask(FileRequest::ShowGallery);
        let old = e.document.path.clone().unwrap();
        e.ask(FileRequest::Gallery(GalleryOp::Delete(old)));
        let gone = e.gallery.as_ref().unwrap().artworks[0].path.clone();
        e.new_canvas();
        e.ask(FileRequest::ShowGallery);
        // Someone else puts a file there.
        let path = e.document.path.clone().unwrap();
        std::fs::copy(&gone, &path).unwrap();
        e.ask(FileRequest::Leave(Leave::Open(path.clone())));
        assert_eq!(e.paint(), paint);
        // And takes it away again, but it is still on the canvas.
        std::fs::remove_file(&path).unwrap();
        e.ask(FileRequest::ShowGallery);
        e.ask(FileRequest::Leave(Leave::Open(path.clone())));
        assert!(e.is_unsaved() && e.paint() == paint);
        e.ask(FileRequest::ShowGallery);
        assert!(path.exists());
        // Broken by someone else, while the canvas still has it.
        std::fs::write(&path, b"oops").unwrap();
        e.ask(FileRequest::Leave(Leave::Open(path.clone())));
        assert!(!e.app.in_gallery && e.is_unsaved() && e.paint() == paint);
        e.ask(FileRequest::ShowGallery);
        assert_eq!(e.names(), ["Untitled", "Untitled", "Untitled 2"]);
        assert_eq!(std::fs::read(&path).unwrap(), b"oops");
        // Erased for good, it does not come back by itself.
        e.ask(FileRequest::Leave(Leave::Open(gone.clone())));
        e.ask(FileRequest::ShowGallery);
        e.ask(FileRequest::Gallery(GalleryOp::Erase(gone.clone())));
        e.finish_saving();
        assert!(!gone.exists() && e.document.path.is_none());
    }

    #[test]
    fn an_artwork_survives_its_folder() {
        let folder = folder("homeless");
        let mut e = engine(&folder, true);
        e.new_canvas();
        e.draw_line();
        e.ask(FileRequest::ShowGallery);
        e.ask(FileRequest::Gallery(GalleryOp::AddFolder("Pets".into())));
        let path = e.document.path.clone().unwrap();
        let op = GalleryOp::Move(path, Some("Pets".into()));
        e.ask(FileRequest::Gallery(op));
        std::fs::remove_dir_all(folder.0.join("gallery/Pets")).unwrap();
        e.ask(FileRequest::Leave(Leave::Open(
            e.document.path.clone().unwrap(),
        )));
        e.draw_line();
        e.new_canvas();
        assert_eq!((e.paint(), e.names().len()), (0, 1));
        assert!(folder.0.join("gallery/Untitled.icreate").exists());
    }

    #[test]
    fn a_double_click_in_the_gallery_does_not_paint() {
        let folder = folder("double");
        let mut e = engine(&folder, true);
        e.new_canvas();
        e.app.show_ui = false;
        let press = |e: &mut Engine, phases: &[Phase]| {
            for &phase in phases {
                e.input(InputEvent::Pointer(InputSample {
                    pointer_id: 1,
                    tool: Tool::Mouse,
                    phase,
                    button: PointerButton::Primary,
                    pos: Vec2::new(150.0, 100.0),
                    pressure: 1.0,
                    tilt: 0.0,
                    azimuth: 0.0,
                    timestamp: Duration::ZERO,
                }));
            }
            e.update_canvas(Duration::ZERO);
        };
        press(&mut e, &[Phase::Down, Phase::Up]);
        assert!(!e.is_unsaved());
        // This one never ends, for example because another window came up.
        press(&mut e, &[Phase::Down]);
        assert!(!e.app.is_drawing());
        e.arrived = Instant::now().checked_sub(DOUBLE_CLICK);
        press(&mut e, &[Phase::Down, Phase::Up]);
        assert!(e.is_unsaved() && !e.app.is_drawing());
    }

    #[test]
    fn a_picture_that_cannot_be_saved_is_not_given_up() {
        let folder = folder("full");
        let mut e = engine(&folder, true);
        e.new_canvas();
        e.draw_line();
        let paint = e.paint();
        // Nothing can be written there any more.
        let gallery = folder.0.join("gallery");
        std::fs::remove_dir_all(&gallery).unwrap();
        std::fs::write(&gallery, b"in the way").unwrap();
        e.new_canvas();
        assert_eq!(e.paint(), paint, "it went away");
        // Only if the user does not want it.
        assert!(e.ui.is_asking());
        e.finish_saving();
        drop(e);
        std::fs::remove_file(&gallery).unwrap();
        let mut e = engine(&folder, true);
        assert_eq!(e.paint(), paint);
        e.finish_saving();
        assert_eq!(e.names(), ["Untitled"]);
    }

    #[test]
    fn tablet_back_guard_and_shared_pen_record() {
        let folder = folder("tablet-engine");
        let mut e = engine(&folder, true);
        e.config.interface = Interface::Tablet;
        e.ui = AppUi::new(Interface::Tablet);
        e.ui.set_tablet_settings(crate::TabletSettings {
            hand: Some(crate::Hand::Right),
            ..Default::default()
        });
        let (sender, asked) = channel();
        e.config.on_request = Box::new(move |request| sender.send(request).unwrap());
        e.new_canvas();
        e.app.set_viewport(Vec2::new(1280.0, 800.0), 1.0);
        // Render once so the tablet tag has rects.
        let run_ui = |e: &mut Engine| {
            let layers = e.renderer.as_ref().unwrap().canvas.layers();
            let info = UiInfo {
                layers,
                undo_steps: 0,
                redo_steps: 0,
                document: "Untitled",
                unsaved: false,
                stats: None,
                gallery: None,
            };
            let mut frame = e.ui.run(&mut e.app, &info, 1.0);
            frame.textures.clear();
        };
        run_ui(&mut e);
        while e.ui.needs_run() {
            run_ui(&mut e);
        }
        e.file_request(FileRequest::ShowTimelapse);
        assert!(e.ui.needs_run(), "seen without another touch");
        assert!(e.ui.film.close());
        run_ui(&mut e);

        // Pen sample on the tag is taken by UI and still refreshes app.pen.last_seen.
        let menu = e.ui.find("menu").unwrap();
        e.input(InputEvent::Pointer(InputSample {
            pointer_id: 9,
            tool: Tool::Pen,
            phase: Phase::Down,
            button: PointerButton::Primary,
            pos: menu,
            pressure: 1.0,
            tilt: 0.0,
            azimuth: 0.0,
            timestamp: Duration::from_millis(500),
        }));
        assert_eq!(e.app.pen.last_seen, Some(Duration::from_millis(500)));
        e.input(InputEvent::Pointer(InputSample {
            pointer_id: 9,
            tool: Tool::Pen,
            phase: Phase::Up,
            button: PointerButton::Primary,
            pos: menu,
            pressure: 0.0,
            tilt: 0.0,
            azimuth: 0.0,
            timestamp: Duration::from_millis(520),
        }));
        // Back closes the opened Menu panel first.
        e.last_pen_at = None;
        run_ui(&mut e);
        e.file_command(FileCommand::Back);
        assert!(!e.app.in_gallery);

        // Back during an active stroke is ignored and does not end the stroke.
        e.app.handle(InputEvent::Pointer(InputSample {
            pointer_id: 9,
            tool: Tool::Pen,
            phase: Phase::Down,
            button: PointerButton::Primary,
            pos: Vec2::new(700.0, 400.0),
            pressure: 1.0,
            tilt: 0.0,
            azimuth: 0.0,
            timestamp: Duration::from_millis(600),
        }));
        assert!(e.app.is_drawing());
        e.file_command(FileCommand::Back);
        assert!(e.app.is_drawing() && !e.app.in_gallery);
        e.app.release_pointers();
        e.update_canvas(Duration::ZERO);

        // First Back on canvas stays and asks for confirmation; second leads to gallery.
        e.last_pen_at = None;
        e.file_command(FileCommand::Back);
        assert!(!e.app.in_gallery && asked.try_recv().is_err());
        e.file_command(FileCommand::Back);
        assert!(e.app.in_gallery && asked.try_recv().is_err());
        // From gallery, Back quits.
        e.file_command(FileCommand::Back);
        assert_eq!(asked.try_recv(), Ok(ShellRequest::Quit));
    }

    #[test]
    fn a_tip_can_be_drawn_on_the_canvas() {
        use crate::{SelectionOp, ToolMode};
        let folder = folder("tip");
        let mut e = engine(&folder, true);
        e.ask(FileRequest::Leave(Leave::New(small("White", true))));
        let round = e.app.shelf.brush().clone();
        e.file_request(FileRequest::TipFromCanvas);
        assert!(e.app.shelf.brush().tip.is_none(), "there is nothing yet");
        e.app.shelf.brush_mut().size = 10.0;
        // A flat line above a tall one.
        e.drag(&[(110.0, 40.0), (190.0, 40.0)]);
        e.drag(&[(150.0, 80.0), (150.0, 160.0)]);
        e.file_request(FileRequest::TipFromCanvas);
        let whole = e.app.shelf.brush().tip.clone().unwrap();
        e.app.act(Action::UseTool(ToolMode::Box));
        e.drag(&[(100.0, 60.0), (200.0, 180.0)]);
        assert!(e.app.has_selection);
        e.file_request(FileRequest::TipFromCanvas);
        let part = e.app.shelf.brush().tip.clone().unwrap();
        let paints = |tip: &TipImage, x: f32, y: f32| {
            let [x, y] = [x, y].map(|v| (v * tip.side() as f32) as usize);
            tip.levels()[0][y * tip.side() as usize + x] > 127
        };
        assert!(paints(&whole, 0.5, 0.9) && paints(&whole, 0.3, 0.04));
        assert!(paints(&part, 0.5, 0.9) && !paints(&part, 0.3, 0.04));
        e.act(Action::Selection(SelectionOp::Nothing));
        assert_ne!(*e.app.shelf.brush(), round);

        // The same file as a paper.
        let path = folder.0.join("paper.png");
        let file = std::fs::File::create(&path).unwrap();
        let mut encoder = png::Encoder::new(file, 2, 1);
        encoder.set_color(png::ColorType::Grayscale);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&[0, 255]).unwrap();
        writer.finish().unwrap();
        e.file_request(FileRequest::ChoosePaper);
        e.file_command(FileCommand::SetTip(path));
        let brush = e.app.shelf.brush();
        assert!(brush.grain > 0.0 && brush.grain_image.is_some() && brush.tip.is_some());
    }

    fn film(e: &mut Engine) -> Film {
        e.whole_film().recv().unwrap()
    }

    #[test]
    fn drawings_are_recorded_across_runs() {
        let folder = folder("timelapse");
        let mut e = engine(&folder, true);
        e.new_canvas();
        let mut i = 0;
        for _ in 0..3 {
            // What happens after each frame, and then while nothing else does.
            e.record();
            while e.timelapse.is_waiting() || e.timelapse.recorder.is_busy() {
                e.record();
                std::thread::sleep(Duration::from_millis(1));
            }
            e.draw_line();
            // The same line in the same colour would be nothing new.
            i += 1;
            e.app.set_rgb([i as f32 * 0.3, 0.0, 0.0]);
        }
        // The empty canvas, and each of the lines.
        assert_eq!(film(&mut e).len(), 4);
        e.ask(FileRequest::ShowGallery);
        let path = e.gallery.as_ref().unwrap().artworks[0].path.clone();
        e.new_canvas();
        assert!(film(&mut e).len() < 2, "that is another one");

        let mut e = engine(&folder, true);
        e.ask(FileRequest::Leave(Leave::Open(path.clone())));
        assert_eq!(film(&mut e).len(), 4);
        e.app.set_rgb([0.0, 1.0, 0.0]);
        e.draw_line();
        assert_eq!(film(&mut e).len(), 5);
        // Not any more.
        e.app.record_timelapse = false;
        e.app.set_rgb([0.0, 1.0, 1.0]);
        e.draw_line();
        assert_eq!(film(&mut e).len(), 5);
        e.app.record_timelapse = true;
        e.file_request(FileRequest::ForgetTimelapse);
        assert!(e.is_unsaved());
        assert_eq!(film(&mut e).len(), 1);
        e.ask(FileRequest::Save);
        assert_eq!(document_io::read_timelapse(&path).unwrap(), None);
    }

    /// Only counts.
    struct Pictures(PathBuf, usize);

    impl crate::VideoWriter for Pictures {
        fn picture(&mut self, _: &[u8]) -> Result<(), String> {
            self.1 += 1;
            Ok(())
        }

        fn finish(self: Box<Self>) -> Result<(), String> {
            std::fs::write(self.0, self.1.to_string()).map_err(|e| e.to_string())
        }
    }

    #[test]
    fn videos_are_made_in_the_background() {
        let folder = folder("video");
        let mut e = engine(&folder, true);
        let path = folder.0.join("a.mp4");
        e.new_canvas();
        e.make_video(path.clone());
        assert!(e.video.is_none(), "not on every system");
        e.config.video = Some(Arc::new(|plan| {
            assert_eq!(plan.width % 16 + plan.height % 16, 0);
            Ok(Box::new(Pictures(plan.path.clone(), 0)))
        }));
        e.draw_line();
        e.make_video(path.clone());
        assert!(e.video.is_some());
        while e.video.is_some() {
            let message = e.receiver.recv().unwrap();
            e.handle(message).unwrap();
        }
        // 15 seconds, and two more to look at it.
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "510");
        // Stopping leaves nothing behind, and does not end the next one.
        std::fs::remove_file(&path).unwrap();
        e.video_length = Length::Seconds60;
        e.make_video(path.clone());
        e.file_request(FileRequest::StopVideo);
        assert!(e.video.is_none() && e.ui.film.making.is_none());
        e.make_video(path.clone());
        while e.video.is_some() {
            let message = e.receiver.recv().unwrap();
            e.handle(message).unwrap();
        }
        assert!(path.exists());
    }

    #[test]
    fn lasso_fill_and_liquify_change_the_canvas() {
        let folder = folder("liquify");
        let mut e = engine(&folder, true);
        e.new_canvas();
        let press = |e: &mut Engine, points: &[(f32, f32)]| {
            for (i, &(x, y)) in points.iter().enumerate() {
                let phase = if i == 0 { Phase::Down } else { Phase::Move };
                e.app.handle(mouse(phase, x, y));
            }
        };
        (e.app.view.zoom, e.app.view.pan) = (1.0, Vec2::ZERO);
        let shape = [(50.0, 50.0), (150.0, 50.0), (150.0, 150.0), (50.0, 150.0)];
        e.app.act(Action::UseTool(ToolMode::LassoFill));
        press(&mut e, &shape);
        e.app.handle(mouse(Phase::Up, 50.0, 150.0));
        e.update_canvas(Duration::ZERO);
        let filled = e.paint();
        assert!((9_900..10_100).contains(&filled), "{filled}");
        // Mirrored, both at once, and one step to undo.
        e.app.act(Action::Undo);
        e.app.symmetry.kind = crate::SymmetryKind::LeftRight;
        press(
            &mut e,
            &[(20.0, 50.0), (70.0, 50.0), (70.0, 100.0), (20.0, 100.0)],
        );
        e.app.handle(mouse(Phase::Up, 20.0, 100.0));
        e.update_canvas(Duration::ZERO);
        let both = e.paint();
        assert!((4_900..5_100).contains(&both), "{both}");
        e.app.act(Action::Undo);
        e.app.act(Action::Redo);
        e.update_canvas(Duration::ZERO);
        assert_eq!(e.paint(), both);
        e.app.symmetry.kind = crate::SymmetryKind::Off;
        e.app.lasso_erases = true;
        press(
            &mut e,
            &[(0.0, 0.0), (150.0, 0.0), (150.0, 200.0), (0.0, 200.0)],
        );
        e.app.handle(mouse(Phase::Up, 0.0, 200.0));
        e.update_canvas(Duration::ZERO);
        assert!((2_400..2_600).contains(&e.paint()), "{}", e.paint());

        // The other square is around (255, 75). It grows as long as the pen is down.
        e.app.act(Action::UseTool(ToolMode::Liquify));
        e.app.active_brush_mut().size = 180.0;
        e.app.liquify = brush_engine::WarpKind::Grow;
        let before = e.paint();
        let mut sizes = Vec::new();
        for time in [10, 30] {
            press(&mut e, &[(255.0, 75.0)]);
            for _ in 0..time {
                assert!(e.app.hold(Duration::from_millis(16)));
                e.update_canvas(Duration::ZERO);
            }
            e.app.handle(mouse(Phase::Up, 255.0, 75.0));
            assert!(!e.app.hold(Duration::from_millis(16)));
            e.update_canvas(Duration::ZERO);
            sizes.push(e.paint());
            e.app.act(Action::Undo);
            e.update_canvas(Duration::ZERO);
            assert_eq!(e.paint(), before);
        }
        let grown = before + 300 < sizes[0] && sizes[0] + 500 < sizes[1];
        assert!(grown, "{before} {sizes:?}");
    }

    #[test]
    fn adjusted_colours_are_kept_whichever_way_it_ends() {
        use crate::ToolMode;
        let folder = folder("adjust");
        let mut e = engine(&folder, true);
        e.new_canvas();
        e.act(Action::UseTool(ToolMode::Adjust));
        assert_eq!(e.app.mode(), ToolMode::Paint);
        assert!(e.app.take_notice().is_some(), "there is no paint yet");
        e.app.set_rgb([1.0, 0.0, 0.0]);
        e.draw_line();
        // Does not touch the canvas, unlike looking at its pixels.
        let is_adjusting = |e: &Engine| {
            let canvas = &e.renderer.as_ref().unwrap().canvas;
            assert_eq!(canvas.is_adjusting(), e.app.adjusting().is_some());
            canvas.is_adjusting()
        };
        let steps = |e: &Engine| e.renderer.as_ref().unwrap().canvas.memory_use().undo_steps;
        let start = |e: &mut Engine| {
            e.act(Action::UseTool(ToolMode::Adjust));
            assert!(is_adjusting(e) && e.dirty && e.ui.needs_run());
            e.app.adjusting_mut().unwrap().adjustment.hue = 120.0;
            e.dirty = false;
            e.update_canvas(Duration::ZERO);
            assert!(is_adjusting(e) && !e.dirty, "no frames without a reason");
        };
        let red = e.pixels();
        let before = steps(&e);

        // Nothing is recorded or saved until it is decided.
        e.ask(FileRequest::Save);
        let recorded = film(&mut e).len();
        start(&mut e);
        assert!(!e.can_record() && e.autosave_due().is_none() && !e.is_unsaved());
        e.record();
        e.app.adjusting_mut().unwrap().original = true;
        e.act(Action::Confirm);
        assert!(!is_adjusting(&e) && e.can_record() && e.is_unsaved());
        assert!(e.autosave_due().is_some());
        assert_eq!(steps(&e), before + 1);
        let green = e.pixels();
        assert_ne!(green, red);
        assert_eq!(film(&mut e).len(), recorded + 1);
        e.act(Action::Undo);
        assert_eq!(e.pixels(), red);

        for action in [Action::Abandon, Action::Undo] {
            start(&mut e);
            e.act(action);
            assert!(!is_adjusting(&e));
            assert_eq!((e.pixels() == red, steps(&e)), (true, before));
        }
        // Keeping no change is no step either, and leaves redo alone.
        e.act(Action::UseTool(ToolMode::Adjust));
        e.act(Action::Confirm);
        assert_eq!(steps(&e), before);
        e.act(Action::Redo);
        assert_eq!(e.pixels(), green);
        e.act(Action::Undo);
        // Redo while adjusting keeps the colours, and then there is nothing to redo.
        start(&mut e);
        e.act(Action::Redo);
        assert!(!is_adjusting(&e));
        assert_eq!((e.pixels() == green, steps(&e)), (true, before + 1));
        e.act(Action::Undo);

        // In the same moment: started, and something else.
        e.app.act(Action::UseTool(ToolMode::Adjust));
        e.app.act(Action::UseTool(ToolMode::Move));
        e.update_canvas(Duration::ZERO);
        assert!(!is_adjusting(&e) && e.app.moving().is_some());
        e.act(Action::Abandon);
        for op in [LayerOp::Add, LayerOp::Flip { vertical: false }] {
            start(&mut e);
            e.app.layer(op);
            e.update_canvas(Duration::ZERO);
            assert!(!is_adjusting(&e));
            assert_eq!(steps(&e), before + 2);
            e.act(Action::Undo);
            assert_eq!(e.pixels(), green);
            e.act(Action::Undo);
            assert_eq!(e.pixels(), red);
        }
        // The app goes out of sight.
        start(&mut e);
        e.handle(Message::Pause).unwrap();
        assert!(!is_adjusting(&e) && !e.is_unsaved());
        assert_eq!(e.pixels(), green);
        e.act(Action::Undo);
        // Leaving keeps it too.
        start(&mut e);
        e.ask(FileRequest::ShowGallery);
        assert!(!is_adjusting(&e));
        let path = e.document.path.clone().unwrap();
        e.finish_saving();
        drop(e);
        let mut e = engine(&folder, true);
        e.ask(FileRequest::Leave(Leave::Open(path)));
        assert_eq!(e.pixels(), green);
    }

    /// Runs frames until nothing asks for another one. Returns how many.
    fn layer_frames(e: &mut Engine) -> usize {
        for count in 0..100 {
            if !e.dirty && !e.ui.needs_run() {
                return count;
            }
            e.dirty = false;
            let canvas = &e.renderer.as_ref().unwrap().canvas;
            let info = UiInfo {
                layers: canvas.layers(),
                undo_steps: 0,
                redo_steps: 0,
                document: "",
                unsaved: false,
                stats: None,
                gallery: None,
            };
            e.ui.run(&mut e.app, &info, 1.0).textures.clear();
            e.update_canvas(Duration::ZERO);
            e.update_layer_pictures();
            if count > 10 {
                // Something may be sliding open, which goes by the clock.
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        panic!("the layers panel never comes to rest");
    }

    fn layer_picture(e: &Engine) -> Option<Vec<u8>> {
        let renderer = e.renderer.as_ref().unwrap();
        let active = renderer.canvas.layers().active().id;
        Some(renderer.preview_pixels(active)?.1)
    }

    #[test]
    fn layer_pictures_follow_the_canvas_and_then_rest() {
        let folder = folder("layer-pictures");
        let mut e = engine(&folder, true);
        e.new_canvas();
        e.app.set_viewport(Vec2::new(900.0, 700.0), 1.0);
        (e.app.view.zoom, e.app.view.pan) = (1.0, Vec2::ZERO);
        e.drag(&[(50.0, 50.0), (100.0, 100.0)]);
        layer_frames(&mut e);
        assert_eq!(layer_picture(&e), None, "nobody looks at it");

        e.ui.open = Some(crate::ui::Panel::Layers);
        e.ui.invalidate();
        assert!(layer_frames(&mut e) < 10);
        let first = layer_picture(&e).expect("the panel is open");
        let revision = e.renderer.as_ref().unwrap().canvas.revision();

        // Only once the stroke is over, but then without anything else happening.
        e.app.handle(mouse(Phase::Down, 200.0, 50.0));
        e.app.handle(mouse(Phase::Move, 250.0, 150.0));
        e.dirty = true;
        layer_frames(&mut e);
        assert!(layer_picture(&e).as_ref() == Some(&first));
        assert!(e.pictures_wait);
        e.app.handle(mouse(Phase::Up, 250.0, 150.0));
        e.dirty = true;
        assert!(layer_frames(&mut e) < 10);
        let second = layer_picture(&e).unwrap();
        assert!(second != first && !e.pictures_wait);
        let canvas = &e.renderer.as_ref().unwrap().canvas;
        assert_eq!(canvas.revision(), revision + 1);
        assert_eq!(canvas.memory_use().undo_steps, 2);

        e.app.act(Action::Undo);
        e.dirty = true;
        layer_frames(&mut e);
        assert!(layer_picture(&e) == Some(first));

        // Another document, whose layer has the same id.
        e.new_canvas();
        assert_eq!(e.renderer.as_ref().unwrap().previews().count(), 0);
        assert!(layer_frames(&mut e) < 10);
        assert_eq!(layer_picture(&e), None);
    }

    /// Everything that is undecided for a while, one after the other and in each other's way.
    #[test]
    fn new_tools_get_along() {
        let folder = folder("get-along");
        let mut e = engine(&folder, true);
        e.new_canvas();
        e.app.set_viewport(Vec2::new(900.0, 700.0), 1.0);
        e.app.set_rgb([1.0, 0.0, 0.0]);
        e.draw_line();
        e.ui.open = Some(crate::ui::Panel::Layers);
        e.ui.invalidate();
        layer_frames(&mut e);
        let steps = |e: &Engine| e.renderer.as_ref().unwrap().canvas.memory_use().undo_steps;
        let size = |e: &Engine| e.renderer.as_ref().unwrap().canvas.size();
        let (line, count, whole) = (e.pixels(), steps(&e), size(&e));
        let first = layer_picture(&e).unwrap();

        // No picture of colours that are not decided, but one as soon as they are.
        e.act(Action::UseTool(ToolMode::Adjust));
        e.app.adjusting_mut().unwrap().adjustment.hue = 120.0;
        e.update_canvas(Duration::ZERO);
        e.dirty = true;
        e.ui.invalidate();
        layer_frames(&mut e);
        assert!(layer_picture(&e).as_ref() == Some(&first) && e.pictures_wait);
        // Cropping keeps the colours, and undo takes back one thing at a time.
        e.act(Action::UseTool(ToolMode::Crop));
        assert!(e.app.adjusting().is_none() && e.app.crop().is_some());
        assert_eq!(steps(&e), count + 1);
        let green = e.pixels();
        assert_ne!(green, line);
        e.app
            .crop_mut()
            .unwrap()
            .set_frame([glam::IVec2::new(-20, 10), glam::IVec2::new(200, 150)]);
        e.act(Action::Confirm);
        assert_eq!(size(&e), CanvasSize::new(220, 140));
        assert_eq!((e.app.canvas, steps(&e)), (size(&e), count + 2));
        e.dirty = true;
        layer_frames(&mut e);
        assert!(layer_picture(&e).unwrap() != first && !e.pictures_wait);

        // A picture that arrives while the frame of the next crop is there.
        e.act(Action::UseTool(ToolMode::Crop));
        e.add(&blue_picture(&folder, "blue.png", 40, 30));
        assert!(e.app.crop().is_none() && e.app.moving().is_some());
        assert_eq!(e.app.mode(), ToolMode::Move);
        // Adjusting puts it down first, and is about the picture.
        e.act(Action::UseTool(ToolMode::Adjust));
        assert!(e.app.moving().is_none() && e.app.adjusting().is_some());
        e.app.adjusting_mut().unwrap().adjustment.hue = 60.0;
        // And one that arrives while adjusting keeps the colours.
        e.add(&blue_picture(&folder, "blue.png", 40, 30));
        assert!(e.app.adjusting().is_none() && e.app.moving().is_some());
        e.app.resize(CanvasSize::new(440, 280));
        e.update_canvas(Duration::ZERO);
        assert!(e.app.moving().is_none());
        assert_eq!(
            e.renderer.as_ref().unwrap().canvas.layers().layers().len(),
            3
        );
        assert_eq!(
            (size(&e), steps(&e)),
            (CanvasSize::new(440, 280), count + 6)
        );
        let last = e.pixels();

        for _ in 0..5 {
            e.act(Action::Undo);
        }
        assert_eq!((size(&e), e.pixels() == green), (whole, true));
        e.act(Action::Undo);
        assert_eq!((e.app.canvas, e.pixels() == line), (whole, true));
        for _ in 0..6 {
            e.act(Action::Redo);
        }
        assert_eq!(
            (size(&e), e.pixels() == last),
            (CanvasSize::new(440, 280), true)
        );
        e.dirty = true;
        assert!(layer_frames(&mut e) < 10);
        // It is all in the file.
        e.ask(FileRequest::ShowGallery);
        let path = e.document.path.clone().unwrap();
        e.finish_saving();
        drop(e);
        let mut e = engine(&folder, true);
        e.ask(FileRequest::Leave(Leave::Open(path)));
        assert_eq!(
            (size(&e), e.pixels() == last),
            (CanvasSize::new(440, 280), true)
        );
    }

    /// A picture that is ready while a window is open, or while something else is chosen.
    #[test]
    fn pictures_wait_for_open_windows() {
        let folder = folder("photo-windows");
        let mut e = engine(&folder, true);
        e.new_canvas();
        e.draw_line();
        let path = blue_picture(&folder, "a.png", 50, 50);
        // Otherwise the new size would put it down before anyone saw it.
        e.app.asks_for_size = true;
        e.ui.invalidate();
        layer_frames(&mut e);
        e.add(&path);
        assert!(e.app.moving().is_none() && e.adding.is_some());
        assert!(!e.can_place_picture(), "no frames without a reason");
        assert!(e.ui.go_back());
        e.app.resize(CanvasSize::new(600, 400));
        assert!(e.can_place_picture());
        e.wait_for_picture();
        assert!(e.app.moving().is_some() && e.size() == CanvasSize::new(600, 400));
        e.act(Action::Abandon);
        // Saving a video would do the same, and Escape would throw it away.
        e.file_request(FileRequest::ShowTimelapse);
        e.add(&path);
        e.file_request(FileRequest::SaveVideo(Length::All));
        assert!(e.app.moving().is_none() && e.adding.is_some());
        assert!(e.ui.go_back());
        e.wait_for_picture();
        assert!(e.app.moving().is_some());
    }

    #[test]
    fn tools_chosen_in_the_same_moment_work() {
        let folder = folder("same-moment");
        let mut e = engine(&folder, true);
        e.new_canvas();
        e.draw_line();
        e.app.act(Action::UseTool(ToolMode::Move));
        e.app.act(Action::UseTool(ToolMode::Adjust));
        e.update_canvas(Duration::ZERO);
        let canvas = &e.renderer.as_ref().unwrap().canvas;
        assert!(canvas.is_adjusting() && !canvas.is_moving());
        assert!(e.app.adjusting().is_some() && e.app.moving().is_none());
        assert_eq!(e.app.mode(), ToolMode::Adjust);
    }

    fn mouse(phase: Phase, x: f32, y: f32) -> InputEvent {
        InputEvent::Pointer(InputSample {
            pointer_id: 1,
            tool: Tool::Mouse,
            phase,
            button: PointerButton::Primary,
            pos: Vec2::new(x, y),
            pressure: 1.0,
            tilt: 0.0,
            azimuth: 0.0,
            timestamp: Duration::ZERO,
        })
    }

    impl Engine {
        fn size(&self) -> CanvasSize {
            self.renderer.as_ref().unwrap().canvas.size()
        }

        /// Crop with the mouse, by dragging the lower right corner to a place on the canvas.
        fn crop_to(&mut self, x: f32, y: f32) {
            self.act(Action::UseTool(ToolMode::Crop));
            let size = Vec2::new(self.app.canvas.width as f32, self.app.canvas.height as f32);
            let places = [size, Vec2::new(x, y)];
            let points = places
                .map(|p| self.app.view.to_screen(p))
                .map(|p| (p.x, p.y));
            self.drag(&points);
        }

        fn wait_for_film(&mut self) {
            self.record();
            while self.timelapse.is_waiting() || self.timelapse.recorder.is_busy() {
                self.record();
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }

    #[test]
    fn a_cropped_canvas_is_saved_opened_and_recorded() {
        let folder = folder("crop");
        let mut e = engine(&folder, true);
        e.new_canvas();
        e.app.set_viewport(Vec2::new(900.0, 700.0), 1.0);
        e.wait_for_film();
        let line = |e: &mut Engine, y: f32| {
            let points = [(10.0, y), (90.0, y)].map(|(x, y)| {
                let p = e.app.view.to_screen(Vec2::new(x, y));
                (p.x, p.y)
            });
            e.drag(&points);
        };
        line(&mut e, 50.0);
        e.wait_for_film();
        let (before, all) = (e.pixels(), e.size());

        // Nothing happens to it until it is done.
        e.crop_to(120.0, 80.0);
        assert!(e.app.crop().unwrap().is_changed());
        assert_eq!((e.size(), e.pixels() == before), (all, true));
        e.act(Action::Abandon);
        e.crop_to(120.0, 80.0);
        e.act(Action::Confirm);
        let small = CanvasSize::new(120, 80);
        assert_eq!((e.size(), e.app.canvas), (small, small));
        assert!(e.app.crop().is_none() && e.is_unsaved());
        let cut = e.pixels();
        for (cut, before) in cut.chunks(120 * 4).zip(before.chunks(300 * 4)) {
            assert!(cut == &before[..120 * 4]);
        }
        e.wait_for_film();

        // Undo changes the size as well, and can be on its way at the same time.
        e.act(Action::Undo);
        assert_eq!((e.app.canvas, e.pixels() == before), (all, true));
        e.app.act(Action::Redo);
        e.app.act(Action::Undo);
        e.act(Action::Redo);
        assert_eq!((e.app.canvas, e.pixels() == cut), (small, true));
        e.app.set_rgb([1.0, 0.0, 0.0]);
        line(&mut e, 20.0);
        let red = e.pixels();
        e.app.resize(CanvasSize::new(240, 160));
        e.update_canvas(Duration::ZERO);
        let large = e.pixels();
        assert_eq!(large.len(), red.len() * 4);
        assert!(!e.app.has_selection);
        e.wait_for_film();
        let steps = film(&mut e).len();
        // The empty canvas, the line, the crop, and all since then.
        assert_eq!(steps, 4);
        e.ask(FileRequest::ShowGallery);
        let artwork = &e.gallery.as_ref().unwrap().artworks[0];
        assert_eq!(artwork.size, CanvasSize::new(240, 160));
        let path = artwork.path.clone();
        drop(e);

        let mut e = engine(&folder, true);
        e.ask(FileRequest::Leave(Leave::Open(path.clone())));
        assert_eq!(e.app.canvas, CanvasSize::new(240, 160));
        assert!(e.pixels() == large);
        let old = film(&mut e);
        // It began with 300 x 200, and goes on in that.
        assert_eq!((old.len(), old.size()), (steps, (300, 200)));
        e.draw_line();
        let film = film(&mut e);
        assert_eq!((film.len(), film.size()), (steps + 1, (300, 200)));
        let mut shown = 0;
        film.play(steps + 1, |_, rgb| {
            assert_eq!(rgb.len(), 300 * 200 * 3);
            shown += 1;
            true
        });
        assert_eq!(shown, steps + 1);
    }

    #[test]
    fn a_file_on_its_way_keeps_the_size_it_had() {
        let folder = folder("crop-saving");
        let file = folder.0.join("copy.icreate");
        let mut e = engine(&folder, true);
        e.new_canvas();
        e.draw_line();
        let before = e.pixels();
        e.file_command(FileCommand::SaveAs(file.clone()));
        assert!(e.saver.is_busy());
        e.app.resize(CanvasSize::new(100, 900));
        e.update_canvas(Duration::ZERO);
        assert_eq!(e.app.canvas, CanvasSize::new(100, 900));
        assert!(e.saver.is_busy());
        e.finish_jobs();
        assert!(e.is_unsaved());
        // And one that is saved automatically has the new one.
        e.act(Action::UseTool(ToolMode::Crop));
        e.autosave();
        e.finish_jobs();
        assert!(e.app.crop().is_some(), "nobody asked for that");
        let kept = e.document.path.clone().unwrap();
        e.ask(FileRequest::Leave(Leave::Open(file)));
        assert_eq!(e.app.canvas, CanvasSize::new(300, 200));
        assert!(e.app.crop().is_none());
        assert!(e.pixels() == before);
        e.ask(FileRequest::Leave(Leave::Open(kept)));
        assert_eq!(e.app.canvas, CanvasSize::new(100, 900));
    }

    #[test]
    fn going_back_leaves_the_crop_first() {
        let folder = folder("crop-back");
        let mut e = engine(&folder, true);
        e.new_canvas();
        e.act(Action::Selection(SelectionOp::All));
        e.crop_to(100.0, 100.0);
        e.file_command(FileCommand::Back);
        assert!(e.app.crop().is_none() && !e.app.in_gallery);
        // Being away for a moment is no reason to lose it.
        e.crop_to(100.0, 100.0);
        let crop = e.app.crop().copied();
        e.handle(Message::Pause).unwrap();
        assert_eq!(e.app.crop().copied(), crop);
        e.ask(FileRequest::ShowGallery);
        assert!(e.app.crop().is_none() && e.app.in_gallery);
        assert_eq!(e.size(), CanvasSize::new(300, 200));
    }

    /// Merging layers, as without memory, would not help.
    #[test]
    fn strokes_that_mix_too_much_say_what_to_do() {
        let folder = folder("stroke-cut");
        let mut e = engine(&folder, true);
        e.config.budget.gpu_tiles = 700;
        e.new_canvas();
        e.app.resize(CanvasSize::new(17 * 256, 17 * 256));
        e.update_canvas(Duration::ZERO);
        let brush = brush_engine::Brush {
            size: 9000.0,
            mixing: 0.5,
            ..brush_engine::Brush::default()
        };
        let mut dabs = Vec::new();
        let mut stroke = brush_engine::Stroke::new(brush.clone(), 1);
        let point = brush_engine::StrokePoint {
            pos: Vec2::splat(2176.0),
            pressure: 1.0,
            tilt: 0.0,
            azimuth: 0.0,
            time: 0.0,
            speed: 0.0,
        };
        stroke.push(point, &mut dabs);
        stroke.finish(&mut dabs);
        assert_eq!(e.size(), CanvasSize::new(4352, 4352));
        let r = e.renderer.as_mut().unwrap();
        r.canvas
            .begin_stroke(&r.gpu, brush.paint([1.0, 0.0, 0.0], false));
        r.canvas.add_dabs(&dabs);
        r.canvas.end_stroke(&r.gpu);
        e.update_canvas(Duration::ZERO);
        let notice = e.ui.notice_text().unwrap_or_default();
        assert!(notice.contains("mixes colours"), "{notice:?}");
    }

    #[test]
    fn sizes_without_memory_are_refused_kindly() {
        let folder = folder("crop-memory");
        let mut e = engine(&folder, true);
        e.new_canvas();
        e.app.selection(SelectionOp::All);
        e.update_canvas(Duration::ZERO);
        e.app.selection(SelectionOp::Fill);
        e.update_canvas(Duration::ZERO);
        let before = e.pixels();
        // Far more tiles than there are.
        e.app.resize(CanvasSize::new(8000, 8000));
        e.update_canvas(Duration::ZERO);
        assert_eq!(e.app.canvas, CanvasSize::new(300, 200));
        assert!(e.pixels() == before && e.app.has_selection);
        let renderer = e.renderer.as_mut().unwrap();
        assert!(!renderer.canvas.take_ran_out(), "there was a message");
        assert!(e.ui.notice().unwrap().contains("this size"));
    }

    #[test]
    fn guides_belong_to_the_artwork_and_are_never_painted() {
        use crate::GuideKind;
        let folder = folder("guides");
        let mut e = engine(&folder, true);
        e.new_canvas();
        e.app.set_guide(GuideKind::Perspective);
        assert!(!e.is_unsaved(), "nothing is painted yet");
        e.app.guides.set_snap(false);
        e.draw_line();
        let pixels = e.pixels();
        e.ask(FileRequest::Save);
        let path = e.document.path.clone().unwrap();
        let pictures = |e: &mut Engine| {
            let recorded = film(e).len();
            let read = |large| document_io::read_preview(&path, large).unwrap().rgba;
            (read(false), read(true), recorded)
        };
        let with = pictures(&mut e);
        e.app.set_guide(GuideKind::Off);
        e.update_canvas(Duration::ZERO);
        e.ask(FileRequest::Save);
        assert!(e.pixels() == pixels, "they would be in exported pictures");
        assert!(pictures(&mut e) == with);

        // They are kept even if nothing else changes.
        e.app.set_guide(GuideKind::Circle);
        assert!(e.is_unsaved() && e.autosave_due().is_some());
        let circle = e.app.guides;
        e.new_canvas();
        assert!(!e.app.guides.is_on() && !e.is_unsaved());
        e.ask(FileRequest::Leave(Leave::Open(path.clone())));
        assert_eq!(e.app.guides, circle);
        assert!(!e.is_unsaved(), "opening it changes nothing");
        assert!(e.pixels() == pixels);

        // Undo brings them back to where they were on the picture.
        e.app.layer(LayerOp::Flip { vertical: false });
        e.update_canvas(Duration::ZERO);
        assert_ne!(e.app.guides, circle);
        e.act(Action::Undo);
        assert_eq!(e.app.guides, circle);
        e.app.resize(CanvasSize::new(600, 400));
        e.update_canvas(Duration::ZERO);
        assert_ne!(e.app.guides, circle);
        e.act(Action::Undo);
        assert_eq!(e.app.guides, circle);

        // The gallery comes after leaving that.
        e.app.move_guide();
        e.update_canvas(Duration::ZERO);
        e.file_command(FileCommand::Back);
        assert!(!e.app.is_moving_guide() && !e.app.in_gallery);
        e.app.set_guide(GuideKind::Rays);
        e.app.move_guide();
        e.ask(FileRequest::ShowGallery);
        assert!(!e.app.is_moving_guide() && e.app.in_gallery);
        drop(e);
        let meta = document_io::read_meta(&path).unwrap();
        let guides = Guides::from_note(&meta.note.unwrap()).unwrap();
        assert_eq!(guides.kind, GuideKind::Rays);
    }

    #[test]
    fn the_session_remembers_guides_and_older_ones_have_none() {
        let folder = folder("guides-session");
        let mut e = engine(&folder, false);
        e.app.set_guide(crate::GuideKind::Grid);
        e.draw_line();
        let guides = e.app.guides;
        e.save_everything();
        drop(e);
        let mut e = engine(&folder, false);
        assert_eq!(e.app.guides, guides);
        e.app.guides = Guides::new(e.app.canvas);
        e.draw_line();
        e.save_everything();
        drop(e);
        // Just what it always said.
        let meta = document_io::read_meta(&folder.0.join("session.icreate")).unwrap();
        assert_eq!(meta.note.as_deref(), Some("unsaved\n\n"));
        assert!(!engine(&folder, false).app.guides.is_on());
    }

    #[test]
    fn a_guide_asks_for_no_frames_of_its_own() {
        let folder = folder("guides-idle");
        let mut e = engine(&folder, true);
        e.new_canvas();
        for kind in [crate::GuideKind::Perspective, crate::GuideKind::Grid] {
            e.app.set_guide(kind);
            for moving in [false, true] {
                if moving {
                    e.app.move_guide();
                }
                e.ui.invalidate();
                assert!(layer_frames(&mut e) < 20);
            }
        }
    }
}
