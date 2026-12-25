//! Pictures on their way to other apps and back. All of them are PNG files. Those from here also
//! say where they were on their canvas, so that they can be pasted at the same place.

use glam::IVec2;
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::Arc;

/// Other apps skip notes that they do not know.
const PLACE: &str = "iCreate";

/// To say that the clipboard holds no picture.
pub const NOTHING_TO_PASTE: &str = "There is no picture to paste. Copy one first";

/// A picture for the system's clipboard, in the forms that other programs may want.
#[derive(Clone, PartialEq)]
pub struct Clipping {
    pub width: u32,
    pub height: u32,
    /// Tightly packed RGBA8, not premultiplied.
    pub rgba: Vec<u8>,
    /// The same as a file.
    pub png: Vec<u8>,
}

/// All of the pixels would be a bit much.
impl std::fmt::Debug for Clipping {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Clipping({} x {})", self.width, self.height)
    }
}

/// What was on the clipboard.
#[derive(Clone, Debug, PartialEq)]
pub enum Pasted {
    File(PathBuf),
    /// The contents of a PNG file.
    Png(Arc<Vec<u8>>),
}

impl Clipping {
    /// `rgba` is not premultiplied. `place` is its first pixel on the canvas.
    pub(crate) fn new(
        width: u32,
        height: u32,
        rgba: Vec<u8>,
        place: IVec2,
    ) -> Result<Self, String> {
        Ok(Self {
            png: write_png(width, height, &rgba, Some(place))?,
            width,
            height,
            rgba,
        })
    }
}

/// `rgba` is not premultiplied.
pub fn to_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    write_png(width, height, rgba, None)
}

fn write_png(
    width: u32,
    height: u32,
    rgba: &[u8],
    place: Option<IVec2>,
) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut write = || -> Result<(), png::EncodingError> {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
        encoder.set_compression(png::Compression::Fast);
        if let Some(place) = place {
            encoder.add_text_chunk(PLACE.into(), format!("{} {}", place.x, place.y))?;
        }
        let mut writer = encoder.write_header()?;
        writer.write_image_data(rgba)?;
        writer.finish()
    };
    write().map_err(|e| e.to_string())?;
    Ok(out)
}

/// Where a picture was on its canvas, if it says so.
pub(crate) fn place(png: &[u8]) -> Option<IVec2> {
    let reader = png::Decoder::new(Cursor::new(png)).read_info().ok()?;
    let notes = &reader.info().uncompressed_latin1_text;
    let note = notes.iter().find(|note| note.keyword == PLACE)?;
    let (x, y) = note.text.split_once(' ')?;
    Some(IVec2::new(x.parse().ok()?, y.parse().ok()?))
}

/// The way back in `photo` gives exactly the same pixels again.
pub(crate) fn unmultiply(rgba: &mut [u8]) {
    for [r, g, b, a] in rgba.as_chunks_mut::<4>().0 {
        let alpha = *a as u32;
        if alpha != 0 && alpha != 255 {
            for v in [r, g, b] {
                *v = ((*v as u32 * 255 + alpha / 2) / alpha).min(255) as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::photo;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn every_pixel_survives_the_way_out_and_back() {
        // All that can be premultiplied.
        let all: Vec<u8> = (0..=255u8)
            .flat_map(|a| (0..=a).flat_map(move |v| [v, a - v, 0, a]))
            .collect();
        let mut rgba = all.clone();
        unmultiply(&mut rgba);
        let width = (all.len() / 4) as u32;
        let clipping = Clipping::new(width, 1, rgba, IVec2::new(-3, 70)).unwrap();
        assert_eq!(place(&clipping.png), Some(IVec2::new(-3, 70)));
        let room = photo::Room {
            side: width,
            pixels: 1 << 24,
        };
        let photo = photo::read(&clipping.png, room, &AtomicBool::new(false)).unwrap();
        assert!(photo.rgba == all);
    }

    #[test]
    fn strange_places_are_none() {
        assert_eq!(place(&to_png(1, 1, &[1, 2, 3, 4]).unwrap()), None);
        let good = write_png(1, 1, &[1, 2, 3, 4], Some(IVec2::new(12, 34))).unwrap();
        for i in 0..good.len() {
            let mut bad = good.clone();
            bad[i] ^= 0x5a;
            let _ = place(&bad);
            let _ = place(&good[..i]);
        }
        let at = good.windows(5).position(|w| w == b"12 34").unwrap();
        for text in [b"1234 ", b"a2 34", b"  1 2", b"99999"] {
            let mut bad = good.clone();
            bad[at..at + 5].copy_from_slice(text);
            assert_eq!(place(&bad), None);
        }
    }
}
