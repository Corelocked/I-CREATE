//! Pens on Linux. winit reports them as mice on X11, without pressure, and not at all on some
//! Wayland desktops. This asks for them separately, on both.

mod wayland;
mod x11;

use app_shell::{InputEvent, InputSender};
use core_engine::{InputSample, Phase, PointerButton, Tool};
use glam::Vec2;
use std::time::{Duration, Instant};
use winit::raw_window_handle::{
    HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle,
};
use winit::window::Window;

/// Far from the ids of fingers and of the mouse. Each pen has one for each of its buttons.
const PEN_ID: u64 = 1 << 40;

/// Has to be dropped before the window.
pub enum Pens {
    X11(Box<x11::Pens>),
    Wayland(wayland::Pens),
}

impl Pens {
    pub fn install(window: &Window, input: InputSender, started: Instant) -> Option<Self> {
        let surface = window.window_handle().ok()?.as_raw();
        let display = window.display_handle().ok()?.as_raw();
        let out = Output {
            input,
            clock: Clock {
                started,
                anchor: None,
                last: Duration::ZERO,
            },
        };
        let pens = match (surface, display) {
            (RawWindowHandle::Xlib(window), _) => {
                x11::Pens::new(window.window as u32, out).map(|pens| Self::X11(Box::new(pens)))
            }
            (RawWindowHandle::Xcb(window), _) => {
                x11::Pens::new(window.window.get(), out).map(|pens| Self::X11(Box::new(pens)))
            }
            (RawWindowHandle::Wayland(surface), RawDisplayHandle::Wayland(display)) => {
                wayland::Pens::new(display.display, surface.surface, out).map(Self::Wayland)
            }
            _ => Err("this kind of window is not known".into()),
        };
        pens.inspect_err(|e| log::warn!("pen pressure is unavailable: {e}"))
            .ok()
    }

    /// On X11, hand on what pens did since the last time. They also move the mouse, so the event
    /// loop of the window wakes up for them. On Wayland a thread does it.
    pub fn update(&mut self, scale: f64) {
        match self {
            Self::X11(pens) => pens.update(),
            Self::Wayland(pens) => pens.update(scale),
        }
    }

    /// Whether this movement of the mouse was really one of a pen.
    pub fn moved(&mut self, pos: Vec2) -> bool {
        match self {
            Self::X11(pens) => pens.moved(pos),
            Self::Wayland(_) => false,
        }
    }

    /// Whether this button of the mouse really belongs to a pen.
    pub fn pressed(&mut self, button: PointerButton, pressed: bool) -> bool {
        match self {
            Self::X11(pens) => pens.pressed(button, pressed),
            Self::Wayland(_) => false,
        }
    }
}

/// The way to the engine.
pub struct Output {
    input: InputSender,
    clock: Clock,
}

/// Converts the milliseconds of the display server to time since the app started.
struct Clock {
    started: Instant,
    /// The same moment for both.
    anchor: Option<(u32, Duration)>,
    last: Duration,
}

impl Clock {
    fn time(&mut self, millis: u32) -> Duration {
        let now = self.started.elapsed();
        let (from, at) = *self.anchor.get_or_insert((millis, now));
        // It starts over every 50 days.
        let passed = millis.wrapping_sub(from) as i32 as i64;
        let time = Duration::from_millis((at.as_millis() as i64 + passed).max(0) as u64);
        let time = if time > now || now - time > Duration::from_secs(1) {
            // The first one may have been late, or the computer was asleep.
            self.anchor = Some((millis, now));
            now
        } else {
            time
        };
        self.last = self.last.max(time);
        self.last
    }
}

/// One end of a pen, and what it is doing.
pub struct Pen {
    id: u64,
    tool: Tool,
    pub pos: Vec2,
    pub pressure: f32,
    pub tilt: f32,
    pub azimuth: f32,
    /// In the order of `BUTTONS`.
    held: [bool; 3],
}

const BUTTONS: [PointerButton; 3] = [
    PointerButton::Primary,
    PointerButton::Secondary,
    PointerButton::Middle,
];

impl Pen {
    pub fn new(number: u32, eraser: bool) -> Self {
        Self {
            id: PEN_ID + number as u64 * BUTTONS.len() as u64,
            tool: if eraser { Tool::Eraser } else { Tool::Pen },
            pos: Vec2::ZERO,
            pressure: 1.0,
            tilt: 0.0,
            azimuth: 0.0,
            held: [false; 3],
        }
    }

    fn send(&self, out: &mut Output, time: u32, button: usize, phase: Phase) {
        let timestamp = out.clock.time(time);
        log::trace!(
            "{:?} {phase:?} {button} at {}, pressure {:.3}, tilt {:.2} to {:.2}",
            self.tool,
            self.pos,
            self.pressure,
            self.tilt,
            self.azimuth
        );
        out.input.send(InputEvent::Pointer(InputSample {
            pointer_id: self.id + button as u64,
            // The buttons on the side do what those of a mouse do. Only the tip paints.
            tool: if button == 0 { self.tool } else { Tool::Mouse },
            phase,
            button: BUTTONS[button],
            pos: self.pos,
            pressure: self.pressure.clamp(0.0, 1.0),
            tilt: self.tilt,
            azimuth: self.azimuth,
            timestamp,
        }));
    }

    pub fn moved(&self, out: &mut Output, time: u32) {
        if self.held == [false; 3] {
            self.send(out, time, 0, Phase::Hover);
        }
        for button in (0..3).filter(|i| self.held[*i]) {
            self.send(out, time, button, Phase::Move);
        }
    }

    pub fn press(&mut self, out: &mut Output, time: u32, button: PointerButton, pressed: bool) {
        let Some(button) = BUTTONS.iter().position(|b| *b == button) else {
            return;
        };
        if self.held[button] != pressed {
            self.held[button] = pressed;
            let phase = if pressed { Phase::Down } else { Phase::Up };
            self.send(out, time, button, phase);
        }
    }

    /// It is gone, perhaps in the middle of a stroke.
    pub fn leave(&mut self, out: &mut Output, time: u32) {
        for button in (0..3).filter(|i| self.held[*i]) {
            self.send(out, time, button, Phase::Cancel);
        }
        self.held = [false; 3];
        out.input.send(InputEvent::PointerLeft);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clock_follows_the_server() {
        let mut clock = Clock {
            started: Instant::now() - Duration::from_secs(10),
            anchor: None,
            last: Duration::ZERO,
        };
        let first = clock.time(u32::MAX - 1);
        assert!(first >= Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(30));
        // Past the largest number.
        let apart = clock.time(18) - first;
        assert!(apart.abs_diff(Duration::from_millis(20)) < Duration::from_millis(2));
        // Never back, and never ahead.
        assert!(clock.time(5) >= first + apart);
        assert!(clock.time(60_000) <= clock.started.elapsed());
    }
}
