//! Drawings from and for Photoshop (`.psd`, and `.psb` for reading).
//!
//! Follows Adobe's public description of the format. Everything is big-endian: a head, the
//! colours of indexed pictures, small resources, the layers, and at the end the whole picture
//! once more for programs that know nothing about layers. The settings of all layers come first,
//! bottom first, then their channels one by one. A folder is a record above what is in it, with
//! another one below that marks where it begins.
//!
//! Both directions work with a few rows at a time, however large the drawing is.

mod flat;
mod pack;
mod plan;
mod read;
mod records;
mod rows;
mod span;
#[cfg(test)]
mod tests;
mod write;

pub use plan::LeftOut;
pub use read::{Drawing, Limits, Problem};
pub use write::Writer;

use core_engine::BlendMode;

/// What Photoshop calls the layer that has nothing below it.
const PAPER: &str = "Background";

/// Whether a file begins like one of these.
pub fn is_drawing(start: &[u8]) -> bool {
    matches!(start, [b'8', b'B', b'P', b'S', 0, 1 | 2, ..])
}

const MODES: [(&[u8; 4], BlendMode); 26] = [
    (b"norm", BlendMode::Normal),
    (b"dark", BlendMode::Darken),
    (b"mul ", BlendMode::Multiply),
    (b"idiv", BlendMode::ColorBurn),
    (b"lbrn", BlendMode::LinearBurn),
    (b"dkCl", BlendMode::DarkerColor),
    (b"lite", BlendMode::Lighten),
    (b"scrn", BlendMode::Screen),
    (b"div ", BlendMode::ColorDodge),
    (b"lddg", BlendMode::Add),
    (b"lgCl", BlendMode::LighterColor),
    (b"over", BlendMode::Overlay),
    (b"sLit", BlendMode::SoftLight),
    (b"hLit", BlendMode::HardLight),
    (b"vLit", BlendMode::VividLight),
    (b"lLit", BlendMode::LinearLight),
    (b"pLit", BlendMode::PinLight),
    (b"hMix", BlendMode::HardMix),
    (b"diff", BlendMode::Difference),
    (b"smud", BlendMode::Exclusion),
    (b"fsub", BlendMode::Subtract),
    (b"fdiv", BlendMode::Divide),
    (b"hue ", BlendMode::Hue),
    (b"sat ", BlendMode::Saturation),
    (b"colr", BlendMode::Color),
    (b"lum ", BlendMode::Luminosity),
];

fn mode_of(key: &[u8; 4]) -> Option<BlendMode> {
    let found = MODES.iter().find(|(known, _)| *known == key);
    found.map(|(_, mode)| *mode)
}

fn key_of(mode: BlendMode) -> &'static [u8; 4] {
    let found = MODES.iter().find(|(_, known)| *known == mode);
    found.map_or(b"norm", |(key, _)| key)
}
