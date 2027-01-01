//! Desktop shell: a winit window that forwards events to the shared engine.
// Otherwise Windows opens a console next to the window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(windows)]
mod clipboard;
#[cfg(target_os = "linux")]
#[path = "clipboard_linux.rs"]
mod clipboard;
#[cfg(not(any(windows, target_os = "linux")))]
#[path = "no_clipboard.rs"]
mod clipboard;
#[cfg(windows)]
mod dib;
mod files;
mod options;
#[cfg(windows)]
mod pen;
#[cfg(target_os = "linux")]
#[path = "pen_linux/mod.rs"]
mod pen;
#[cfg(any(windows, target_os = "linux"))]
mod tilt;
#[cfg(windows)]
mod video;
#[cfg(target_os = "linux")]
#[path = "video_linux.rs"]
mod video;

use app_shell::{
    Action, BenchReport, Copying, EditKey, EngineConfig, EngineHandle, FileCommand, InputEvent,
    Interface, KeyPress, SelectionOp, ShellRequest, SurfaceInfo, ToolMode,
};
use core_engine::{CanvasSize, InputSample, Phase, PointerButton, Tool};
use glam::Vec2;
use gpu_renderer::{TileBudget, wgpu};
use options::Options;
use std::io::Cursor;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, MouseButton, MouseScrollDelta, TouchPhase, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy};
use winit::keyboard::{KeyCode, ModifiersState, PhysicalKey};
use winit::window::{Fullscreen, Icon, Window, WindowId};

/// Touch ids come from the OS, so the mouse uses values they will not reach.
const MOUSE_ID: u64 = u64::MAX - 8;

enum UserEvent {
    BenchDone(BenchReport),
    Failed(String),
    Request(ShellRequest),
    Chosen(FileCommand),
}

/// Without a console of its own, the program has to ask for the one it was started from.
#[cfg(all(windows, not(debug_assertions)))]
fn use_console() {
    use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
    // SAFETY: there are no conditions. It fails if there is none, which is fine.
    unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
}

/// What windows and taskbars show.
fn icon() -> Option<Icon> {
    let mut reader = png::Decoder::new(Cursor::new(include_bytes!("../../../packaging/icon.png")))
        .read_info()
        .ok()?;
    let mut rgba = vec![0; reader.output_buffer_size()?];
    let size = reader.next_frame(&mut rgba).ok()?;
    Icon::from_rgba(rgba, size.width, size.height).ok()
}

fn main() -> ExitCode {
    #[cfg(all(windows, not(debug_assertions)))]
    use_console();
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
        left_as: None,
        dropped: Vec::new(),
        failed: false,
        reported: false,
        session: None,
    };
    let ended = event_loop.run_app(&mut shell);
    #[cfg(target_os = "linux")]
    clipboard::finish();
    if let Err(e) = ended {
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
    /// The same goes for these.
    #[cfg(target_os = "linux")]
    pens: Option<pen::Pens>,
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
    /// What the left button counts as since it was pressed.
    left_as: Option<(u64, PointerButton)>,
    /// Files that were let go over the window.
    dropped: Vec<std::path::PathBuf>,
    failed: bool,
    /// The benchmark has printed its result.
    reported: bool,
    /// Keeps other instances away from the session file.
    session: Option<files::Session>,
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

    fn type_text(&self, text: &str) {
        for letter in text.chars().filter(|c| !c.is_control()) {
            self.engine.input(InputEvent::Key(KeyPress {
                text: Some(letter),
                ..KeyPress::default()
            }));
        }
    }

    fn destroy_surface(&mut self) -> Option<u64> {
        self.has_surface = false;
        self.engine.surface_destroyed()
    }
}

