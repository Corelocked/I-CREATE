//! Desktop shell: a winit window that forwards events to the shared engine.

mod options;
#[cfg(windows)]
mod pen;

use app_shell::{Action, BenchReport, EngineConfig, EngineHandle, InputEvent, SurfaceInfo};
use core_engine::{CanvasSize, InputSample, Phase, PointerButton, Tool};
use glam::Vec2;
use gpu_renderer::{TileBudget, wgpu};
use options::Options;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, MouseButton, MouseScrollDelta, TouchPhase, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy};
use winit::keyboard::{KeyCode, ModifiersState, PhysicalKey};
use winit::window::{Fullscreen, Window, WindowId};

/// Touch ids come from the OS, so the mouse uses values they will not reach.
const MOUSE_ID: u64 = u64::MAX - 8;

enum UserEvent {
    BenchDone(BenchReport),
    Failed(String),
}

fn main() -> ExitCode {
    env_logger::Builder::from_env(
        env_logger::Env::default().default_filter_or("warn,app_shell=info,gpu_renderer=info"),
    )
    .init();
    let options = match Options::parse(std::env::args().skip(1)) {
        Ok(options) => options,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(2);
        }
    };
    let event_loop = match EventLoop::<UserEvent>::with_user_event().build() {
        Ok(event_loop) => event_loop,
        Err(e) => {
            eprintln!("could not start: {e}");
            return ExitCode::FAILURE;
        }
    };
    let mut shell = Shell {
        proxy: event_loop.create_proxy(),
        options,
        running: None,
        started: Instant::now(),
        modifiers: ModifiersState::empty(),
        space_held: false,
        cursor: Vec2::ZERO,
        failed: false,
        reported: false,
    };
    if let Err(e) = event_loop.run_app(&mut shell) {
        eprintln!("event loop failed: {e}");
        return ExitCode::FAILURE;
    }
    if shell.options.bench.is_some() && !shell.reported {
        eprintln!("the benchmark was interrupted before it finished");
        return ExitCode::FAILURE;
    }
    if shell.failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

struct Running {
    /// Declared first so that it is unhooked while the window still exists.
    #[cfg(windows)]
    _pen: Option<pen::PenHook>,
    engine: EngineHandle,
    instance: wgpu::Instance,
    window: Arc<Window>,
    has_surface: bool,
}

struct Shell {
    proxy: EventLoopProxy<UserEvent>,
    options: Options,
    running: Option<Running>,
    started: Instant,
    modifiers: ModifiersState,
    space_held: bool,
    cursor: Vec2,
    failed: bool,
    /// The benchmark has printed its result.
    reported: bool,
}

impl Running {
    fn surface_info(&self) -> SurfaceInfo {
        let PhysicalSize { width, height } = self.window.inner_size();
        let refresh_hz = self
            .window
            .current_monitor()
            .and_then(|m| m.refresh_rate_millihertz())
            .map_or(60.0, |mhz| mhz as f64 / 1000.0);
        SurfaceInfo {
            width,
            height,
            pixels_per_point: self.window.scale_factor() as f32,
            refresh_hz,
        }
    }

    /// Follow the window. Minimising drops the surface, which is the same path Android
    /// takes on every pause.
    fn sync_surface(&mut self) -> Result<(), String> {
        let info = self.surface_info();
        let visible = info.width > 0 && info.height > 0;
        match (visible, self.has_surface) {
            (true, true) => self.engine.surface_changed(info),
            (true, false) => {
                let surface = self
                    .instance
                    .create_surface(self.window.clone())
                    .map_err(|e| format!("could not create a window surface: {e}"))?;
                self.engine.surface_created(surface, info);
                self.has_surface = true;
            }
            (false, true) => {
                self.destroy_surface();
            }
            (false, false) => {}
        }
        Ok(())
    }

    fn destroy_surface(&mut self) -> Option<u64> {
        self.has_surface = false;
        self.engine.surface_destroyed()
    }
}

