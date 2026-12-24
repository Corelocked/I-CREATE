//! Files: the native document format and PNG export.
//!
//! A document is a zip archive with
//! - `document.json`: canvas size, background and layers, see [`Meta`],
//! - `preview.png`: a small picture of the whole canvas,
//! - `large.png`: a larger one, not in all documents,
//! - `tiles/LAYER/X_Y`: one 256 by 256 tile of premultiplied RGBA8, for every tile with paint.

mod document;
mod error;
mod image;

use std::path::{Path, PathBuf};

pub use document::{DocumentReader, DocumentWriter, Meta, read_meta, read_preview, read_timelapse};
pub use error::Error;
pub use image::{Picture, save_png};

/// Without the dot.
pub const EXTENSION: &str = "icreate";

/// Files are written under this name first and renamed once complete.
fn temporary_path(target: &Path) -> PathBuf {
    let mut name = target.file_name().unwrap_or_default().to_owned();
    name.push(".saving");
    target.with_file_name(name)
}
