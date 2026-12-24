//! Pen input straight from `WM_POINTER`.
//!
//! winit merges pens with touch, drops tilt, and hands on only the newest of the samples that
//! Windows batches into one message. This takes pen messages before winit sees them.

use app_shell::{InputEvent, InputSender};
use core_engine::{InputSample, Phase, PointerButton, Tool};
use glam::Vec2;
use std::cell::Cell;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows_sys::Win32::UI::Input::Pointer::{
    GetPointerDeviceRects, GetPointerPenInfo, GetPointerPenInfoHistory, GetPointerType,
    POINTER_FLAG_CANCELED, POINTER_FLAG_INCONTACT, POINTER_PEN_INFO,
};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    PEN_FLAG_ERASER, PEN_FLAG_INVERTED, PEN_MASK_PRESSURE, PEN_MASK_TILT_X, PEN_MASK_TILT_Y,
    PT_PEN, WM_POINTERCAPTURECHANGED, WM_POINTERDOWN, WM_POINTERUP, WM_POINTERUPDATE,
};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;

const SUBCLASS_ID: usize = 1;

/// Asks which system gestures to run on this window. Not in windows-sys.
const WM_TABLET_QUERYSYSTEMGESTURESTATUS: u32 = 0x02CC;
/// Press-and-hold, tap and barrel feedback, flicks, and touch-and-hold. They delay the start
/// of every stroke while Windows waits to see whether it is a gesture.
const DISABLE_SYSTEM_GESTURES: LRESULT = 0x1 | 0x8 | 0x10 | 0x100 | 0x200 | 0x10000;

/// Routes pen input to the engine for as long as it lives.
pub struct PenHook {
    hwnd: HWND,
    state: *mut State,
}

struct State {
    input: InputSender,
    clock: Clock,
    /// The pen currently touching the surface.
    in_contact: Cell<Option<u32>>,
}

/// Converts performance counter values to time since the app started.
struct Clock {
    started: Instant,
    counter_at_start: u64,
    frequency: f64,
}

impl Clock {
    fn new(started: Instant) -> Self {
        let (mut counter, mut frequency) = (0i64, 0i64);
        // SAFETY: both pointers are valid for writes. Neither call can fail since Windows XP.
        unsafe {
            QueryPerformanceFrequency(&mut frequency);
            QueryPerformanceCounter(&mut counter);
        }
        let elapsed = (started.elapsed().as_secs_f64() * frequency as f64) as u64;
        Self {
            started,
            counter_at_start: (counter as u64).saturating_sub(elapsed),
            frequency: frequency as f64,
        }
    }

    fn time(&self, counter: u64) -> Duration {
        if counter == 0 {
            // Some drivers leave it out.
            return self.started.elapsed();
        }
        Duration::from_secs_f64(
            counter.saturating_sub(self.counter_at_start) as f64 / self.frequency,
        )
    }
}

impl PenHook {
    /// Must run on the thread that owns `window`, and be dropped there before it.
    pub fn install(window: &Window, input: InputSender, started: Instant) -> Option<Self> {
        let RawWindowHandle::Win32(handle) = window.window_handle().ok()?.as_raw() else {
            return None;
        };
        let hwnd = handle.hwnd.get() as HWND;
        let state = Box::into_raw(Box::new(State {
            input,
            clock: Clock::new(started),
            in_contact: Cell::new(None),
        }));
        // SAFETY: `state` stays valid until `drop` has removed the subclass.
        let installed =
            unsafe { SetWindowSubclass(hwnd, Some(window_proc), SUBCLASS_ID, state as usize) };
        let hook = Self { hwnd, state };
        if installed == 0 {
            log::warn!("pen pressure is unavailable: could not hook the window");
            return None;
        }
        Some(hook)
    }
}

impl Drop for PenHook {
    fn drop(&mut self) {
        // SAFETY: called on the window's thread, so no message is being handled right now, and
        // afterwards nothing refers to `state` any more.
        unsafe {
            RemoveWindowSubclass(self.hwnd, Some(window_proc), SUBCLASS_ID);
            drop(Box::from_raw(self.state));
        }
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    state: usize,
) -> LRESULT {
    // SAFETY: `PenHook` keeps the state alive while this procedure is installed.
    let state = unsafe { &*(state as *const State) };
    let handled = match message {
        WM_TABLET_QUERYSYSTEMGESTURESTATUS => return DISABLE_SYSTEM_GESTURES,
        WM_POINTERDOWN | WM_POINTERUPDATE | WM_POINTERUP | WM_POINTERCAPTURECHANGED => {
            // The low word of wparam is the pointer id.
            state.pointer_message(hwnd, message, (wparam & 0xFFFF) as u32)
        }
        _ => false,
    };
    if handled {
        // Passing it on would make Windows synthesise mouse input from the pen.
        return 0;
    }
    // SAFETY: forwards the arguments this procedure was called with.
    unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
}

impl State {
    /// Returns whether the message was about a pen.
    fn pointer_message(&self, hwnd: HWND, message: u32, id: u32) -> bool {
        let mut kind = 0;
        // SAFETY: `kind` is valid for writes.
        if unsafe { GetPointerType(id, &mut kind) } == 0 || kind != PT_PEN {
            return false;
        }
        let mut newest = POINTER_PEN_INFO::default();
        // SAFETY: `newest` is valid for writes.
        if unsafe { GetPointerPenInfo(id, &mut newest) } == 0 {
            return false;
        }
        match message {
            WM_POINTERDOWN => {
                self.in_contact.set(Some(id));
                self.send(hwnd, &newest, Phase::Down);
            }
            WM_POINTERUP => {
                self.in_contact.set(None);
                let canceled = newest.pointerInfo.pointerFlags & POINTER_FLAG_CANCELED != 0;
                self.send(
                    hwnd,
                    &newest,
                    if canceled { Phase::Cancel } else { Phase::Up },
                );
            }
            WM_POINTERCAPTURECHANGED => {
                if self.in_contact.take() == Some(id) {
                    self.send(hwnd, &newest, Phase::Cancel);
                }
            }
            _ => {
                for info in history(id, newest).iter().rev() {
                    let touching = info.pointerInfo.pointerFlags & POINTER_FLAG_INCONTACT != 0;
                    let phase = if touching { Phase::Move } else { Phase::Hover };
                    self.send(hwnd, info, phase);
                }
            }
        }
        true
    }

