//! Copying, pasting, what other apps send, and the picture to look at while painting.

use super::{Engine, Message, READING};
use crate::adding::{Adding, Source};
use crate::clipping::{self, Clipping, Pasted};
use crate::files::{Copying, Target};
use crate::film::Film;
use crate::new_canvas::{NewCanvas, SIDES};
use crate::reference::{self, Levels, Reference};
use crate::{FileRequest, Leave, ShellRequest, import};
use core_engine::{CanvasSize, LayerStack, Surface};
use glam::IVec2;
use gpu_renderer::PendingPixels;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Larger than the window ever is on most screens.
const OVERVIEW: u32 = 1024;

/// What is on its way between here and other apps.
#[derive(Default)]
pub(super) struct Sharing {
    /// The clipboard does not have the last copy yet.
    pub(super) copying: bool,
    /// The user already wants that one.
    paste_waits: bool,
    /// Sent by another app before there was a renderer.
    early: Option<PathBuf>,
    /// A picture that has to wait for the canvas that is made for it.
    arriving: Option<(Adding, NewCanvas)>,
    /// Stops reading the picture to look at.
    pub(super) fetching: Option<Arc<AtomicBool>>,
    /// It changed while the document was being saved, so what is written has the one before.
    pub(super) outdated: bool,
    overview: Overview,
}

/// The artwork itself in the window for pictures to look at.
#[derive(Default)]
struct Overview {
    /// A picture that is not here yet, and its size.
    pending: Option<(PendingPixels, (u32, u32))>,
    /// The canvas revision it shows.
    seen: Option<u64>,
}

impl Engine {
    // The clipboard

    pub(super) fn copy(&mut self, what: Copying) {
        if self.sharing.copying {
            self.ui.notify("One moment, the last copy is not ready yet");
            return;
        }
        let Some(renderer) = &mut self.renderer else {
            return;
        };
        let (gpu, canvas) = (&renderer.gpu, &mut renderer.canvas);
        let problem = match canvas.layers().surface() {
            _ if what == Copying::All => None,
            Surface::Paint => None,
            Surface::Folder => Some("This is a folder. Choose a layer in it to copy"),
            Surface::Mask => Some("Choose the paint of this layer to copy it, not its mask"),
        };
        if let Some(problem) = problem {
            self.warn(problem);
            return;
        }
        let selected = canvas.selection().is_some();
        let layers = canvas.layers();
        if what == Copying::Cut && !layers.is_shown(layers.active().id) {
            self.warn("This layer is hidden");
            return;
        }
        let (width, height, rgba, place) = if what == Copying::All {
            let size = canvas.size();
            match canvas.flat_pixels(gpu) {
                Ok(rgba) => (size.width, size.height, rgba, IVec2::ZERO),
                Err(_) => {
                    // Says the same, but not what it was for.
                    canvas.take_ran_out();
                    self.warn("Not enough graphics memory to copy this. Merge or delete layers");
                    return;
                }
            }
        } else {
            let Some(cutout) = canvas.cutout(gpu) else {
                self.warn(if selected {
                    "There is no paint on this layer where you selected"
                } else {
                    "There is no paint to copy on this layer"
                });
                return;
            };
            (cutout.width, cutout.height, cutout.rgba, cutout.origin)
        };
        let outbox = self.config.outbox.clone();
        let sender = self.sender.clone();
        let write = move || {
            let mut rgba = rgba;
            if what != Copying::All {
                clipping::unmultiply(&mut rgba);
            }
            let request = Clipping::new(width, height, rgba, place)
                .and_then(|clipping| request(clipping, outbox.as_deref()));
            let _ = sender.send(Message::CopyReady(request));
        };
        let started = std::thread::Builder::new().name("copying".into());
        if let Err(e) = started.spawn(write) {
            self.warn(format!("Could not copy: {e}"));
            return;
        }
        self.sharing.copying = true;
        if what == Copying::Cut {
            self.take_away(selected);
        }
    }

    /// The second half of cutting. Undo brings it back, whatever happens to the clipboard.
    fn take_away(&mut self, selected: bool) {
        let Some(renderer) = &mut self.renderer else {
            return;
        };
        let (gpu, canvas) = (&renderer.gpu, &mut renderer.canvas);
        if !selected {
            canvas.clear_layer(gpu, canvas.layers().active().id);
        } else if canvas.erase_selected(gpu).is_err() {
            canvas.take_ran_out();
            self.warn("Not enough graphics memory to cut this, so it was only copied");
        }
        self.ui.invalidate();
        self.dirty = true;
    }

