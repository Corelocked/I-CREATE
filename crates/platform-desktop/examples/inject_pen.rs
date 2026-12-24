//! Draws in a running I-CREATE window with a synthetic Windows pen, to exercise the real
//! `WM_POINTER` path without a tablet: `cargo run -p platform-desktop --example inject_pen`.

#[cfg(not(windows))]
fn main() {
    eprintln!("this only works on Windows");
}

#[cfg(windows)]
fn main() -> Result<(), String> {
    windows::run()
}

#[cfg(windows)]
mod windows {
    use std::ptr::null_mut;
    use std::time::Duration;
    use windows_sys::Win32::Foundation::{GetLastError, HWND, POINT, RECT};
    use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
    use windows_sys::Win32::UI::Controls::{
        CreateSyntheticPointerDevice, DestroySyntheticPointerDevice, HSYNTHETICPOINTERDEVICE,
        POINTER_FEEDBACK_NONE, POINTER_TYPE_INFO, POINTER_TYPE_INFO_0,
    };
    use windows_sys::Win32::UI::Input::Pointer::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    struct Pen {
        device: HSYNTHETICPOINTERDEVICE,
        window: HWND,
        origin: POINT,
    }

    #[derive(Clone, Copy)]
    struct Pose {
        x: f32,
        y: f32,
        pressure: f32,
        tilt_x: i32,
        eraser: bool,
    }

    pub fn run() -> Result<(), String> {
        let title: Vec<u16> = "I-CREATE\0".encode_utf16().collect();
        // SAFETY: plain Win32 calls with pointers to live locals.
        unsafe {
            SetProcessDPIAware();
            let window = FindWindowW(null_mut(), title.as_ptr());
            if window.is_null() {
                return Err("start I-CREATE first".into());
            }
            raise(window, HWND_TOPMOST);
            std::thread::sleep(Duration::from_millis(300));
            let mut client = RECT::default();
            GetClientRect(window, &mut client);
            let mut origin = POINT { x: 0, y: 0 };
            ClientToScreen(window, &mut origin);
            let device = CreateSyntheticPointerDevice(PT_PEN, 1, POINTER_FEEDBACK_NONE);
            if device.is_null() {
                let error = GetLastError();
                raise(window, HWND_NOTOPMOST);
                return Err(format!("no synthetic pen: error {error}"));
            }
            let pen = Pen {
                device,
                window,
                origin,
            };
            let result = pen.draw(client.right as f32, client.bottom as f32);
            DestroySyntheticPointerDevice(device);
            raise(window, HWND_NOTOPMOST);
            result
        }
    }

    /// Pen input goes to whatever is under it, so keep the window in front while drawing.
    fn raise(window: HWND, order: HWND) {
        // SAFETY: plain Win32 call; a stale window handle only makes it fail.
        unsafe { SetWindowPos(window, order, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE) };
    }

    impl Pen {
        fn draw(&self, width: f32, height: f32) -> Result<(), String> {
            let pose = |x: f32, y: f32| Pose {
                x: width * x,
                y: height * y,
                pressure: 0.5,
                tilt_x: 0,
                eraser: false,
            };
            // A wave that swells from nothing to full pressure and back.
            self.stroke(240, |t| Pose {
                pressure: (t * std::f32::consts::PI).sin(),
                ..pose(0.36 + 0.3 * t, 0.3 + 0.08 * (t * 19.0).sin())
            })?;
            // The same line upright and tilted; only brushes that react to tilt differ.
            self.stroke(120, |t| pose(0.36 + 0.3 * t, 0.55))?;
            self.stroke(120, |t| Pose {
                tilt_x: 60,
                ..pose(0.36 + 0.3 * t, 0.7)
            })?;
            // Rub out a vertical band with the eraser end.
            self.stroke(120, |t| Pose {
                eraser: true,
                pressure: 1.0,
                ..pose(0.5, 0.15 + 0.65 * t)
            })
        }

        fn stroke(&self, samples: u32, path: impl Fn(f32) -> Pose) -> Result<(), String> {
            let start = path(0.0);
            for _ in 0..5 {
                self.inject(start, POINTER_FLAG_UPDATE | POINTER_FLAG_INRANGE)?;
            }
            let touching = POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT;
            self.inject(start, POINTER_FLAG_DOWN | touching)?;
            for i in 1..samples {
                let t = i as f32 / (samples - 1) as f32;
                self.inject(path(t), POINTER_FLAG_UPDATE | touching)?;
            }
            self.inject(path(1.0), POINTER_FLAG_UP | POINTER_FLAG_INRANGE)?;
            self.inject(path(1.0), POINTER_FLAG_UPDATE)
        }

        fn inject(&self, pose: Pose, flags: u32) -> Result<(), String> {
            let at = POINT {
                x: self.origin.x + pose.x as i32,
                y: self.origin.y + pose.y as i32,
            };
            let mut info = POINTER_PEN_INFO {
                // Upside down while hovering, erasing once it touches.
                penFlags: match (pose.eraser, flags & POINTER_FLAG_INCONTACT != 0) {
                    (false, _) => 0,
                    (true, false) => PEN_FLAG_INVERTED,
                    (true, true) => PEN_FLAG_ERASER,
                },
                penMask: PEN_MASK_PRESSURE | PEN_MASK_TILT_X | PEN_MASK_TILT_Y,
                pressure: (pose.pressure * 1024.0) as u32,
                tiltX: pose.tilt_x,
                ..Default::default()
            };
            info.pointerInfo.pointerType = PT_PEN;
            info.pointerInfo.pointerFlags = flags;
            info.pointerInfo.ptPixelLocation = at;
            let input = POINTER_TYPE_INFO {
                r#type: PT_PEN,
                Anonymous: POINTER_TYPE_INFO_0 { penInfo: info },
            };
            // SAFETY: plain Win32 calls with pointers to live locals.
            unsafe {
                // Never draw into some other program that happens to be in front.
                if GetAncestor(WindowFromPoint(at), GA_ROOT) != self.window {
                    return Err("another window covers I-CREATE".into());
                }
                if InjectSyntheticPointerInput(self.device, &input, 1) == 0 {
                    return Err(format!("injection failed: error {}", GetLastError()));
                }
            }
            std::thread::sleep(Duration::from_millis(4));
            Ok(())
        }
    }
}
