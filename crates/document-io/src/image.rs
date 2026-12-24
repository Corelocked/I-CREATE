use crate::{Error, temporary_path};
use std::fs::File;
use std::io::{BufWriter, Cursor, Write};
use std::path::Path;

/// Tightly packed RGBA8, not premultiplied.
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Replaces the file only once the new one is complete.
pub fn save_png(picture: &Picture, target: &Path) -> Result<(), Error> {
    let temporary = temporary_path(target);
    let mut file = BufWriter::new(File::create(&temporary)?);
    let saved = write_png(picture, &mut file).and_then(|()| {
        let file = file.into_inner().map_err(|e| e.into_error())?;
        file.sync_all()?;
        drop(file);
        Ok(std::fs::rename(&temporary, target)?)
    });
    if saved.is_err() {
        // The first error is the one that matters.
        let _ = std::fs::remove_file(&temporary);
    }
    saved
}

/// Leaves out the alpha channel if the picture is opaque.
pub fn write_png(picture: &Picture, to: impl Write) -> Result<(), Error> {
    let mut encoder = png::Encoder::new(to, picture.width, picture.height);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
    encoder.set_compression(png::Compression::Fast);
    let pixels = picture.rgba.as_chunks::<4>().0;
    let opaque = pixels.iter().all(|p| p[3] == 255);
    encoder.set_color(if opaque {
        png::ColorType::Rgb
    } else {
        png::ColorType::Rgba
    });
    let mut writer = encoder.write_header()?;
    if opaque {
        let rgb: Vec<u8> = pixels.iter().flat_map(|p| [p[0], p[1], p[2]]).collect();
        writer.write_image_data(&rgb)?;
    } else {
        writer.write_image_data(&picture.rgba)?;
    }
    writer.finish()?;
    Ok(())
}

/// Of the kinds that [`write_png`] writes.
pub fn read_png(bytes: &[u8]) -> Result<Picture, Error> {
    const MAX_SIDE: u32 = 4096;
    let invalid = |e: png::DecodingError| Error::Invalid(e.to_string());
    let mut reader = png::Decoder::new(Cursor::new(bytes))
        .read_info()
        .map_err(invalid)?;
    let (width, height) = (reader.info().width, reader.info().height);
    if width.max(height) > MAX_SIDE {
        return Err(Error::Invalid("the picture is too large".into()));
    }
    let size = reader.output_buffer_size().unwrap_or_default();
    let mut pixels = vec![0; size];
    let info = reader.next_frame(&mut pixels).map_err(invalid)?;
    pixels.truncate(info.buffer_size());
    let rgba = match (info.color_type, info.bit_depth) {
        (png::ColorType::Rgba, png::BitDepth::Eight) => pixels,
        (png::ColorType::Rgb, png::BitDepth::Eight) => {
            let pixels = pixels.as_chunks::<3>().0.iter();
            pixels.flat_map(|&[r, g, b]| [r, g, b, 255]).collect()
        }
        _ => return Err(Error::Invalid("unexpected kind of picture".into())),
    };
    Ok(Picture {
        width,
        height,
        rgba,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_back(rgba: &[u8]) -> (png::ColorType, Vec<u8>) {
        let picture = Picture {
            width: 2,
            height: 1,
            rgba: rgba.to_vec(),
        };
        let path = std::env::temp_dir().join(format!("i-create-{}.png", std::process::id()));
        save_png(&picture, &path).unwrap();
        let file = std::io::BufReader::new(File::open(&path).unwrap());
        let mut reader = png::Decoder::new(file).read_info().unwrap();
        let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut pixels).unwrap();
        std::fs::remove_file(&path).unwrap();
        pixels.truncate(info.buffer_size());
        (info.color_type, pixels)
    }

    #[test]
    fn pixels_survive_with_alpha_only_where_needed() {
        let clear = [1, 2, 3, 4, 5, 6, 7, 255];
        assert_eq!(read_back(&clear), (png::ColorType::Rgba, clear.to_vec()));
        let opaque = [1, 2, 3, 255, 5, 6, 7, 255];
        let rgb = vec![1, 2, 3, 5, 6, 7];
        assert_eq!(read_back(&opaque), (png::ColorType::Rgb, rgb));
    }
}
