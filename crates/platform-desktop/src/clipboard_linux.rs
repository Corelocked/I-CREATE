//! Pictures on the clipboard of X11 and Wayland. Programs there hand over what they copied only
//! when someone wants it, so the connection has to stay open for as long as the app runs.

use app_shell::{Clipping, NOTHING_TO_PASTE, Pasted, to_png};
use arboard::{Clipboard, Error, ImageData};
use std::cell::RefCell;
use std::path::Path;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

const PICTURES: [&str; 5] = ["png", "jpg", "jpeg", "jfif", "webp"];

type Job = Box<dyn FnOnce() + Send>;

static JOBS: Mutex<Option<(Sender<Job>, JoinHandle<()>)>> = Mutex::new(None);

thread_local! {
    static STATE: RefCell<State> = const { RefCell::new(State { clipboard: None, copied: None }) };
}

/// Only used by the thread for the clipboard.
struct State {
    clipboard: Option<Clipboard>,
    copied: Option<Copied>,
}

/// The last picture from here. Its file also says where it was on the canvas, which gets lost on
/// the way through the clipboard.
struct Copied {
    size: (usize, usize),
    rgba: Vec<u8>,
    png: Arc<Vec<u8>>,
}

/// Do something with the clipboard once everything before it is done. Returns at once.
pub fn later(job: impl FnOnce() + Send + 'static) {
    let mut jobs = JOBS.lock().unwrap_or_else(|e| e.into_inner());
    if jobs.is_none() {
        let (sender, receiver) = channel::<Job>();
        let started = std::thread::Builder::new()
            .name("clipboard".into())
            .spawn(move || {
                receiver.into_iter().for_each(|job| job());
                // Gives a clipboard manager, if there is one, the chance to keep the picture.
                STATE.with_borrow_mut(|state| state.clipboard = None);
            });
        match started {
            Ok(thread) => *jobs = Some((sender, thread)),
            Err(e) => log::error!("could not start the thread for the clipboard: {e}"),
        }
    }
    if let Some((sender, _)) = &*jobs
        && sender.send(Box::new(job)).is_err()
    {
        log::error!("the thread for the clipboard is gone");
    }
}

/// Before the app ends. What it copied would be gone otherwise.
pub fn finish() {
    let jobs = JOBS.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some((sender, thread)) = jobs {
        drop(sender);
        let _ = thread.join();
    }
}

impl State {
    fn clipboard(&mut self) -> Result<&mut Clipboard, String> {
        if self.clipboard.is_none() {
            self.clipboard = Some(Clipboard::new().map_err(|e| e.to_string())?);
        }
        self.clipboard.as_mut().ok_or_else(|| "it is gone".into())
    }

    fn copy(&mut self, clipping: &Clipping) -> Result<(), String> {
        let size = (clipping.width as usize, clipping.height as usize);
        let picture = ImageData {
            width: size.0,
            height: size.1,
            bytes: (&clipping.rgba[..]).into(),
        };
        self.copied = None;
        let set = self.clipboard()?.set_image(picture);
        set.map_err(|e| e.to_string())?;
        self.copied = Some(Copied {
            size,
            rgba: clipping.rgba.clone(),
            png: Arc::new(clipping.png.clone()),
        });
        Ok(())
    }

    fn paste(&mut self) -> Result<Pasted, String> {
        let clipboard = self.clipboard()?;
        let picture = match clipboard.get_image() {
            Ok(picture) => picture,
            Err(e) => {
                // File managers only say where the file is, and some programs answer with that
                // whatever they are asked for.
                let files = clipboard.get().file_list().unwrap_or_default();
                let file = files.into_iter().find(|path| is_picture(path));
                return file.map(Pasted::File).ok_or_else(|| match e {
                    Error::ContentNotAvailable => NOTHING_TO_PASTE.into(),
                    Error::ConversionFailure => "This kind of picture cannot be pasted".into(),
                    e => e.to_string(),
                });
            }
        };
        let size = (picture.width, picture.height);
        if let Some(copied) = &self.copied
            && copied.size == size
            && copied.rgba[..] == picture.bytes[..]
        {
            return Ok(Pasted::Png(copied.png.clone()));
        }
        let png = to_png(size.0 as u32, size.1 as u32, &picture.bytes)?;
        Ok(Pasted::Png(Arc::new(png)))
    }
}

pub fn copy(clipping: &Clipping) -> Result<(), String> {
    STATE.with_borrow_mut(|state| state.copy(clipping))
}

pub fn paste() -> Result<Pasted, String> {
    STATE.with_borrow_mut(State::paste)
}

/// Whether it is one, or at least says so.
fn is_picture(path: &Path) -> bool {
    let extension = path.extension().unwrap_or_default();
    PICTURES.iter().any(|e| extension.eq_ignore_ascii_case(e)) && path.is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Takes the clipboard of whoever runs it, and a display.
    #[test]
    #[ignore = "uses the real clipboard"]
    fn pictures_come_back() {
        let rgba: Vec<u8> = (0..64 * 48 * 4).map(|i| (i * 7 % 256) as u8).collect();
        let clipping = Clipping {
            width: 64,
            height: 48,
            png: to_png(64, 48, &rgba).unwrap(),
            rgba,
        };
        copy(&clipping).unwrap();
        // The very same file, with everything that it says.
        assert_eq!(
            paste().unwrap(),
            Pasted::Png(Arc::new(clipping.png.clone()))
        );
        // And the same picture if it comes from elsewhere.
        STATE.with_borrow_mut(|state| state.copied = None);
        assert_eq!(paste().unwrap(), Pasted::Png(Arc::new(clipping.png)));
    }
}
