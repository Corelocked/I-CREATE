//! Gets a picture ready for the canvas on a thread of its own, as that takes a while.

use crate::{import, photo};
use gpu_renderer::{GpuContext, LoadedPicture};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

/// Enough to make a photo larger than most canvases, without taking all the memory of a tablet.
const ROOM: photo::Room = photo::Room {
    side: 8192,
    pixels: 1 << 24,
};

/// With how many times larger it is in its file.
pub type Loaded = (LoadedPicture, f32);

/// A picture that is not on the canvas yet. Given up when dropped.
pub struct Adding {
    /// Of the file, for messages.
    pub file: String,
    /// Of the layer it gets.
    pub name: String,
    /// Once it can be placed.
    pub loaded: Option<Loaded>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Adding {
    /// `done` is called on the other thread, with what [`is`](Self::is) can be asked.
    pub fn start(
        gpu: GpuContext,
        path: PathBuf,
        done: impl FnOnce(Result<Loaded, String>, Arc<AtomicBool>) + Send + 'static,
    ) -> std::io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let file = path.file_name().unwrap_or_default().to_string_lossy();
        let (file, name) = (file.into_owned(), photo::layer_name(&path));
        // Android's report of panics knows this name: here, they only mean that a file is odd.
        let thread = std::thread::Builder::new()
            .name("picture".into())
            .spawn(move || {
                let read = AssertUnwindSafe(|| load(&gpu, &path, &stopped));
                let result = catch_unwind(read);
                let result = result.unwrap_or_else(|_| Err("the file is damaged".into()));
                done(result, stopped);
            })?;
        Ok(Self {
            file,
            name,
            loaded: None,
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

fn load(gpu: &GpuContext, path: &Path, stop: &AtomicBool) -> Result<Loaded, String> {
    let bytes = import::read(path)?;
    let room = photo::Room {
        side: ROOM.side.min(gpu.device.limits().max_texture_dimension_2d),
        ..ROOM
    };
    let photo = photo::read(&bytes, room, stop)?;
    drop(bytes);
    if stop.load(Ordering::Relaxed) {
        return Err("it is not needed any more".into());
    }
    let (width, height) = (photo.width as u32, photo.height as u32);
    LoadedPicture::new(gpu, width, height, &photo.rgba)
        .map(|picture| (picture, photo.reduced))
        .map_err(|_| "there is not enough graphics memory".into())
}
