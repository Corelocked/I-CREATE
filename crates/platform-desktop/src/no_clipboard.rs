//! For systems other than Windows, where pictures cannot be copied yet.

use app_shell::{Clipping, Pasted};

pub fn later(job: impl FnOnce() + Send + 'static) {
    job();
}

pub fn copy(_: &Clipping) -> Result<(), String> {
    Err("this only works on Windows and Android".into())
}

pub fn paste() -> Result<Pasted, String> {
    Err("Pasting pictures only works on Windows and Android".into())
}
