//! Reads what other painting apps export, for people who switch from them, and writes drawings
//! that they can open.

mod bplist;
mod bytes;
pub mod ibis;
pub mod photoshop;
pub mod procreate;
pub mod psd;
pub mod qr;

pub use qr::brightness;

use brush_engine::Brush;

use std::fmt;

/// Of one file.
const MAX_BRUSHES: usize = 2000;
/// All pictures of the brushes in one file together.
const MAX_PICTURE_BYTES: usize = 400 << 20;

/// The brushes in a file of another app.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Found {
    /// Safe to draw with, whatever was in the file.
    pub brushes: Vec<Brush>,
    /// How many of them do more in the other app.
    pub simplified: usize,
    /// How many could not be read.
    pub unreadable: usize,
    picture_bytes: usize,
}

impl Found {
    fn add(&mut self, brush: Brush) -> Result<(), Error> {
        let second = brush.second.iter().filter_map(|second| second.tip.as_ref());
        for image in brush.tip.iter().chain(&brush.grain_image).chain(second) {
            self.picture_bytes += image.levels().iter().map(Vec::len).sum::<usize>();
        }
        if self.picture_bytes > MAX_PICTURE_BYTES || self.brushes.len() == MAX_BRUSHES {
            return Err(Error::TooLarge);
        }
        self.brushes.push(brush.in_range());
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Palette {
    pub name: String,
    /// sRGB with straight alpha, or `None` for an empty slot.
    pub colors: Vec<Option<[u8; 4]>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The file is something else.
    WrongKind,
    /// Cut off, damaged, or made by a version that works differently.
    Unreadable,
    /// Larger than any sensible file of this kind.
    TooLarge,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Error::WrongKind => "this is a different kind of file",
            Error::Unreadable => "the file is damaged or from an unknown version",
            Error::TooLarge => "the file is too large",
        })
    }
}

impl std::error::Error for Error {}