    pub(super) fn copy_ready(&mut self, request: Result<ShellRequest, String>) {
        self.sharing.copying = false;
        match request {
            // The answer comes later, but the platform does one after the other.
            Ok(request) => (self.config.on_request)(request),
            Err(e) => self.copied(Err(e)),
        }
        if std::mem::take(&mut self.sharing.paste_waits) {
            self.paste();
        }
    }

    pub(super) fn copied(&mut self, result: Result<(), String>) {
        match result {
            Ok(()) => self.ui.notify("Copied"),
            Err(e) => self.warn(format!("Could not copy: {e}")),
        }
        self.dirty |= self.active.is_some();
    }

    pub(super) fn paste(&mut self) {
        if self.sharing.copying {
            self.sharing.paste_waits = true;
        } else if self.canvas_shown() && self.has_room_for_layer() {
            (self.config.on_request)(ShellRequest::Paste);
        }
    }

    pub(super) fn pasted(&mut self, result: Result<Pasted, String>) {
        match result {
            Ok(picture) => self.add_picture(Source::Clipboard(picture)),
            Err(e) => self.warn(e),
        }
    }

    // Other apps

    pub(super) fn share(&mut self, path: PathBuf) {
        if let Some(renderer) = &mut self.renderer
            && self.saver.export_to(renderer, Target::Share(path)).is_err()
        {
            renderer.canvas.take_ran_out();
            self.warn("Not enough graphics memory to share this. Merge or delete layers first");
        }
    }

    /// Another app sent a picture.
    pub(super) fn shared(&mut self, path: PathBuf) {
        if self.renderer.is_none() {
            self.sharing.early = Some(path);
        } else {
            self.read_picture(Source::Shared(path));
        }
    }

    /// There is a renderer now.
    pub(super) fn take_early(&mut self) {
        if let Some(path) = self.sharing.early.take() {
            self.file_command(crate::FileCommand::Shared(path));
        }
    }

    /// Whether what was just read needs a canvas of its own, which is on its way then.
    pub(super) fn makes_canvas(&mut self) -> bool {
        let wanted = |a: &mut Adding| a.shared && a.loaded.is_some();
        if !self.app.in_gallery || !self.adding.as_mut().is_some_and(wanted) {
            return false;
        }
        let Some(adding) = self.adding.take() else {
            return false;
        };
        let size = adding.loaded.as_ref().map(|l| l.picture.size());
        let (width, height) = size.unwrap_or_default();
        let side = |v: u32| v.clamp(*SIDES.start(), *SIDES.end());
        let new = NewCanvas {
            name: adding.name.clone(),
            size: CanvasSize::new(side(width), side(height)),
            background: LayerStack::default().background,
        };
        self.sharing.arriving = Some((adding, new.clone()));
        self.file_request(FileRequest::Leave(Leave::New(new)));
        true
    }

    /// The picture that `leave` makes room for, if that is why it happens.
    pub(super) fn take_arriving(&mut self, leave: &Leave) -> Option<Adding> {
        let (adding, new) = self.sharing.arriving.take()?;
        matches!(leave, Leave::New(now) if *now == new).then_some(adding)
    }

    // The picture to look at

    /// Read one that the user chose.
    pub(super) fn choose_reference(&mut self, path: PathBuf) {
        self.ui.notify_long(READING);
        self.fetch_reference(move |stop| {
            let bytes = import::read(&path)?;
            reference::from_picture(&bytes, stop)
        });
    }

    /// The one of the document that has just been opened, if it has one.
    pub(super) fn open_reference(&mut self, path: Option<&Path>) {
        self.stop_reference();
        if self.ui.notice_text() == Some(READING) {
            self.ui.clear_notice();
        }
        self.sharing.outdated = false;
        self.ui.reference.clear();
        self.sharing.overview = Overview::default();
        self.saver.reference = path.and_then(|path| match document_io::read_reference(path) {
            Ok(bytes) => bytes.map(Arc::new),
            Err(e) => {
                log::error!("could not read the reference picture: {e}");
                None
            }
        });
        if let Some(png) = self.saver.reference.clone() {
            self.fetch_reference(move |stop| reference::from_document(png, stop));
        }
    }

    fn stop_reference(&mut self) {
        if let Some(stop) = self.sharing.fetching.take() {
            stop.store(true, Ordering::Relaxed);
        }
    }

