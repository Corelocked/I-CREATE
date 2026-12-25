//! Gets a picture ready for the canvas on a thread of its own, as that takes a while.

use crate::clipping::{self, Pasted};
use crate::import::{self, Imported};
use crate::photo;
use glam::IVec2;
use gpu_renderer::{GpuContext, LoadedPicture};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

/// Enough to make a photo larger than most canvases, without taking all the memory of a tablet.
const ROOM: photo::Room = photo::Room {
    side: 8192,
    pixels: 1 << 24,
};
/// What was copied here comes back as it was, if that is possible at all.
const OWN_ROOM: photo::Room = photo::Room {
    pixels: if cfg!(target_os = "android") {
        1 << 25
    } else {
        1 << 26
    },
    ..ROOM
};

/// Where a picture comes from.
#[derive(Clone, Debug)]
pub enum Source {
    File(PathBuf),
    Clipboard(Pasted),
    /// Another app handed it over, which may also be how a brush gets here.
    Shared(PathBuf),
}

pub struct Loaded {
    pub picture: LoadedPicture,
    /// How many times larger it is in its file.
    pub reduced: f32,
    /// Its first pixel on the canvas that it was copied from.
    pub place: Option<IVec2>,
}

/// What was in the file.
pub enum Found {
    Picture(Loaded),
    /// Brushes and palettes in QR codes.
    Codes(Imported),
}

/// A picture that is not on the canvas yet. Given up when dropped.
pub struct Adding {
    /// Of the file, for messages.
    pub file: String,
    /// Of the layer it gets.
    pub name: String,
    /// Once it can be placed.
    pub loaded: Option<Loaded>,
    /// It gets a canvas of its own if none is open.
    pub shared: bool,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Adding {
    /// `done` is called on the other thread, with what [`is`](Self::is) can be asked.
    pub fn start(
        gpu: GpuContext,
        source: Source,
        done: impl FnOnce(Result<Found, String>, Arc<AtomicBool>) + Send + 'static,
    ) -> std::io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let (file, name) = match &source {
            Source::File(path) | Source::Shared(path) | Source::Clipboard(Pasted::File(path)) => {
                let file = path.file_name().unwrap_or_default().to_string_lossy();
                (file.into_owned(), photo::layer_name(path))
            }
            Source::Clipboard(Pasted::Png(_)) => ("the picture".into(), "Pasted".into()),
        };
        let shared = matches!(source, Source::Shared(_));
        // Android's report of panics knows this name: here, they only mean that a file is odd.
        let thread = std::thread::Builder::new()
            .name("picture".into())
            .spawn(move || {
                let read = AssertUnwindSafe(|| load(&gpu, &source, &stopped));
                let result = catch_unwind(read);
                let result = result.unwrap_or_else(|_| Err("the file is damaged".into()));
                done(result, stopped);
            })?;
        Ok(Self {
            file,
            name,
            loaded: None,
            shared,
            stop,
            thread: Some(thread),
        })
    }

    /// Whether this is the one that has just been loaded.
    pub fn is(&self, stop: &Arc<AtomicBool>) -> bool {
        Arc::ptr_eq(&self.stop, stop)
    }

    /// Give up and wait for the thread, for when the graphics card is about to go away.
    pub fn finish(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            log::error!("the thread for pictures panicked");
        }
    }
}

impl Drop for Adding {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn load(gpu: &GpuContext, source: &Source, stop: &AtomicBool) -> Result<Found, String> {
    let bytes = match source {
        Source::File(path) | Source::Shared(path) | Source::Clipboard(Pasted::File(path)) => {
            Arc::new(import::read(path)?)
        }
        Source::Clipboard(Pasted::Png(bytes)) => bytes.clone(),
    };
    if matches!(source, Source::Shared(_))
        && let Some(codes) = import::codes_in(&bytes)
    {
        return Ok(Found::Codes(codes));
    }
    // Only if it was copied: a file that was saved from the clipboard is like any other.
    let place = matches!(source, Source::Clipboard(_))
        .then(|| clipping::place(&bytes))
        .flatten();
    let room = if place.is_some() { OWN_ROOM } else { ROOM };
    let room = photo::Room {
        side: room.side.min(gpu.device.limits().max_texture_dimension_2d),
        ..room
    };
    let photo = photo::read(&bytes, room, stop)?;
    drop(bytes);
    if stop.load(Ordering::Relaxed) {
        return Err("it is not needed any more".into());
    }
    let (width, height) = (photo.width as u32, photo.height as u32);
    let picture = LoadedPicture::new(gpu, width, height, &photo.rgba)
        .map_err(|_| "there is not enough graphics memory")?;
    Ok(Found::Picture(Loaded {
        picture,
        reduced: photo.reduced,
        place,
    }))
}
