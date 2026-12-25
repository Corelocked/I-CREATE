//! Brushes outside of the app: brush files, the library on disk, and tips from pictures.
//!
//! A brush file is a zip archive with
//! - `brushes.json`: the settings of one or more brushes,
//! - `tips/N.png`: the tips they use, white where they paint.

mod error;
mod file;
mod gradients;
mod groups;
mod library;
mod palette;
mod picture;

pub use error::Error;
pub use file::{read_brushes, write_brushes};
pub use gradients::{Gradients, SavedGradient, SavedStop};
pub use groups::{BrushFolder, Groups, clean_name};
pub use library::{BrushId, Library, Opened, TOOLS};
pub use palette::Palette;
pub use picture::{has_transparency, tip_from_pixels, tip_from_png};

/// Without the dot.
pub const EXTENSION: &str = "icbrushes";
