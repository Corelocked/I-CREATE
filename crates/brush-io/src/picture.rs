use crate::Error;
use brush_engine::TipImage;
use std::io::Cursor;

/// Fainter than this is taken for dirt around the shape.
const VISIBLE: u8 = 8;

/// 8 bit samples, `channels` per pixel.
struct Pixels {
    width: usize,
    height: usize,
    channels: usize,
    samples: Vec<u8>,
}

fn decode(bytes: &[u8]) -> Result<Pixels, Error> {
    // Enough for the largest picture there can be a tip of, with alpha and 16 bits.
    let limits = png::Limits { bytes: 600 << 20 };
    let mut decoder = png::Decoder::new_with_limits(Cursor::new(bytes), limits);
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info()?;
    let (width, height) = (reader.info().width, reader.info().height);
    if width.max(height) > TipImage::MAX_SOURCE_SIDE {
        return Err(Error::TooLarge);
    }
    let size = reader.output_buffer_size().ok_or(Error::TooLarge)?;
    let mut samples = vec![0; size];
    let info = reader.next_frame(&mut samples)?;
    samples.truncate(info.buffer_size());
    Ok(Pixels {
        width: width as usize,
        height: height as usize,
        channels: info.color_type.samples(),
        samples,
    })
}

/// Whether there is anything one could see through in a PNG.
pub fn has_transparency(png: &[u8]) -> bool {
    decode(png).is_ok_and(|picture| {
        let mut pixels = picture.samples.chunks_exact(picture.channels);
        picture.channels.is_multiple_of(2) && pixels.any(|p| p[picture.channels - 1] < 255)
    })
}

/// A tip from any picture. If parts of it are transparent, the rest is the shape. If not,
/// the shape is whatever stands out from the colour along the border, so black on white works
/// as well as white on black. Empty space around the shape is cut off.
pub fn tip_from_png(bytes: &[u8]) -> Result<TipImage, Error> {
    shape(&decode(bytes)?)
}

/// The same from RGBA, or from shades of grey if there is only one byte for each pixel.
pub fn tip_from_pixels(width: usize, height: usize, samples: Vec<u8>) -> Result<TipImage, Error> {
    if width.max(height) > TipImage::MAX_SOURCE_SIDE as usize {
        return Err(Error::TooLarge);
    }
    let channels = if samples.len() == width * height {
        1
    } else {
        4
    };
    if width * height == 0 || samples.len() != width * height * channels {
        return Err(Error::Blank);
    }
    shape(&Pixels {
        width,
        height,
        channels,
        samples,
    })
}

fn shape(picture: &Pixels) -> Result<TipImage, Error> {
    let (width, height) = (picture.width, picture.height);
    let pixels = || picture.samples.chunks_exact(picture.channels);
    let alpha = |p: &[u8]| {
        if p.len().is_multiple_of(2) {
            p[p.len() - 1]
        } else {
            255
        }
    };
    let mut coverage: Vec<u8>;
    if pixels().any(|p| alpha(p) < 255) {
        coverage = pixels().map(alpha).collect();
    } else {
        coverage = pixels().map(brightness).collect();
        let is_border = |i: usize| {
            i < width
                || i >= width * (height - 1)
                || matches!(i % width, 0)
                || i % width == width - 1
        };
        let (mut sum, mut count) = (0, 0);
        for (i, &v) in coverage.iter().enumerate() {
            if is_border(i) {
                sum += v as u64;
                count += 1;
            }
        }
        if sum > count * 127 {
            coverage.iter_mut().for_each(|v| *v = 255 - *v);
        }
    }

    let (mut left, mut right, mut top, mut bottom) = (width, 0, height, 0);
    for (y, row) in coverage.chunks_exact(width).enumerate() {
        let Some(first) = row.iter().position(|&v| v >= VISIBLE) else {
            continue;
        };
        let last = row.iter().rposition(|&v| v >= VISIBLE).unwrap_or(first);
        (left, right) = (left.min(first), right.max(last + 1));
        (top, bottom) = (top.min(y), y + 1);
    }
    if left >= right {
        return Err(Error::Blank);
    }
    let shape: Vec<u8> = coverage
        .chunks_exact(width)
        .take(bottom)
        .skip(top)
        .flat_map(|row| &row[left..right])
        .copied()
        .collect();
    TipImage::new((right - left) as u32, (bottom - top) as u32, &shape).ok_or(Error::Blank)
}

fn brightness(pixel: &[u8]) -> u8 {
    match *pixel {
        [r, g, b, ..] => ((r as u32 * 54 + g as u32 * 183 + b as u32 * 19) >> 8) as u8,
        [v, ..] => v,
        [] => 0,
    }
}

/// What [`write_tip`] wrote.
pub(crate) fn read_tip(bytes: &[u8]) -> Result<TipImage, Error> {
    let picture = decode(bytes)?;
    if picture.channels != 1 {
        return Err(Error::Invalid("a tip is not a greyscale picture".into()));
    }
    let (width, height) = (picture.width as u32, picture.height as u32);
    TipImage::new(width, height, &picture.samples).ok_or(Error::Blank)
}

pub(crate) fn write_tip(tip: &TipImage) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, tip.side(), tip.side());
    encoder.set_color(png::ColorType::Grayscale);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&tip.levels()[0])?;
    writer.finish()?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(color: png::ColorType, side: u32, samples: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, side, side);
        encoder.set_color(color);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(samples).unwrap();
        writer.finish().unwrap();
        bytes
    }

    /// A 2 by 2 block, not in the middle, with one softer pixel.
    fn block(i: usize) -> u8 {
        match (i % 8, i / 8) {
            (4, 2) => 100,
            (4..6, 2..4) => 255,
            _ => 0,
        }
    }

    #[test]
    fn the_shape_is_found_in_any_kind_of_picture() {
        let gray = |f: fn(u8) -> u8| (0..64).map(|i| f(block(i))).collect::<Vec<_>>();
        let red_with_alpha: Vec<u8> = (0..64).flat_map(|i| [255, 0, 0, block(i)]).collect();
        let pictures = [
            png(png::ColorType::Rgba, 8, &red_with_alpha),
            png(png::ColorType::Grayscale, 8, &gray(|v| v)),
            png(png::ColorType::Grayscale, 8, &gray(|v| 255 - v)),
        ];
        for picture in pictures {
            let tip = tip_from_png(&picture).unwrap();
            assert_eq!(tip.side(), 2);
            assert_eq!(tip.levels()[0], [100, 255, 255, 255]);
        }
    }

    #[test]
    fn pictures_without_a_shape_are_refused() {
        let blank = |v| png(png::ColorType::Grayscale, 8, &[v; 64]);
        assert!(matches!(tip_from_png(&blank(255)), Err(Error::Blank)));
        assert!(matches!(tip_from_png(&blank(0)), Err(Error::Blank)));
        assert!(matches!(tip_from_png(b"GIF89a"), Err(Error::Invalid(_))));
        let mut cut_off = png(png::ColorType::Grayscale, 8, &[0; 64]);
        cut_off.truncate(45);
        assert!(tip_from_png(&cut_off).is_err());
    }
}
