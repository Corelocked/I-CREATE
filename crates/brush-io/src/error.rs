use std::fmt;
use std::io;

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    /// Not what it should be, or damaged.
    Invalid(String),
    /// Written by a later version, which may contain things this one would lose.
    TooNew,
    /// There is nothing in the picture to paint with.
    Blank,
    TooLarge,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "{e}"),
            Error::Invalid(what) => write!(f, "the file is damaged or of another kind: {what}"),
            Error::TooNew => f.write_str("the file was made by a newer version of this app"),
            Error::Blank => f.write_str("the picture is empty"),
            Error::TooLarge => f.write_str("the file is too large"),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}

impl From<zip::result::ZipError> for Error {
    fn from(e: zip::result::ZipError) -> Self {
        Error::Invalid(e.to_string())
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Error::Invalid(e.to_string())
    }
}

impl From<png::DecodingError> for Error {
    fn from(e: png::DecodingError) -> Self {
        match e {
            png::DecodingError::LimitsExceeded => Error::TooLarge,
            other => Error::Invalid(other.to_string()),
        }
    }
}

impl From<png::EncodingError> for Error {
    fn from(e: png::EncodingError) -> Self {
        Error::Invalid(e.to_string())
    }
}