impl Shell {
    fn start(&mut self, event_loop: &ActiveEventLoop) -> Result<Running, String> {
        let attributes = Window::default_attributes()
            .with_title("iCreate")
            .with_window_icon(icon())
            .with_inner_size(LogicalSize::new(1280, 800))
            .with_fullscreen(
                self.options
                    .fullscreen
                    .then_some(Fullscreen::Borderless(None)),
            );
        // Desktops look for the icon in `icreate.desktop`. This is for both X11 and Wayland.
        #[cfg(target_os = "linux")]
        let attributes = winit::platform::wayland::WindowAttributesExtWayland::with_name(
            attributes, "icreate", "icreate",
        );
        let window = event_loop
            .create_window(attributes)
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
        let requests = self.proxy.clone();
        if self.options.bench.is_none() {
            self.session = files::Session::claim();
        }
        let engine = EngineHandle::spawn(
            instance.clone(),
            EngineConfig {
                interface: if self.options.tablet {
                    Interface::Tablet
                } else {
                    Interface::Desktop
                },
                canvas: CanvasSize::new(4096, 4096),
                budget: TileBudget {
                    // At most 2 GB, used only as layers fill up.
                    gpu_tiles: 6144,
                    undo_gpu_tiles: 384,
                    undo_ram_bytes: 512 << 20,
                },
                present: self.options.present,
                frame_latency: self.options.latency,
                session: self.session.as_ref().map(|s| s.path.clone()),
                // Two instances would get in each other's way.
                gallery: files::gallery_folder().filter(|_| self.session.is_some()),
                brushes: files::brush_folder().filter(|_| self.options.bench.is_none()),
                outbox: None,
                #[cfg(any(windows, target_os = "linux"))]
                video: Some(Arc::new(video::create)),
                #[cfg(not(any(windows, target_os = "linux")))]
                video: None,
                on_request: Box::new(move |request| {
                    let _ = requests.send_event(UserEvent::Request(request));
                }),
                bench: self.options.bench.map(|time| (self.options.scene, time)),
                bench_layers: self.options.layers,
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
        #[cfg(target_os = "linux")]
        let pens = pen::Pens::install(&window, engine.input_sender(), self.started);
        let mut running = Running {
            #[cfg(windows)]
            _pen,
            #[cfg(target_os = "linux")]
            pens,
            engine,
            instance,
            window: Arc::new(window),
            has_surface: false,
        };
        running.sync_surface()?;
        if let Some(file) = self.options.file.take() {
            // It is remembered for the next start, which may be from another folder.
            let file = std::path::absolute(&file).unwrap_or(file);
            running.engine.file(FileCommand::Open(file));
        }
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
            UserEvent::Request(ShellRequest::Quit) => event_loop.exit(),
            UserEvent::Request(ShellRequest::RenewSurface) => {
                if let Some(running) = &mut self.running {
                    running.destroy_surface();
                    if let Err(e) = running.sync_surface() {
                        self.fail(event_loop, &e);
                    }
                }
            }
            UserEvent::Request(request) => {
                if let Some(running) = &self.running {
                    let proxy = self.proxy.clone();
                    files::ask(&running.window, request, move |command| {
                        let _ = proxy.send_event(UserEvent::Chosen(command));
                    });
                }
            }
            UserEvent::Chosen(command) => {
                if let Some(running) = &self.running {
                    running.engine.file(command);
                }
            }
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

    fn about_to_wait(&mut self, _: &ActiveEventLoop) {
        #[cfg(target_os = "linux")]
        if let Some(running) = &mut self.running
            && let Some(pens) = &mut running.pens
        {
            pens.update(running.window.scale_factor());
        }
        if let Some(running) = &self.running
            && !self.dropped.is_empty()
        {
            let paths = std::mem::take(&mut self.dropped);
            running.engine.file(FileCommand::Dropped(paths));
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        let Some(running) = &mut self.running else {
            return;
        };
        match event {
            WindowEvent::CloseRequested => {
                let saves_itself = self.session.is_some() || self.options.bench.is_some();
                if saves_itself || !running.engine.is_running() {
                    event_loop.exit();
                    return;
                }
                // It may have to ask, which takes a window.
                if !running.has_surface {
                    running.window.set_minimized(false);
                }
                running.engine.file(FileCommand::Quit);
            }
            // Moving to another monitor can change the refresh rate as well as the scale.
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                if let Err(e) = running.sync_surface() {
                    self.fail(event_loop, &e);
                }
            }
            // One at a time, even if there are many.
            WindowEvent::DroppedFile(path) => self.dropped.push(path),
            WindowEvent::Focused(false) => {
                self.space_held = false;
                running.engine.release_pointers();
            }
            WindowEvent::ModifiersChanged(m) => {
                let alt = m.state().alt_key();
                if alt != self.modifiers.alt_key() {
                    running.engine.input(InputEvent::HoldPicker(alt));
                }
                self.modifiers = m.state();
            }
            WindowEvent::KeyboardInput { event, .. } => {
                let PhysicalKey::Code(code) = event.physical_key else {
                    // From the emoji panel, for example.
                    if event.state.is_pressed() {
                        running.type_text(event.text.as_deref().unwrap_or_default());
                    }
                    return;
                };
                if code == KeyCode::Space {
                    self.space_held = event.state.is_pressed();
                }
                if !event.state.is_pressed() {
                    return;
                }
                let ctrl = self.modifiers.control_key();
                let text = event.text.as_deref().unwrap_or_default();
                let mut letters = text.chars();
                let text = letters.next();
                let press = KeyPress {
                    text: text.filter(|c| !ctrl && !c.is_control()),
                    key: edit_key(code).filter(|_| !ctrl),
                    shift: self.modifiers.shift_key(),
                    action: shortcut(code, self.modifiers, event.repeat),
                };
                if press != KeyPress::default() {
                    running.engine.input(InputEvent::Key(press));
                }
                if !ctrl {
                    // Dead keys can write two at once.
                    running.type_text(letters.as_str());
                }
            }
            WindowEvent::CursorLeft { .. } => running.engine.input(InputEvent::PointerLeft),
            WindowEvent::CursorMoved { position, .. } => {
                self.cursor = to_vec2(position);
                #[cfg(target_os = "linux")]
                if running.pens.as_mut().is_some_and(|p| p.moved(self.cursor)) {
                    return;
                }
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
                let pressed = state == ElementState::Pressed;
                #[cfg(target_os = "linux")]
                if let Some(pens) = &mut running.pens
                    && let Some(button) = match button {
                        MouseButton::Left => Some(PointerButton::Primary),
                        MouseButton::Right => Some(PointerButton::Secondary),
                        MouseButton::Middle => Some(PointerButton::Middle),
                        _ => None,
                    }
                    && pens.pressed(button, pressed)
                {
                    return;
                }
                let (id, button) = match button {
                    MouseButton::Left => {
                        // The space bar may be let go before the button.
                        let pans = pressed && self.space_held;
                        let now = if pans {
                            (MOUSE_ID + 2, PointerButton::Middle)
                        } else {
                            (MOUSE_ID, PointerButton::Primary)
                        };
                        let before = self.left_as.take();
                        if pressed {
                            self.left_as = Some(now);
                        }
                        before.filter(|_| !pressed).unwrap_or(now)
                    }
                    MouseButton::Right => (MOUSE_ID + 1, PointerButton::Secondary),
                    MouseButton::Middle => (MOUSE_ID + 2, PointerButton::Middle),
                    _ => return,
                };
                let phase = if pressed { Phase::Down } else { Phase::Up };
                self.pointer(id, Tool::Mouse, button, phase, self.cursor);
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
                // Pens never get here: `pen` takes care of them.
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

fn shortcut(code: KeyCode, modifiers: ModifiersState, repeat: bool) -> Option<Action> {
    let (ctrl, shift) = (modifiers.control_key(), modifiers.shift_key());
    Some(match code {
        // These may repeat while held.
        KeyCode::KeyZ if ctrl && shift => Action::Redo,
        KeyCode::KeyZ if ctrl => Action::Undo,
        KeyCode::KeyY if ctrl => Action::Redo,
        KeyCode::BracketRight => Action::BiggerBrush,
        KeyCode::BracketLeft => Action::SmallerBrush,
        _ if repeat => return None,
        KeyCode::KeyS if ctrl && shift => Action::SaveAs,
        KeyCode::KeyS if ctrl => Action::Save,
        KeyCode::KeyC if ctrl && shift => Action::Copy(Copying::All),
        KeyCode::KeyC if ctrl => Action::Copy(Copying::Layer),
        KeyCode::KeyX if ctrl => Action::Copy(Copying::Cut),
        KeyCode::KeyV if ctrl => Action::Paste,
        KeyCode::KeyO if ctrl => Action::OpenFile,
        KeyCode::KeyE if ctrl => Action::Export,
        KeyCode::KeyA if ctrl => Action::Selection(SelectionOp::All),
        KeyCode::KeyD if ctrl => Action::Selection(SelectionOp::Nothing),
        KeyCode::KeyU if ctrl => Action::UseTool(ToolMode::Adjust),
        KeyCode::KeyI if ctrl && shift => Action::Selection(SelectionOp::Invert),
        _ if ctrl => return None,
        KeyCode::Delete => Action::Selection(SelectionOp::Erase),
        KeyCode::Enter => Action::Confirm,
        KeyCode::KeyL => Action::UseTool(ToolMode::Lasso),
        KeyCode::KeyW => Action::UseTool(ToolMode::Wand),
        KeyCode::KeyG if shift => Action::UseTool(ToolMode::Gradient),
        KeyCode::KeyG => Action::UseTool(ToolMode::Fill),
        KeyCode::KeyV => Action::UseTool(ToolMode::Move),
        KeyCode::KeyM => Action::MirrorView,
        KeyCode::Escape => Action::Abandon,
        KeyCode::Digit0 => Action::FitView,
        KeyCode::Digit1 => Action::ActualSize,
        KeyCode::KeyR => Action::ResetRotation,
        KeyCode::KeyB => Action::NextBrush,
        KeyCode::KeyE => Action::UseEraser,
        KeyCode::KeyI => Action::PickColor,
        KeyCode::Tab => Action::ToggleUi,
        KeyCode::F3 => Action::ToggleStats,
        _ => return None,
    })
}

fn edit_key(code: KeyCode) -> Option<EditKey> {
    Some(match code {
        KeyCode::Backspace => EditKey::Backspace,
        KeyCode::Delete => EditKey::Delete,
        KeyCode::ArrowLeft => EditKey::Left,
        KeyCode::ArrowRight => EditKey::Right,
        KeyCode::ArrowUp => EditKey::Up,
        KeyCode::ArrowDown => EditKey::Down,
        KeyCode::Home => EditKey::Home,
        KeyCode::End => EditKey::End,
        KeyCode::Enter | KeyCode::NumpadEnter => EditKey::Enter,
        KeyCode::Escape => EditKey::Escape,
        KeyCode::Tab => EditKey::Tab,
        _ => return None,
    })
}

fn to_vec2(p: PhysicalPosition<f64>) -> Vec2 {
    Vec2::new(p.x as f32, p.y as f32)
}
