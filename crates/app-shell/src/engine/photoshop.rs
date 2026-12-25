//! Opening and saving Photoshop files.

use super::{Engine, Message};
use crate::files::{Document, Target};
use crate::gallery::file_name;
use crate::photoshop::{Converted, Reading};
use crate::{FileRequest, Leave, files};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

const READING: &str = "Reading the Photoshop file...";

impl Engine {
    /// It becomes an artwork of its own, and the file stays as it is. What is on the canvas is
    /// left only once that worked.
    pub(super) fn open_photoshop(&mut self, path: PathBuf) {
        if self.renderer.is_none() {
            // The last session is about to come back, which would give it up.
            return self.shared(path);
        }
        let folder = self.config.outbox.clone();
        let folder = folder.unwrap_or_else(std::env::temp_dir);
        let tiles = self.config.budget.gpu_tiles as usize;
        let sender = self.sender.clone();
        let done = move |result: Result<Converted, String>, stop| {
            let _ = sender.send(Message::PhotoshopRead(result.map(Arc::new), stop));
        };
        match Reading::start(path, folder, tiles, done) {
            Ok(reading) => {
                self.photoshop = Some(reading);
                self.ui.notify_long(READING);
            }
            Err(e) => self.warn(format!("Could not open the Photoshop file: {e}")),
        }
        self.dirty |= self.active.is_some();
    }

    pub(super) fn photoshop_read(
        &mut self,
        result: Result<Arc<Converted>, String>,
        stop: &Arc<AtomicBool>,
    ) {
        // Those that were given up are of no interest any more.
        let Some(reading) = self.photoshop.as_mut().filter(|r| r.is(stop)) else {
            return;
        };
        if self.ui.notice_text() == Some(READING) {
            self.ui.clear_notice();
        }
        match result {
            Ok(converted) => reading.ready = Some(converted),
            Err(e) => {
                let text = format!("Could not open {}: {e}", reading.file);
                self.photoshop = None;
                self.warn(text);
            }
        }
        self.dirty |= self.active.is_some();
    }

    /// Not in the middle of anything.
    pub(super) fn can_leave_for_photoshop(&self) -> bool {
        let is_ready = self.photoshop.as_ref().is_some_and(|r| r.ready.is_some());
        is_ready
            && self.renderer.is_some()
            && !self.app.is_drawing()
            && !self.app.can_abandon()
            && !self.ui.has_window()
    }

    /// Put the current document away for a drawing that has been read.
    pub(super) fn leave_for_photoshop(&mut self) {
        if self.can_leave_for_photoshop()
            && let Some(converted) = self.photoshop.take().and_then(|mut r| r.ready.take())
        {
            self.file_request(FileRequest::Leave(Leave::Convert(converted)));
        }
    }

    /// The user went on to something else.
    pub(super) fn give_up_photoshop(&mut self) {
        if self.photoshop.take().is_some() && self.ui.notice_text() == Some(READING) {
            self.ui.clear_notice();
        }
    }

    /// Returns whether it is on the canvas now.
    pub(super) fn load_photoshop(&mut self, converted: &Converted) -> bool {
        let Some(renderer) = &mut self.renderer else {
            return false;
        };
        if let Err(e) = files::load(renderer, &converted.path, self.config.budget) {
            self.warn(format!("Could not open {}: {e}", converted.name));
            return false;
        }
        self.document = Document {
            // It is saved there like one that has just been painted.
            path: (self.gallery.as_ref()).map(|g| g.free_path(&converted.name, None)),
            title: Some(file_name(&converted.name)),
            ..Default::default()
        };
        true
    }

    pub(super) fn export_photoshop(&mut self, path: PathBuf) {
        if let Some(renderer) = &mut self.renderer
            && (self.saver)
                .export_photoshop(renderer, Target::Export(path))
                .is_err()
        {
            // Says the same, but not what it was for.
            renderer.canvas.take_ran_out();
            self.warn("Not enough graphics memory to export. Merge or delete layers first");
        }
    }
}
