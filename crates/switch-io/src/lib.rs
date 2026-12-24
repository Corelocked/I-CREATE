//! Reads what other painting apps export, for people who switch from them.

pub mod ibis;
pub mod qr;

use std::fmt;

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