impl Shell {
    fn start(&mut self, event_loop: &ActiveEventLoop) -> Result<Running, String> {
        let window = event_loop
            .create_window(
                Window::default_attributes()
                    .with_title("I-CREATE")
                    .with_inner_size(LogicalSize::new(1280, 800))
                    .with_fullscreen(
                        self.options
                            .fullscreen
                            .then_some(Fullscreen::Borderless(None)),
                    ),
            )
            .map_err(|e| format!("could not open a window: {e}"))?;
        let mut descriptor = wgpu::InstanceDescriptor::new_with_display_handle_from_env(Box::new(
            event_loop.owned_display_handle(),
        ));
        // Vulkan paces windowed frames unevenly on Windows: p99 12.8 ms against 7.1 ms with
        // DX12 on a 144 Hz display. WGPU_BACKEND still overrides this.
        if cfg!(windows) && std::env::var_os("WGPU_BACKEND").is_none() {
            descriptor.backends = wgpu::Backends::DX12;
        }
        let instance = wgpu::Instance::new(descriptor);
        let (done, failed) = (self.proxy.clone(), self.proxy.clone());
        let engine = EngineHandle::spawn(
            instance.clone(),
            EngineConfig {
                canvas: CanvasSize::new(4096, 4096),
                budget: TileBudget {
                    gpu_tiles: 1024,
                    undo_gpu_tiles: 384,
                    undo_ram_bytes: 512 << 20,
                },
                present: self.options.present,
                frame_latency: self.options.latency,
                bench: self.options.bench.map(|time| (self.options.scene, time)),
                on_bench_done: Some(Box::new(move |report| {
                    let _ = done.send_event(UserEvent::BenchDone(report));
                })),
                on_error: Box::new(move |error| {
                    let _ = failed.send_event(UserEvent::Failed(error));
                }),
            },
        );
        #[cfg(windows)]
        let _pen = pen::PenHook::install(&window, engine.input_sender(), self.started);
        let mut running = Running {
            #[cfg(windows)]
            _pen,
            engine,
            instance,
            window: Arc::new(window),
            has_surface: false,
        };
        running.sync_surface()?;
        Ok(running)
    }

    fn fail(&mut self, event_loop: &ActiveEventLoop, message: &str) {
        log::error!("{message}");
        self.failed = true;
        event_loop.exit();
    }

    fn pointer(&self, id: u64, tool: Tool, button: PointerButton, phase: Phase, pos: Vec2) {
        if let Some(running) = &self.running {
            running.engine.input(InputEvent::Pointer(InputSample {
                pointer_id: id,
                tool,
                phase,
                button,
                pos,
                pressure: 1.0,
                tilt: 0.0,
                azimuth: 0.0,
                timestamp: self.started.elapsed(),
            }));
        }
    }

    /// Drop and recreate the surface repeatedly, checking that each one gets drawn to.
    fn cycle_surface(&mut self, cycles: u32) -> Result<(), String> {
        let Some(running) = &mut self.running else {
            return Ok(());
        };
        running.destroy_surface();
        for cycle in 1..=cycles {
            running.sync_surface()?;
            std::thread::sleep(Duration::from_millis(40));
            match running.destroy_surface() {
                Some(0) => return Err(format!("surface {cycle} was never drawn to")),
                Some(_) => {}
                None => return Err(format!("the render thread died at surface {cycle}")),
            }
        }
        running.sync_surface()?;
        println!("surface recreated {cycles} times, all of them drawn to");
        Ok(())
    }
}

