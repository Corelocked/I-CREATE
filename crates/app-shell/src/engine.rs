use crate::{App, CanvasOp, FrameStats, Hud, HudInfo, InputEvent, Summary, fill_test_pattern};
use core_engine::{CanvasSize, InputSample, Phase, PointerButton, Tool};
use glam::Vec2;
use gpu_renderer::{
    Acquired, GpuContext, PresentPreference, Renderer, TileBudget, WindowSurface, wgpu,
};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender, channel, sync_channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const HUD_INTERVAL: Duration = Duration::from_millis(250);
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
    pub on_bench_done: Option<Box<dyn FnOnce(BenchReport) + Send>>,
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
    hud: Hud,
    renderer: Option<Renderer>,
    active: Option<Active>,
    stats: FrameStats,
    hud_drawn: Option<Instant>,
    /// The view moved since the HUD was last drawn.
    hud_stale: bool,
    bench: Option<Bench>,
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
            hud: Hud::default(),
            renderer: None,
            active: None,
            stats: FrameStats::rolling(60.0),
            hud_drawn: None,
            hud_stale: false,
            bench: config.bench.map(|(scene, duration)| Bench {
                scene,
                played: 0.0,
                duration,
                started: None,
                paused: None,
                stats: None,
            }),
            config,
            last_input: Instant::now(),
            predicting: false,
            dirty: false,
            running: true,
        }
    }

    fn run(mut self) {
        while self.running {
            let result = if self.active.is_some() && (self.dirty || self.bench.is_some()) {
                self.frame()
            } else {
                self.idle()
            };
            if let Err(error) = result {
                (self.config.on_error)(error);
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
        if self.hud_stale && self.active.is_some() {
            // Motion ended between HUD updates: one more frame to show where it ended.
            self.hud_drawn = None;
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
        match self.receiver.recv() {
            Ok(message) => self.handle(message),
            Err(_) => {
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
                self.dirty = true;
            }
            Message::Shutdown => {
                self.destroy_surface();
                self.running = false;
            }
        }
        Ok(())
    }

    fn input(&mut self, event: InputEvent) {
        self.last_input = Instant::now();
        self.dirty |= self.app.handle(event);
    }

    fn create_surface(
        &mut self,
        surface: wgpu::Surface<'static>,
        info: SurfaceInfo,
    ) -> Result<(), String> {
        self.destroy_surface();
        let renderer = match &mut self.renderer {
            Some(renderer) => renderer,
            none => {
                let gpu = GpuContext::new(self.instance.clone(), Some(&surface))?;
                let mut renderer = Renderer::new(gpu, self.config.canvas, self.config.budget);
                if matches!(self.config.bench, Some((BenchScene::Navigate, _))) {
                    fill_test_pattern(&mut renderer).map_err(|e| e.to_string())?;
                }
                none.insert(renderer)
            }
        };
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
        self.hud_drawn = None;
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
        self.update_canvas(if moving {
            // When this frame will be seen.
            refresh * self.config.frame_latency
        } else {
            Duration::ZERO
        });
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
        for op in ops {
            match op {
                CanvasOp::Begin(paint) => canvas.begin_stroke(gpu, paint),
                CanvasOp::Dabs(dabs) => canvas.add_dabs(&dabs),
                CanvasOp::End => canvas.end_stroke(gpu),
                CanvasOp::Cancel => canvas.cancel_stroke(),
                CanvasOp::Undo => drop(canvas.undo(gpu)),
                CanvasOp::Redo => drop(canvas.redo(gpu)),
            }
        }
        canvas.set_tail(self.app.tail(ahead));
        canvas.flush_stroke(gpu);
        canvas.maintain(gpu);
    }

    fn draw(&mut self, frame: &wgpu::SurfaceTexture) {
        let (Some(active), Some(renderer)) = (&self.active, &mut self.renderer) else {
            return;
        };
        let size = active.surface.size();
        let hud_due = self.hud_drawn.is_none_or(|t| t.elapsed() >= HUD_INTERVAL);
        self.hud_stale = self.app.show_hud && !hud_due;
        if self.app.show_hud && hud_due {
            let info = HudInfo {
                gpu: &renderer.gpu.describe(),
                present_mode: &format!("{:?}", active.surface.present_mode()),
                refresh_hz: active.info.refresh_hz,
                memory: renderer.canvas.memory_use(),
                stats: self.stats.summary(),
            };
            let ui = self.hud.run(&self.app, &info, active.info.pixels_per_point);
            renderer.update_ui(size, ui);
            self.hud_drawn = Some(Instant::now());
        }
        let target = frame.texture.create_view(&Default::default());
        renderer.render(
            &target,
            active.surface.format(),
            size,
            &self.app.view,
            self.app.show_hud,
        );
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
            self.input(InputEvent::Pointer(InputSample {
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
