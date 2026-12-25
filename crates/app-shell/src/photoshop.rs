//! Turns drawings from Photoshop into artworks, on a thread of its own as that takes a while.

use crate::new_canvas::SIDES;
use crate::photo;
use document_io::{DocumentWriter, Meta, Picture};
use std::collections::HashSet;
use std::collections::hash_map::DefaultHasher;
use std::fs::File;
use std::hash::Hasher;
use std::io::Read;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::JoinHandle;
use switch_io::psd::{Drawing, Limits, Problem};

/// Whether a file is one of these. Goes by what is in it, as names get lost on the way.
pub fn is_photoshop(path: &Path) -> bool {
    let mut start = Vec::new();
    let read = File::open(path).and_then(|file| file.take(6).read_to_end(&mut start));
    read.is_ok() && switch_io::psd::is_drawing(&start)
}

/// An artwork in a file that only exists until it was opened.
#[derive(Debug, PartialEq)]
pub struct Converted {
    pub path: PathBuf,
    /// What to call the artwork.
    pub name: String,
    /// What to tell the user.
    pub note: String,
}

impl Drop for Converted {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_file(&self.path)
            && self.path.exists()
        {
            log::error!("could not remove {}: {e}", self.path.display());
        }
    }
}

/// A drawing that is being read. Given up when dropped.
pub struct Reading {
    /// Of the file, for messages.
    pub file: String,
    /// Once it can be opened.
    pub ready: Option<Arc<Converted>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Reading {
    /// `folder` is where the artwork is kept until then. It can use up to `tiles`. `done` is
    /// called on the other thread, with what [`is`](Self::is) can be asked.
    pub fn start(
        path: PathBuf,
        folder: PathBuf,
        tiles: usize,
        done: impl FnOnce(Result<Converted, String>, Arc<AtomicBool>) + Send + 'static,
    ) -> std::io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let file = path.file_name().unwrap_or_default().to_string_lossy();
        let file = file.into_owned();
        // Android's report of panics knows this name: here, they only mean that a file is odd.
        let thread = std::thread::Builder::new()
            .name("picture".into())
            .spawn(move || {
                let read = AssertUnwindSafe(|| convert(&path, &folder, tiles, &stopped));
                let result = catch_unwind(read);
                let result = result.unwrap_or_else(|_| Err("the file is damaged".into()));
                done(result, stopped);
            })?;
        Ok(Self {
            file,
            ready: None,
            stop,
            thread: Some(thread),
        })
    }

    /// Whether this is the one that has just been read.
    pub fn is(&self, stop: &Arc<AtomicBool>) -> bool {
        Arc::ptr_eq(&self.stop, stop)
    }

    /// Give up and wait for the thread, so that it leaves no files behind.
    pub fn finish(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            log::error!("the thread for Photoshop files panicked");
        }
    }
}

impl Drop for Reading {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn convert(
    path: &Path,
    folder: &Path,
    tiles: usize,
    stop: &AtomicBool,
) -> Result<Converted, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let limits = Limits {
        side: *SIDES.end(),
        stop,
    };
    let mut drawing = Drawing::open(file, limits).map_err(|e| e.to_string())?;
    // Another window may do the same.
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    let number = COUNT.fetch_add(1, Ordering::Relaxed);
    let name = format!("photoshop-{}-{number}.icreate", std::process::id());
    std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    let target = folder.join(name);
    // Showing it takes some as well.
    let (columns, rows) = drawing.size.tile_counts();
    let tiles = tiles.saturating_sub((columns * rows) as usize + tiles / 16);
    let why = match write(&mut drawing, &target, tiles) {
        Ok(true) => None,
        Ok(false) => Some("Its layers need too much memory, so this is the finished picture"),
        Err(Problem::Damaged) if drawing.has_layers() => {
            Some("Some layers are damaged, so this is the finished picture")
        }
        Err(e) => return Err(e.to_string()),
    };
    if let Some(why) = why {
        drawing
            .flatten(why)
            .and_then(|()| write(&mut drawing, &target, usize::MAX))
            .map_err(|e| match e {
                Problem::Damaged => "its layers cannot be used, and there is no finished picture \
                                     of it in the file"
                    .into(),
                e => e.to_string(),
            })?;
    }
    let left_out = drawing.left_out.to_string();
    let note = if left_out.is_empty() {
        "Opened as a new artwork. The Photoshop file stays as it is".into()
    } else {
        format!("Opened as a new artwork. {left_out}")
    };
    Ok(Converted {
        path: target,
        name: photo::layer_name(path),
        note,
    })
}

/// Returns false, and leaves no file, if that would be more tiles than there may be.
fn write(drawing: &mut Drawing<'_, File>, target: &Path, most: usize) -> Result<bool, Problem> {
    let failed = |e: document_io::Error| match e {
        document_io::Error::Io(e) => Problem::Io(e),
        e => Problem::Io(std::io::Error::other(e.to_string())),
    };
    let meta = Meta {
        size: drawing.size,
        layers: drawing.layers.clone(),
        note: None,
        painted: 0,
    };
    // Nobody looks at this file.
    let preview = Picture {
        width: 1,
        height: 1,
        rgba: vec![0; 4],
    };
    let mut writer = DocumentWriter::create(target, &meta, &preview, None).map_err(failed)?;
    // Those that are the same share their memory later.
    let mut known = HashSet::new();
    let mut is_too_much = false;
    let read = drawing.read_tiles(&mut |id, rgba| {
        let mut hasher = DefaultHasher::new();
        hasher.write(rgba);
        known.insert(hasher.finish());
        if known.len() > most {
            is_too_much = true;
            return Err(Problem::Stopped);
        }
        writer.tile(id, rgba).map_err(failed)
    });
    if is_too_much {
        return Ok(false);
    }
    read?;
    writer.finish().map_err(failed)?;
    Ok(true)
}