    fn fetch_reference(
        &mut self,
        read: impl FnOnce(&AtomicBool) -> Result<Reference, String> + Send + 'static,
    ) {
        self.stop_reference();
        let stop = Arc::new(AtomicBool::new(false));
        self.sharing.fetching = Some(stop.clone());
        let sender = self.sender.clone();
        // See `Adding` about the name.
        let thread = std::thread::Builder::new().name("picture".into());
        let started = thread.spawn(move || {
            let result = read(&stop);
            let _ = sender.send(Message::ReferenceReady(result, stop));
        });
        if let Err(e) = started {
            self.sharing.fetching = None;
            self.warn(format!("Could not read the picture: {e}"));
        }
    }

    pub(super) fn reference_ready(
        &mut self,
        result: Result<Reference, String>,
        stop: &Arc<AtomicBool>,
    ) {
        // Those that were given up are of no interest any more.
        if !(self.sharing.fetching.as_ref()).is_some_and(|now| Arc::ptr_eq(now, stop)) {
            return;
        }
        self.sharing.fetching = None;
        if self.ui.notice_text() == Some(READING) && self.adding.is_none() {
            self.ui.clear_notice();
        }
        match result {
            Ok(Reference { levels, png }) => {
                self.ui.reference.set_picture(levels);
                let known = self.saver.reference.replace(png.clone());
                if !known.is_some_and(|known| Arc::ptr_eq(&known, &png)) {
                    self.reference_changed();
                }
            }
            Err(e) => self.warn(format!("Could not read the reference picture: {e}")),
        }
        self.ui.invalidate();
        self.dirty |= self.active.is_some();
    }

    /// The file does not have it yet. An empty canvas does not get one just for that.
    fn reference_changed(&mut self) {
        self.sharing.outdated = self.saver.is_busy();
        if self.document.stamp.is_some() || self.is_unsaved() {
            self.document.saved = None;
            self.session_revision = u64::MAX;
        }
    }

    /// The user closed the window.
    pub(super) fn keep_reference(&mut self) {
        if self.ui.reference.take_closed() {
            self.sharing.overview = Overview::default();
            if self.saver.reference.take().is_some() {
                self.reference_changed();
            }
        }
    }

    pub(super) fn show_overview(&mut self) {
        self.sharing.overview = Overview::default();
        self.ui.reference.show_canvas(true);
        self.ui.invalidate();
    }

    /// Whether the overview is out of date and can be brought up to date.
    pub(super) fn overview_is_due(&self) -> bool {
        let Some(renderer) = &self.renderer else {
            return false;
        };
        let overview = &self.sharing.overview;
        self.ui.reference.shows_canvas
            && self.canvas_shown()
            && self.app.ui_shown()
            && !self.app.is_drawing()
            && !self.app.is_undecided()
            && (overview.pending.is_some() || overview.seen != Some(renderer.canvas.revision()))
    }

    /// Never waits for the GPU, so this has to be called until it is done.
    pub(super) fn update_overview(&mut self) {
        if !self.ui.reference.shows_canvas {
            // It will not come back by itself.
            self.sharing.overview = Overview::default();
        }
        if !self.overview_is_due() {
            return;
        }
        let Some(renderer) = &mut self.renderer else {
            return;
        };
        let overview = &mut self.sharing.overview;
        if let Some((pending, size)) = overview.pending.take() {
            match pending.try_take(&renderer.gpu) {
                Ok(Some(rgba)) => {
                    let levels = Levels::new(size.0 as usize, size.1 as usize, &rgba);
                    self.ui.reference.set_canvas(levels);
                    self.ui.invalidate();
                    self.dirty = true;
                }
                Ok(None) => {}
                Err(pending) => overview.pending = Some((pending, size)),
            }
        } else {
            overview.seen = Some(renderer.canvas.revision());
            let canvas = renderer.canvas.size();
            // Small ones as they are.
            let room = (canvas.width.min(OVERVIEW), canvas.height.min(OVERVIEW));
            let size = Film::fit(room, canvas);
            overview.pending = Some((renderer.picture(size, true), size));
        }
    }
}

/// What the platform gets: the picture itself, or a file if it needs one.
fn request(clipping: Clipping, outbox: Option<&Path>) -> Result<ShellRequest, String> {
    let Some(outbox) = outbox else {
        return Ok(ShellRequest::Copy(Arc::new(clipping)));
    };
    let folder = outbox.join("clipboard");
    let path = folder.join("Picture.png");
    std::fs::create_dir_all(&folder)
        .and_then(|()| std::fs::write(&path, &clipping.png))
        .map_err(|e| e.to_string())?;
    Ok(ShellRequest::CopyFile(path))
}
