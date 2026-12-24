use crate::files::{self, Document, Done, Saver, Stamp, Target};
use crate::import::{self, import};
use crate::shelf::ShelfKeeper;
use crate::{
    App, AppUi, CanvasOp, FileCommand, FileRequest, FrameStats, InputEvent, LayerOp, Leave,
    ShellRequest, StatsInfo, Summary, ToolMode, UiInfo, fill_test_layers,
};
use brush_io::BrushId;
use core_engine::{CanvasSize, InputSample, Phase, PointerButton, Tool};
use glam::Vec2;
use gpu_renderer::{
    Acquired, GpuCanvas, GpuContext, PresentPreference, Renderer, TileBudget, WindowSurface, wgpu,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender, channel, sync_channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const STATS_INTERVAL: Duration = Duration::from_millis(250);
/// Save automatically once nothing has happened for this long...
const AUTOSAVE_PAUSE: Duration = Duration::from_secs(2);
/// ...but not more often than this.
const AUTOSAVE_INTERVAL: Duration = Duration::from_secs(30);
const BENCH_WARM_UP: Duration = Duration::from_millis(500);

pub struct EngineConfig {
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
    /// A folder for brushes and palettes. They are only written there if there is a `session`,
    /// so that several windows do not get in each other's way.
    pub brushes: Option<PathBuf>,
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
    File(FileCommand),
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
        let thread = std::thread::Builder::new()
            .name("render".into())
            .spawn(move || Engine::new(instance, config, receiver).run())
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
    receiver: Receiver<Message>,
    config: EngineConfig,
    app: App,
    ui: AppUi,
    renderer: Option<Renderer>,
    active: Option<Active>,
    stats: FrameStats,
    /// When the numbers in the overlay were last updated.
    stats_drawn: Option<Instant>,
    /// Something in the overlay changed since then.
    stats_stale: bool,
    /// The interface has to be drawn again at a new size.
    ui_lost: bool,
    bench: Option<Bench>,
    document: Document,
    saver: Saver,
    shelf_keeper: Option<ShelfKeeper>,
    /// Waiting for the user to choose a picture.
    tip_for: Option<BrushId>,
    /// The canvas revision in the session file.
    session_revision: u64,
    last_autosave: Instant,
    /// To be done once the document is saved.
    after_save: Option<Leave>,
    last_input: Instant,
    /// The stroke on screen extends past the last sample.
    predicting: bool,
    dirty: bool,
    running: bool,
}

impl Engine {
    fn new(instance: wgpu::Instance, config: EngineConfig, receiver: Receiver<Message>) -> Self {
        Self {
            instance,
            receiver,
            app: App::new(config.canvas),
            ui: AppUi::default(),
            renderer: None,
            active: None,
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
            config,
            document: Document::default(),
            saver: Saver::default(),
            shelf_keeper: None,
            tip_for: None,
            session_revision: 0,
            last_autosave: Instant::now(),
            after_save: None,
            last_input: Instant::now(),
            predicting: false,
            dirty: false,
            running: true,
        }
    }

    fn run(mut self) {
        self.open_shelf();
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
        if self.saver.is_busy() {
            self.pump_saver();
            return Ok(());
        }
        self.keep_shelf();
        let ui_shown = self.active.is_some() && self.app.show_ui;
        let ui_due = self.ui.due().filter(|_| ui_shown);
        let autosave_due = self.autosave_due();
        if autosave_due.is_some_and(|due| due <= Instant::now()) {
            self.save_session();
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
                self.dirty = true;
            }
            Message::File(command) => self.file_command(command),
            Message::Shutdown => {
                self.destroy_surface();
                self.finish_saving();
                self.running = false;
            }
        }
        Ok(())
    }

    fn input(&mut self, event: InputEvent) {
        self.last_input = Instant::now();
        // Even once hidden, the interface has to see the end of what started on it.
        let taken = (self.app.show_ui || self.ui.is_holding())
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
        if !taken {
            self.dirty |= self.app.handle(event);
        }
        self.dirty |= self.app.show_ui && self.ui.needs_run();
    }

    fn create_surface(
        &mut self,
        surface: wgpu::Surface<'static>,
        info: SurfaceInfo,
    ) -> Result<(), String> {
        self.destroy_surface();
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
        self.app.release_pointers();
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
                // Typically an occluded window. Don't spin; stay dirty and retry shortly.
                self.pause_stats();
                if let Ok(message) = self.receiver.recv_timeout(Duration::from_millis(16)) {
                    self.handle(message)?;
                }
                return Ok(());
            }
            Acquired::Lost => return Err("the window surface was lost".into()),
        };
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
        self.run_ui();
        self.update_canvas(if moving {
            // When this frame will be seen.
            refresh * self.config.frame_latency
        } else {
            Duration::ZERO
        });
        // Saving would end a stroke, so that waits. The frame that ends it comes by here too.
        if !self.app.is_drawing() {
            for request in self.app.take_file_requests() {
                self.file_request(request);
            }
        }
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
        if self.saver.is_busy() && !self.app.is_drawing() {
            self.pump_saver();
        }
        match deferred {
            Some(message) => self.handle(message),
            None => Ok(()),
        }
    }

    /// Bring the canvas up to date with the app, predicting the stroke `ahead`.
    fn update_canvas(&mut self, ahead: Duration) {
        let ops = self.app.take_ops();
        let Some(renderer) = &mut self.renderer else {
            return;
        };
        let (gpu, canvas) = (&renderer.gpu, &mut renderer.canvas);
        // Undo, colours and layers all show in the interface.
        if ops.iter().any(|op| !matches!(op, CanvasOp::Dabs(_))) {
            self.ui.invalidate();
            self.dirty = true;
        }
        let mut warning = None;
        for op in ops {
            match op {
                CanvasOp::Begin(paint) => canvas.begin_stroke(gpu, paint),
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
            }
        }
        canvas.set_tail(self.app.tail(ahead));
        canvas.flush_stroke(gpu);
        canvas.maintain(gpu);
        self.app.layer_visible = canvas.layers().active().visible;
        if canvas.take_ran_out() {
            warning = Some("Out of graphics memory. Merge or delete layers to go on");
        }
        warning.into_iter().for_each(|text| self.warn(text));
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
        if !self.app.show_ui {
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
        let memory = renderer.canvas.memory_use();
        let (gpu, present_mode) = (
            renderer.gpu.describe(),
            format!("{:?}", active.surface.present_mode()),
        );
        let info = UiInfo {
            layers: renderer.canvas.layers(),
            undo_steps: memory.undo_steps,
            redo_steps: memory.redo_steps,
            document: &self.document.name(),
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
        let frame = self.ui.run(&mut self.app, &info, pixels_per_point);
        renderer.update_ui(active.surface.size(), frame);
        self.ui_lost = false;
        if show_stats {
            self.stats_drawn = Some(Instant::now());
            self.stats_stale = false;
        }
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
            self.app.show_ui,
        );
    }

    fn file_request(&mut self, request: FileRequest) {
        self.after_save = None;
        let name = self.document.name();
        match request {
            FileRequest::Leave(leave) => {
                if self.is_unsaved() {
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
            FileRequest::Save => match self.document.path.clone() {
                Some(path) if !self.saver.is_saving(&path) && self.document.was_replaced() => {
                    self.warn(format!("{name} was changed by another program"));
                    self.file_request(FileRequest::SaveAs);
                }
                Some(path) => self.save(Target::Document(path)),
                None => self.file_request(FileRequest::SaveAs),
            },
            FileRequest::SaveAs => (self.config.on_request)(ShellRequest::ChooseFileToSave(name)),
            FileRequest::Export => (self.config.on_request)(ShellRequest::ChooseFileToExport(name)),
            FileRequest::Import => (self.config.on_request)(ShellRequest::ChooseFilesToImport),
            FileRequest::ExportBrush => {
                let name = file_name(&self.app.shelf.brush().name);
                (self.config.on_request)(ShellRequest::ChooseFileToExportBrush(name));
            }
            FileRequest::ChooseTip => {
                self.tip_for = Some(self.app.shelf.id());
                (self.config.on_request)(ShellRequest::ChooseTip);
            }
        }
        self.dirty = true;
    }

    /// The platform's answer to a request, or something it wants by itself.
    fn file_command(&mut self, command: FileCommand) {
        // Whatever is still on its way to the canvas belongs to the document.
        if self.app.is_drawing() {
            self.app.release_pointers();
        }
        self.update_canvas(Duration::ZERO);
        match command {
            FileCommand::Open(path) => self.file_request(FileRequest::Leave(Leave::Open(path))),
            FileCommand::SaveAs(path) => self.save(Target::Document(path)),
            FileCommand::Export(path) => {
                if let Some(renderer) = &mut self.renderer
                    && self.saver.export(renderer, path).is_err()
                {
                    // Says the same, but not what it was for.
                    renderer.canvas.take_ran_out();
                    self.warn("Not enough graphics memory to export. Merge or delete layers first");
                }
            }
            FileCommand::Import(paths) => self.import(&paths),
            FileCommand::ExportBrush(path) => {
                let saved = brush_io::write_brushes([self.app.shelf.brush()])
                    .and_then(|bytes| Ok(std::fs::write(&path, bytes)?));
                match saved {
                    Ok(()) => self.ui.notify(format!("Exported {}", path.display())),
                    Err(e) => self.warn(format!("Could not save {}: {e}", path.display())),
                }
            }
            FileCommand::SetTip(path) => self.set_tip(&path),
            FileCommand::Quit => self.file_request(FileRequest::Leave(Leave::Quit)),
            FileCommand::Cancelled => self.after_save = None,
        }
        self.dirty = true;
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

    fn import(&mut self, paths: &[PathBuf]) {
        let (mut brushes, mut palettes, mut failed) = (Vec::new(), Vec::new(), None);
        for path in paths {
            match import(path) {
                Ok(imported) => {
                    brushes.extend(imported.brushes);
                    palettes.extend(imported.palettes);
                }
                Err(e) => {
                    log::error!("could not import {}: {e}", path.display());
                    failed = Some(format!("Could not import {}: {e}", path.display()));
                }
            }
        }
        let missing = brushes.iter().filter(|b| b.missing_tip.is_some()).count();
        let brushes = self.app.shelf.add(brushes);
        let palettes = self.app.shelf.add_palettes(palettes);
        if brushes > 0 {
            self.app.set_mode(ToolMode::Paint);
        }
        self.warn(match failed {
            Some(text) => text,
            None if brushes + palettes == 0 => "There was nothing new in it".into(),
            None => {
                let mut text = format!("Imported {brushes} brushes and {palettes} palettes");
                if missing > 0 {
                    text += &format!(". {missing} still need a picture of their tip");
                }
                text
            }
        });
    }

    fn set_tip(&mut self, path: &Path) {
        let Some(id) = self.tip_for.take() else {
            return;
        };
        let tip = import::read(path)
            .and_then(|bytes| brush_io::tip_from_png(&bytes).map_err(|e| e.to_string()));
        match tip {
            Ok(tip) => {
                let count = self.app.shelf.set_tip(id, Arc::new(tip));
                if count > 1 {
                    self.ui.notify(format!("{count} brushes use this tip"));
                }
            }
            Err(e) => self.warn(format!("Could not use {}: {e}", path.display())),
        }
    }

    fn is_unsaved(&self) -> bool {
        self.renderer
            .as_ref()
            .is_some_and(|r| self.document.saved != Some(r.canvas.revision()))
    }

    /// Put the current document away, with everything that was not saved.
    fn leave(&mut self, leave: Leave) {
        if leave == Leave::Quit {
            (self.config.on_request)(ShellRequest::Quit);
            return;
        }
        // What is still being saved belongs to the old canvas.
        self.finish_jobs();
        let Some(renderer) = &mut self.renderer else {
            return;
        };
        match leave {
            Leave::New(size) => {
                renderer.canvas = GpuCanvas::new(&renderer.gpu, size, self.config.budget);
                self.document = Document {
                    saved: Some(renderer.canvas.revision()),
                    ..Default::default()
                };
            }
            Leave::Open(path) => {
                // Before reading it, so that changes in the meantime do not go unnoticed.
                let stamp = Stamp::of(&path);
                if let Err(e) = files::load(renderer, &path, self.config.budget) {
                    self.warn(format!("Could not open {}: {e}", path.display()));
                    return;
                }
                self.document = Document {
                    path: Some(path),
                    saved: Some(renderer.canvas.revision()),
                    stamp,
                };
            }
            Leave::Quit => unreachable!("handled above"),
        }
        // The session file still holds the old document.
        self.session_revision = u64::MAX;
        self.canvas_replaced();
    }

    fn canvas_replaced(&mut self) {
        if let Some(renderer) = &self.renderer {
            self.app.set_canvas(renderer.canvas.size());
            self.app.layer_visible = renderer.canvas.layers().active().visible;
        }
        self.ui.invalidate();
        self.dirty = true;
    }

    fn save(&mut self, target: Target) {
        let Some(renderer) = &mut self.renderer else {
            return;
        };
        let note = matches!(target, Target::Session(_))
            .then(|| self.document.to_note(renderer.canvas.revision()));
        self.saver.save(renderer, target, note);
    }

    fn pump_saver(&mut self) {
        if let Some(renderer) = &mut self.renderer {
            for done in self.saver.pump(renderer) {
                self.saved(done);
            }
        }
    }

    fn finish_jobs(&mut self) {
        if let Some(renderer) = &mut self.renderer {
            for done in self.saver.finish(renderer) {
                self.saved(done);
            }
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
                self.document = Document {
                    stamp: Stamp::of(&path),
                    path: Some(path),
                    saved: Some(done.revision),
                };
                self.ui.notify(format!("Saved {}", self.document.name()));
                // Its note about the document is out of date.
                self.session_revision = u64::MAX;
                if let Some(leave) = self.after_save.take() {
                    self.file_request(FileRequest::Leave(leave));
                }
            }
            (Target::Export(path), None) => {
                self.ui.notify(format!("Exported {}", path.display()));
            }
            (Target::Document(path) | Target::Export(path), Some(e)) => {
                self.after_save = None;
                self.warn(format!("Could not save {}: {e}", path.display()));
            }
        }
        self.dirty |= self.active.is_some();
    }

    /// When to save the session if nothing else happens, or `None` if it is up to date.
    fn autosave_due(&self) -> Option<Instant> {
        self.config.session.as_ref()?;
        let revision = self.renderer.as_ref()?.canvas.revision();
        (revision != self.session_revision && !self.app.is_drawing()).then(|| {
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
        self.keep_shelf();
        // Waits for it to finish.
        self.shelf_keeper = None;
        self.finish_jobs();
        let revision = self.renderer.as_ref().map(|r| r.canvas.revision());
        if revision.is_some_and(|revision| revision != self.session_revision) {
            self.save_session();
            self.finish_jobs();
        }
    }

    /// Continue where the last run ended.
    fn restore_session(&mut self) {
        let Some(renderer) = &mut self.renderer else {
            return;
        };
        self.document.saved = Some(renderer.canvas.revision());
        let Some(path) = self.config.session.as_ref().filter(|path| path.exists()) else {
            return;
        };
        match files::load(renderer, path, self.config.budget) {
            Ok(note) => {
                let revision = renderer.canvas.revision();
                self.document = Document::from_note(&note.unwrap_or_default(), revision);
                self.session_revision = revision;
                if self.document.was_touched() {
                    self.document.saved = None;
                    if self.document.was_replaced() {
                        let name = self.document.name();
                        let text = format!("{name} was changed by another program since last time");
                        self.ui.notify(text);
                    }
                }
                self.canvas_replaced();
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

fn change_layers(
    gpu: &GpuContext,
    canvas: &mut GpuCanvas,
    op: LayerOp,
) -> Result<(), &'static str> {
    const TOO_MANY: &str = "There is no room for more layers";
    let active = canvas.layers().active().id;
    match op {
        LayerOp::Select(id) => {
            canvas.select_layer(gpu, id);
        }
        LayerOp::Add => {
            canvas.add_layer(gpu).ok_or(TOO_MANY)?;
        }
        LayerOp::Duplicate => {
            canvas.duplicate_layer(gpu, active).ok_or(TOO_MANY)?;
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
        LayerOp::MoveTo(index) => {
            canvas.edit_layers(gpu, |layers| layers.move_to(active, index));
            canvas.commit_edit();
        }
        LayerOp::Update(new) => canvas.edit_layers(gpu, |layers| {
            if let Some(layer) = layers.get_mut(new.id) {
                *layer = new;
            }
        }),
        LayerOp::Background(new) => canvas.edit_layers(gpu, |layers| layers.background = new),
        LayerOp::Commit => canvas.commit_edit(),
    }
    Ok(())
}

/// Something to suggest as the name of a file.
fn file_name(name: &str) -> String {
    let allowed = |c: char| !c.is_control() && !r#"\/:*?"<>|"#.contains(c);
    let name: String = name.chars().filter(|&c| allowed(c)).collect();
    match name.trim().trim_end_matches('.') {
        "" => "Brush".into(),
        name => name.into(),
    }
}