    fn send(&self, hwnd: HWND, info: &POINTER_PEN_INFO, phase: Phase) {
        let eraser = info.penFlags & (PEN_FLAG_ERASER | PEN_FLAG_INVERTED) != 0;
        let has = |bit| info.penMask & bit != 0;
        let degrees = |bit, value: i32| if has(bit) { value as f32 } else { 0.0 };
        let (tilt, azimuth) = tilt_and_azimuth(
            degrees(PEN_MASK_TILT_X, info.tiltX),
            degrees(PEN_MASK_TILT_Y, info.tiltY),
        );
        self.input.send(InputEvent::Pointer(InputSample {
            pointer_id: info.pointerInfo.pointerId as u64,
            tool: if eraser { Tool::Eraser } else { Tool::Pen },
            phase,
            button: PointerButton::Primary,
            pos: client_position(hwnd, info),
            pressure: if has(PEN_MASK_PRESSURE) {
                info.pressure as f32 / 1024.0
            } else {
                1.0
            },
            tilt,
            azimuth,
            timestamp: self.clock.time(info.pointerInfo.PerformanceCount),
        }));
    }
}

/// Every sample behind the current message, newest first.
fn history(id: u32, newest: POINTER_PEN_INFO) -> Vec<POINTER_PEN_INFO> {
    let mut count = newest.pointerInfo.historyCount;
    if count <= 1 {
        return vec![newest];
    }
    let mut infos = vec![POINTER_PEN_INFO::default(); count as usize];
    // SAFETY: `infos` has room for `count` entries.
    if unsafe { GetPointerPenInfoHistory(id, &mut count, infos.as_mut_ptr()) } == 0 {
        return vec![newest];
    }
    infos.truncate(count as usize);
    infos
}

/// Position in the window at the pen's own resolution, which is far finer than pixels.
fn client_position(hwnd: HWND, info: &POINTER_PEN_INFO) -> Vec2 {
    let info = &info.pointerInfo;
    let (mut device, mut display) = (RECT::default(), RECT::default());
    // SAFETY: both rectangles are valid for writes.
    let known = unsafe { GetPointerDeviceRects(info.sourceDevice, &mut device, &mut display) };
    let size = |r: &RECT| Vec2::new((r.right - r.left) as f32, (r.bottom - r.top) as f32);
    let screen = if known != 0 && size(&device).min_element() > 0.0 {
        let at = info.ptHimetricLocationRaw;
        let on_device = Vec2::new((at.x - device.left) as f32, (at.y - device.top) as f32);
        Vec2::new(display.left as f32, display.top as f32)
            + on_device / size(&device) * size(&display)
    } else {
        Vec2::new(
            info.ptPixelLocationRaw.x as f32,
            info.ptPixelLocationRaw.y as f32,
        )
    };
    let mut origin = POINT { x: 0, y: 0 };
    // SAFETY: `origin` is valid for writes. Yields minus the window's position on screen.
    unsafe { ScreenToClient(hwnd, &mut origin) };
    screen + Vec2::new(origin.x as f32, origin.y as f32)
}

/// From the pen's lean along each screen axis, in degrees, to how far and which way it leans.
fn tilt_and_azimuth(x: f32, y: f32) -> (f32, f32) {
    // tan(90 deg) is infinite; no real pen gets there.
    let slope = |degrees: f32| degrees.clamp(-89.0, 89.0).to_radians().tan();
    let lean = Vec2::new(slope(x), slope(y));
    (lean.length().atan(), lean.y.atan2(lean.x))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tilt_conversion() {
        let check = |(x, y), (tilt, azimuth): (f32, f32)| {
            let got = tilt_and_azimuth(x, y);
            assert!((got.0.to_degrees() - tilt).abs() < 0.01, "{got:?}");
            assert!((got.1.to_degrees() - azimuth).abs() < 0.01, "{got:?}");
        };
        check((0.0, 0.0), (0.0, 0.0));
        check((40.0, 0.0), (40.0, 0.0));
        check((0.0, -40.0), (40.0, -90.0));
        check((45.0, 45.0), (54.7356, 45.0));
        assert!(tilt_and_azimuth(90.0, -90.0).0.is_finite());
    }

    #[test]
    fn clock_matches_the_apps_time() {
        let started = Instant::now() - Duration::from_secs(5);
        let clock = Clock::new(started);
        let mut counter = 0;
        // SAFETY: `counter` is valid for writes.
        unsafe { QueryPerformanceCounter(&mut counter) };
        let error = clock.time(counter as u64).abs_diff(started.elapsed());
        assert!(error < Duration::from_millis(5), "{error:?}");
    }
}