impl ApplicationHandler<UserEvent> for Shell {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.running.is_none() {
            match self.start(event_loop) {
                Ok(running) => self.running = Some(running),
                Err(e) => self.fail(event_loop, &e),
            }
        }
    }

    fn exiting(&mut self, _: &ActiveEventLoop) {
        self.running = None;
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::Failed(error) => self.fail(event_loop, &error),
            UserEvent::BenchDone(r) => {
                self.reported = true;
                let s = r.summary;
                println!("{} {} {}x{}", r.gpu, r.present_mode, r.size.0, r.size.1);
                println!(
                    "{} frames, {:.1} fps on a {:.1} Hz display, {} missed refreshes",
                    s.frames, s.fps, r.refresh_hz, s.missed
                );
                println!(
                    "interval p50 {:.2} / p99 {:.2} / max {:.2} ms, cpu p99 {:.2} ms",
                    s.p50_ms, s.p99_ms, s.max_ms, s.cpu_p99_ms
                );
                if let Err(e) = self.cycle_surface(self.options.cycles) {
                    self.fail(event_loop, &e);
                }
                event_loop.exit();
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        let Some(running) = &mut self.running else {
            return;
        };
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            // Moving to another monitor can change the refresh rate as well as the scale.
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                if let Err(e) = running.sync_surface() {
                    self.fail(event_loop, &e);
                }
            }
            WindowEvent::Focused(false) => {
                self.space_held = false;
                running.engine.release_pointers();
            }
            WindowEvent::ModifiersChanged(m) => self.modifiers = m.state(),
            WindowEvent::KeyboardInput { event, .. } => {
                let PhysicalKey::Code(code) = event.physical_key else {
                    return;
                };
                if code == KeyCode::Space {
                    self.space_held = event.state.is_pressed();
                }
                if !event.state.is_pressed() {
                    return;
                }
                let (ctrl, shift) = (self.modifiers.control_key(), self.modifiers.shift_key());
                let action = match code {
                    // These may repeat while held.
                    KeyCode::KeyZ if ctrl && shift => Action::Redo,
                    KeyCode::KeyZ if ctrl => Action::Undo,
                    KeyCode::KeyY if ctrl => Action::Redo,
                    KeyCode::BracketRight => Action::BiggerBrush,
                    KeyCode::BracketLeft => Action::SmallerBrush,
                    _ if event.repeat || ctrl => return,
                    KeyCode::Digit0 => Action::FitView,
                    KeyCode::Digit1 => Action::ActualSize,
                    KeyCode::KeyR => Action::ResetRotation,
                    KeyCode::KeyB => Action::NextBrush,
                    KeyCode::KeyE => Action::UseEraser,
                    KeyCode::F3 => Action::ToggleHud,
                    _ => return,
                };
                running.engine.input(InputEvent::Action(action));
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.cursor = to_vec2(position);
                // Unknown pointers are ignored, so this is harmless while nothing is held.
                for (id, button) in [
                    (MOUSE_ID, PointerButton::Primary),
                    (MOUSE_ID + 1, PointerButton::Secondary),
                    (MOUSE_ID + 2, PointerButton::Middle),
                ] {
                    self.pointer(id, Tool::Mouse, button, Phase::Move, self.cursor);
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let (id, button) = match button {
                    // Released as itself below if the space bar was let go first.
                    MouseButton::Left if self.space_held => (MOUSE_ID + 2, PointerButton::Middle),
                    MouseButton::Left => (MOUSE_ID, PointerButton::Primary),
                    MouseButton::Right => (MOUSE_ID + 1, PointerButton::Secondary),
                    MouseButton::Middle => (MOUSE_ID + 2, PointerButton::Middle),
                    _ => return,
                };
                let phase = match state {
                    ElementState::Pressed => Phase::Down,
                    ElementState::Released => Phase::Up,
                };
                self.pointer(id, Tool::Mouse, button, phase, self.cursor);
                if state == ElementState::Released {
                    // Space may have changed since the press; ending an idle pointer is harmless.
                    for (id, button) in [
                        (MOUSE_ID, PointerButton::Primary),
                        (MOUSE_ID + 2, PointerButton::Middle),
                    ] {
                        self.pointer(id, Tool::Mouse, button, Phase::Up, self.cursor);
                    }
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let steps = match delta {
                    // Windows reports Shift+wheel as vertical, some Linux setups as horizontal.
                    MouseScrollDelta::LineDelta(x, y) => x + y,
                    MouseScrollDelta::PixelDelta(p) => (p.x + p.y) as f32 / 50.0,
                };
                running.engine.input(InputEvent::Wheel {
                    pos: self.cursor,
                    steps,
                    rotate: self.modifiers.shift_key(),
                });
            }
            WindowEvent::Touch(touch) => {
                let phase = match touch.phase {
                    TouchPhase::Started => Phase::Down,
                    TouchPhase::Moved => Phase::Move,
                    TouchPhase::Ended => Phase::Up,
                    TouchPhase::Cancelled => Phase::Cancel,
                };
                // On Windows `pen` takes pens out before winit sees them. Elsewhere winit does
                // not say whether this is one.
                self.pointer(
                    touch.id,
                    Tool::Finger,
                    PointerButton::Primary,
                    phase,
                    to_vec2(touch.location),
                );
            }
            _ => {}
        }
    }
}

fn to_vec2(p: PhysicalPosition<f64>) -> Vec2 {
    Vec2::new(p.x as f32, p.y as f32)
}
