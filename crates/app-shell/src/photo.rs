//! Reads pictures from outside, to be put on a layer. They come from cameras, chats and the
//! web, so nothing in them can be trusted, least of all their size.

use image_webp::WebPDecoder;
use std::io::{Cursor, Read};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;
use zune_jpeg::{JpegDecoder, ScanlineReadStatus};

/// Read line by line and made smaller on the way. Phones take pictures of up to 200 megapixels.
const MOST_PIXELS: u64 = 220_000_000;
/// For those that have to be in memory as a whole.
const MOST_AT_ONCE: u64 = if cfg!(target_os = "android") {
    40_000_000
} else {
    120_000_000
};
/// Lines of a JPEG that are read together. It is made of rows of up to 32.
const LINES: usize = 64;
/// More than that does not fit into the list of layers.
const NAME_LENGTH: usize = 24;

const DAMAGED: &str = "the file is damaged";
const TOO_LARGE: &str = "the picture is too large";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Png,
    Jpeg,
    Webp,
    /// A picture, but not one that can be read here.
    Other(&'static str),
}

impl Kind {
    /// Goes by what is in the file, as names are often wrong.
    fn of(bytes: &[u8]) -> Option<Self> {
        if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            return Some(Self::Png);
        }
        if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
            return Some(Self::Jpeg);
        }
        if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
            return Some(Self::Webp);
        }
        if bytes.get(4..8) == Some(b"ftyp") {
            return match bytes.get(8..12)? {
                b"heic" | b"heix" | b"hevc" | b"hevx" | b"heim" | b"heis" | b"mif1" | b"msf1" => {
                    Some(Self::Other("HEIC"))
                }
                b"avif" | b"avis" => Some(Self::Other("AVIF")),
                _ => None,
            };
        }
        let others = [
            (&b"GIF8"[..], "GIF"),
            (b"II*\0", "TIFF"),
            (b"MM\0*", "TIFF"),
            (b"8BPS", "Photoshop"),
        ];
        let other = others.iter().find(|(start, _)| bytes.starts_with(start));
        if let Some((_, name)) = other {
            return Some(Self::Other(name));
        }
        // Two letters alone could be the start of any text.
        let bitmap = bytes.starts_with(b"BM") && bytes.get(6..10) == Some(&[0; 4]);
        bitmap.then_some(Self::Other("BMP"))
    }
}

/// Whether a file is a picture, even if it is one that cannot be read.
pub fn is_picture(path: &Path) -> bool {
    let mut start = Vec::new();
    let read = std::fs::File::open(path).and_then(|file| file.take(16).read_to_end(&mut start));
    read.is_ok() && Kind::of(&start).is_some()
}

/// What to call the layer of a picture.
pub fn layer_name(path: &Path) -> String {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let words: Vec<_> = stem
        .split(|c: char| c.is_whitespace() || c.is_control())
        .collect();
    let name = words.join(" ").trim().to_owned();
    if name.is_empty() {
        return "Picture".into();
    }
    if name.chars().count() <= NAME_LENGTH {
        return name;
    }
    let start: String = name.chars().take(NAME_LENGTH - 1).collect();
    format!("{}\u{2026}", start.trim_end())
}

/// The largest picture to end up with.
#[derive(Clone, Copy, Debug)]
pub struct Room {
    pub side: u32,
    pub pixels: u64,
}

impl Room {
    /// The size of a picture once it is small enough.
    fn fit(&self, width: usize, height: usize) -> (usize, usize) {
        let (w, h) = (width as f64, height as f64);
        let scale = (self.side as f64 / w.max(h))
            .min((self.pixels as f64 / (w * h)).sqrt())
            .min(1.0);
        let side = |v: f64| ((v * scale) as usize).max(1);
        if scale == 1.0 {
            (width, height)
        } else {
            (side(w), side(h))
        }
    }
}

/// Tightly packed premultiplied RGBA8.
#[derive(Debug, PartialEq)]
pub struct Photo {
    pub width: usize,
    pub height: usize,
    /// How many times larger it is in the file.
    pub reduced: f32,
    pub rgba: Vec<u8>,
}

/// Decode a picture the way up it was taken, no larger than there is room for. Gives up once
/// `stop` is set.
pub fn read(bytes: &[u8], room: Room, stop: &AtomicBool) -> Result<Photo, String> {
    match Kind::of(bytes) {
        Some(Kind::Png) => read_png(bytes, room, stop),
        Some(Kind::Jpeg) => read_jpeg(bytes, room, stop),
        Some(Kind::Webp) => read_webp(bytes, room, stop),
        Some(Kind::Other("Photoshop")) => Err(
            "it is a Photoshop file. Choose Open to get an artwork with all of its layers".into(),
        ),
        Some(Kind::Other(name)) => Err(format!(
            "{name} pictures cannot be read here. Save it as a PNG or JPEG first"
        )),
        None => Err("this is not a picture".into()),
    }
}

fn check(width: usize, height: usize, most: u64) -> Result<(), String> {
    if width == 0 || height == 0 {
        return Err(DAMAGED.into());
    }
    match (width as u64).checked_mul(height as u64) {
        Some(pixels) if pixels <= most => Ok(()),
        _ => Err(TOO_LARGE.into()),
    }
}

fn read_png(bytes: &[u8], room: Room, stop: &AtomicBool) -> Result<Photo, String> {
    let damaged = |e: png::DecodingError| match e {
        png::DecodingError::LimitsExceeded => TOO_LARGE.to_owned(),
        e => {
            log::warn!("bad PNG: {e}");
            DAMAGED.into()
        }
    };
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().map_err(damaged)?;
    let info = reader.info();
    let (width, height) = (info.width as usize, info.height as usize);
    let interlaced = info.interlaced;
    let most = if interlaced {
        MOST_AT_ONCE
    } else {
        MOST_PIXELS
    };
    check(width, height, most)?;
    let turned = info.exif_metadata.as_deref().map_or(1, orientation);
    let channels = reader.output_color_type().0.samples();
    let mut shrinker = Shrinker::new((width, height), channels, room, stop);
    if interlaced {
        let mut pixels = vec![0; reader.output_buffer_size().ok_or(TOO_LARGE)?];
        reader.next_frame(&mut pixels).map_err(damaged)?;
        shrinker.lines(&pixels)?;
    } else {
        for _ in 0..height {
            let row = reader.next_row().map_err(damaged)?.ok_or(DAMAGED)?;
            shrinker.lines(row.data())?;
        }
    }
    Ok(turn(shrinker.finish()?, turned))
}

fn read_jpeg(bytes: &[u8], room: Room, stop: &AtomicBool) -> Result<Photo, String> {
    let damaged = |e| {
        log::warn!("bad JPEG: {e:?}");
        DAMAGED.to_owned()
    };
    let options = DecoderOptions::default()
        // `check` says what is wrong with larger ones.
        .set_max_width(u16::MAX as usize)
        .set_max_height(u16::MAX as usize)
        .jpeg_set_out_colorspace(ColorSpace::RGB);
    let open = || {
        let mut decoder = JpegDecoder::new_with_options(ZCursor::new(bytes), options);
        decoder.decode_headers().map_err(damaged)?;
        Ok::<_, String>(decoder)
    };
    let mut decoder = open()?;
    let (width, height) = decoder.dimensions().ok_or(DAMAGED)?;
    let at_once = decoder.buffers_all_coefficients().unwrap_or(true);
    let most = if at_once { MOST_AT_ONCE } else { MOST_PIXELS };
    check(width, height, most)?;
    let turned = decoder.exif().map_or(1, |exif| orientation(exif));

    let mut shrinker = Shrinker::new((width, height), 3, room, stop);
    let stride = width * 3;
    let mut lines = vec![0; stride * LINES.min(height)];
    let mut session = decoder.scanline_output();
    while !shrinker.is_done() {
        match session.read_scanlines(&mut lines, stride) {
            Ok(ScanlineReadStatus::RowsProcessed { rows }) if rows > 0 => {
                shrinker.lines(&lines[..rows * stride])?;
            }
            _ => break,
        }
    }
    drop(session);
    if !shrinker.is_done() {
        // Odd, or cut off. The other way of reading makes the best of it.
        check(width, height, MOST_AT_ONCE)?;
        let pixels = open()?.decode().map_err(damaged)?;
        shrinker = Shrinker::new((width, height), 3, room, stop);
        shrinker.lines(&pixels)?;
    }
    Ok(turn(shrinker.finish()?, turned))
}

fn read_webp(bytes: &[u8], room: Room, stop: &AtomicBool) -> Result<Photo, String> {
    let damaged = |e| {
        log::warn!("bad WebP: {e}");
        DAMAGED.to_owned()
    };
    let mut decoder = WebPDecoder::new(Cursor::new(bytes)).map_err(damaged)?;
    let (width, height) = decoder.dimensions();
    let (width, height) = (width as usize, height as usize);
    check(width, height, MOST_AT_ONCE)?;
    decoder.set_memory_limit(512 << 20);
    let turned = decoder.exif_metadata().ok().flatten();
    let turned = turned.map_or(1, |exif| orientation(&exif));
    let channels = if decoder.has_alpha() { 4 } else { 3 };
    let mut pixels = vec![0; decoder.output_buffer_size().ok_or(TOO_LARGE)?];
    decoder.read_image(&mut pixels).map_err(damaged)?;
    let mut shrinker = Shrinker::new((width, height), channels, room, stop);
    shrinker.lines(&pixels)?;
    Ok(turn(shrinker.finish()?, turned))
}

/// Makes a picture smaller while it is read, without ever holding all of it. Each new pixel is
/// the average of what it covers.
struct Shrinker<'a> {
    from: (usize, usize),
    to: (usize, usize),
    channels: usize,
    stop: &'a AtomicBool,
    /// Lines that were read.
    read: usize,
    /// The one that was read last, as wide as the result.
    narrow: Vec<[f32; 4]>,
    /// Of what the next line of the result covers.
    sums: Vec<[f32; 4]>,
    rgba: Vec<u8>,
}

impl<'a> Shrinker<'a> {
    fn new(from: (usize, usize), channels: usize, room: Room, stop: &'a AtomicBool) -> Self {
        let to = room.fit(from.0, from.1);
        Self {
            from,
            to,
            channels,
            stop,
            read: 0,
            narrow: vec![[0.0; 4]; to.0],
            sums: vec![[0.0; 4]; to.0],
            rgba: Vec::with_capacity(to.0 * to.1 * 4),
        }
    }

    fn is_done(&self) -> bool {
        self.read == self.from.1
    }

    /// Any number of whole lines.
    fn lines(&mut self, samples: &[u8]) -> Result<(), String> {
        for line in samples.chunks_exact(self.from.0 * self.channels) {
            if self.stop.load(Ordering::Relaxed) {
                return Err("it is not needed any more".into());
            }
            if self.is_done() {
                break;
            }
            if self.from == self.to {
                self.copy(line);
            } else {
                self.add(line);
            }
            self.read += 1;
        }
        Ok(())
    }

    fn copy(&mut self, line: &[u8]) {
        for pixel in line.chunks_exact(self.channels) {
            let [r, g, b, a] = straight(pixel);
            let by = |v: u8| ((v as u32 * a as u32 + 127) / 255) as u8;
            self.rgba.extend([by(r), by(g), by(b), a]);
        }
    }

    fn add(&mut self, line: &[u8]) {
        // In whole numbers, so that nothing gets lost along a line: each old pixel is `new`
        // wide, and each new one `old`.
        let (old, new) = (self.from.0, self.to.0);
        self.narrow.fill([0.0; 4]);
        let (mut at, mut left) = (0, old);
        for pixel in line.chunks_exact(self.channels) {
            let [r, g, b, a] = straight(pixel).map(|v| v as f32);
            let by = a / 255.0;
            let pixel = [r * by, g * by, b * by, a];
            let here = new.min(left);
            add(&mut self.narrow[at], pixel, here as f32);
            left -= here;
            if left == 0 {
                (at, left) = (at + 1, old);
                let rest = new - here;
                if rest > 0 {
                    add(&mut self.narrow[at], pixel, rest as f32);
                    left -= rest;
                }
            }
        }
        // The same from line to line.
        let (old, new) = (self.from.1, self.to.1);
        let start = self.read * new;
        let end = (start / old + 1) * old;
        let here = new.min(end - start);
        self.take(here);
        if start + here == end {
            self.write();
            if here < new {
                self.take(new - here);
            }
        }
    }

    fn take(&mut self, share: usize) {
        for (sum, pixel) in self.sums.iter_mut().zip(&self.narrow) {
            add(sum, *pixel, share as f32);
        }
    }

    fn write(&mut self) {
        let whole = 1.0 / (self.from.0 as f32 * self.from.1 as f32);
        for sum in &mut self.sums {
            let pixel = std::mem::take(sum).map(|v| (v * whole).round() as u8);
            self.rgba.extend(pixel);
        }
    }

    fn finish(self) -> Result<Photo, String> {
        let (width, height) = self.to;
        if self.rgba.len() != width * height * 4 {
            return Err(DAMAGED.into());
        }
        Ok(Photo {
            width,
            height,
            reduced: self.from.0.max(self.from.1) as f32 / width.max(height) as f32,
            rgba: self.rgba,
        })
    }
}

fn add(sum: &mut [f32; 4], pixel: [f32; 4], share: f32) {
    for (sum, v) in sum.iter_mut().zip(pixel) {
        *sum += v * share;
    }
}

/// From grey, with or without alpha, or colours.
fn straight(pixel: &[u8]) -> [u8; 4] {
    match *pixel {
        [v] => [v, v, v, 255],
        [v, a] => [v, v, v, a],
        [r, g, b] => [r, g, b, 255],
        [r, g, b, a] => [r, g, b, a],
        _ => [0; 4],
    }
}

/// How the camera was held, 1..=8, from the notes that it put into the file. 1 is upright, and
/// also what anything that makes no sense counts as.
fn orientation(exif: &[u8]) -> u8 {
    const ORIENTATION: u16 = 0x112;
    const SHORT: u16 = 3;
    let find = || {
        // Some programs leave the name of the block in front.
        let exif = exif.strip_prefix(b"Exif\0\0").unwrap_or(exif);
        let little = match exif.get(..2)? {
            b"II" => true,
            b"MM" => false,
            _ => return None,
        };
        let short = |at: usize| {
            let bytes = exif.get(at..at.checked_add(2)?)?.try_into().ok()?;
            Some(if little {
                u16::from_le_bytes(bytes)
            } else {
                u16::from_be_bytes(bytes)
            })
        };
        let (first, second) = (short(4)? as usize, short(6)? as usize);
        let start = if little {
            first | second << 16
        } else {
            first << 16 | second
        };
        if short(2)? != 42 {
            return None;
        }
        (0..short(start)? as usize)
            .map(|i| start + 2 + i * 12)
            .find(|&entry| short(entry) == Some(ORIENTATION))
            .filter(|&entry| short(entry + 2) == Some(SHORT))
            .and_then(|entry| short(entry + 8))
    };
    match find() {
        Some(value @ 1..=8) => value as u8,
        _ => 1,
    }
}

/// Bring a picture upright.
fn turn(photo: Photo, orientation: u8) -> Photo {
    let (w, h) = (photo.width, photo.height);
    let (width, height) = if orientation >= 5 { (h, w) } else { (w, h) };
    // Where a pixel of the result comes from.
    let source = |x: usize, y: usize| match orientation {
        2 => (w - 1 - x, y),
        3 => (w - 1 - x, h - 1 - y),
        4 => (x, h - 1 - y),
        5 => (y, x),
        6 => (y, h - 1 - x),
        7 => (w - 1 - y, h - 1 - x),
        8 => (w - 1 - y, x),
        _ => (x, y),
    };
    if !(2..=8).contains(&orientation) {
        return photo;
    }
    let pixels = photo.rgba.as_chunks::<4>().0;
    let mut rgba = Vec::with_capacity(photo.rgba.len());
    for y in 0..height {
        for x in 0..width {
            let (x, y) = source(x, y);
            rgba.extend(pixels[y * w + x]);
        }
    }
    Photo {
        width,
        height,
        rgba,
        ..photo
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const ROOM: Room = Room {
        side: 4096,
        pixels: 1 << 24,
    };

    fn read(bytes: &[u8]) -> Result<Photo, String> {
        super::read(bytes, ROOM, &AtomicBool::new(false))
    }

    /// Notes of a camera that only say how it was held.
    fn exif(orientation: u16, little: bool) -> Vec<u8> {
        let short = |v: u16| {
            if little {
                v.to_le_bytes()
            } else {
                v.to_be_bytes()
            }
        };
        let long = |v: u16| {
            if little {
                [short(v), short(0)].concat()
            } else {
                [short(0), short(v)].concat()
            }
        };
        let mut out = if little { b"II" } else { b"MM" }.to_vec();
        out.extend(short(42));
        out.extend(long(8));
        out.extend(short(2));
        for (tag, value) in [(0x100, 9), (0x112, orientation)] {
            out.extend([short(tag), short(3)].concat());
            out.extend(long(1));
            out.extend([short(value), short(0)].concat());
        }
        out.extend(long(0));
        out
    }

    fn jpeg(
        size: (u16, u16),
        color: jpeg_encoder::ColorType,
        samples: &[u8],
        progressive: bool,
        exif: Option<&[u8]>,
    ) -> Vec<u8> {
        let mut out = Vec::new();
        let mut encoder = jpeg_encoder::Encoder::new(&mut out, 100);
        encoder.set_progressive(progressive);
        encoder.set_sampling_factor(jpeg_encoder::SamplingFactor::F_2_2);
        if let Some(exif) = exif {
            let block = [b"Exif\0\0", exif].concat();
            encoder.add_app_segment(1, &block).unwrap();
        }
        encoder.encode(samples, size.0, size.1, color).unwrap();
        out
    }

    fn png(size: (u32, u32), color: png::ColorType, samples: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, size.0, size.1);
        encoder.set_color(color);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(samples).unwrap();
        writer.finish().unwrap();
        out
    }

    fn at(photo: &Photo, x: usize, y: usize) -> [u8; 4] {
        photo.rgba.as_chunks::<4>().0[y * photo.width + x]
    }

    fn close(a: [u8; 4], b: [u8; 4]) {
        let near = a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 6);
        assert!(near, "{a:?} is not {b:?}");
    }

    #[test]
    fn photos_end_up_the_way_they_were_taken() {
        // Red, green, blue and white in the corners of what the camera saw.
        let corners = [[250, 5, 5], [5, 250, 5], [5, 5, 250], [250; 3]];
        let (w, h) = (48, 32);
        let seen =
            |x: usize, y: usize| corners[usize::from(x >= w / 2) + 2 * usize::from(y >= h / 2)];
        for value in 1..=8u16 {
            // The way back from `turn`.
            let (sw, sh) = if value >= 5 { (h, w) } else { (w, h) };
            let stored: Vec<u8> = (0..sh)
                .flat_map(|y| (0..sw).map(move |x| (x, y)))
                .flat_map(|(x, y)| match value {
                    1 => seen(x, y),
                    2 => seen(w - 1 - x, y),
                    3 => seen(w - 1 - x, h - 1 - y),
                    4 => seen(x, h - 1 - y),
                    5 => seen(y, x),
                    6 => seen(w - 1 - y, x),
                    7 => seen(w - 1 - y, h - 1 - x),
                    _ => seen(y, h - 1 - x),
                })
                .collect();
            let notes = exif(value, value % 2 == 0);
            let size = (sw as u16, sh as u16);
            let color = jpeg_encoder::ColorType::Rgb;
            let file = jpeg(size, color, &stored, value % 3 == 0, Some(&notes));
            let photo = read(&file).unwrap();
            assert_eq!((photo.width, photo.height), (w, h), "{value}");
            for (i, [r, g, b]) in corners.into_iter().enumerate() {
                let (x, y) = (8 + i % 2 * 32, 8 + i / 2 * 16);
                close(at(&photo, x, y), [r, g, b, 255]);
            }
        }
    }

    #[test]
    fn strange_notes_do_no_harm() {
        let good = exif(6, true);
        assert_eq!(orientation(&good), 6);
        assert_eq!(orientation(&exif(8, false)), 8);
        assert_eq!(orientation(&[b"Exif\0\0", &good[..]].concat()), 6);
        assert_eq!(orientation(&exif(9, true)), 1);
        assert_eq!(orientation(&exif(0, false)), 1);
        for length in 0..good.len() {
            orientation(&good[..length]);
            let mut bad = good.clone();
            bad[length] = 0xff;
            orientation(&bad);
        }
        // Points far beyond the end, and claims a great many entries.
        assert_eq!(orientation(b"II*\0\xff\xff\xff\xff"), 1);
        assert_eq!(orientation(b"II*\0\x08\0\0\0\xff\xff"), 1);
    }

    #[test]
    fn all_kinds_of_colours_can_be_read() {
        let grey: Vec<u8> = (0..64 * 64u32).map(|i| (i % 64 * 4) as u8).collect();
        let photo = read(&jpeg(
            (64, 64),
            jpeg_encoder::ColorType::Luma,
            &grey,
            false,
            None,
        ));
        close(at(&photo.unwrap(), 40, 9), [160, 160, 160, 255]);
        // For printing: none of the ink is white, all of the cyan is not red.
        let ink = [0, 0, 0, 0].repeat(32 * 64);
        let ink = [ink, [255, 0, 0, 0].repeat(32 * 64)].concat();
        for kind in [
            jpeg_encoder::ColorType::Cmyk,
            jpeg_encoder::ColorType::CmykAsYcck,
        ] {
            let photo = read(&jpeg((64, 64), kind, &ink, false, None)).unwrap();
            close(at(&photo, 30, 5), [255; 4]);
            close(at(&photo, 30, 60), [0, 255, 255, 255]);
        }

        let photo = read(&png(
            (2, 1),
            png::ColorType::Rgba,
            &[200, 100, 0, 128, 9, 9, 9, 0],
        ));
        let photo = photo.unwrap();
        assert_eq!(at(&photo, 0, 0), [100, 50, 0, 128], "premultiplied");
        assert_eq!(at(&photo, 1, 0), [0; 4]);
        let photo = read(&png((1, 1), png::ColorType::GrayscaleAlpha, &[80, 255])).unwrap();
        assert_eq!(at(&photo, 0, 0), [80, 80, 80, 255]);

        let mut webp = Vec::new();
        let pixels = [10, 200, 30, 255, 40, 80, 120, 51];
        image_webp::WebPEncoder::new(&mut webp)
            .encode(&pixels, 2, 1, image_webp::ColorType::Rgba8)
            .unwrap();
        let photo = read(&webp).unwrap();
        assert_eq!(at(&photo, 0, 0), [10, 200, 30, 255]);
        assert_eq!(at(&photo, 1, 0), [8, 16, 24, 51]);
    }

    #[test]
    fn large_pictures_become_smaller_without_getting_brighter() {
        // Fine stripes, whose average is known, and a clear half.
        let (w, h) = (1001usize, 703usize);
        let samples: Vec<u8> = (0..h)
            .flat_map(|y| {
                (0..w).flat_map(move |x| {
                    let v = if x % 2 == 0 { 0 } else { 255 };
                    [v, 255, 0, if y < h / 2 { 255 } else { 0 }]
                })
            })
            .collect();
        let file = png((w as u32, h as u32), png::ColorType::Rgba, &samples);
        let stop = AtomicBool::new(false);
        for room in [
            Room { side: 100, ..ROOM },
            Room {
                pixels: 5000,
                ..ROOM
            },
        ] {
            let photo = super::read(&file, room, &stop).unwrap();
            assert!(photo.width <= room.side as usize);
            assert!((photo.width * photo.height) as u64 <= room.pixels);
            let ratio = photo.width as f32 / photo.height as f32;
            assert!((ratio - w as f32 / h as f32).abs() < 0.05, "{ratio}");
            assert!((photo.reduced * photo.width as f32 - w as f32).abs() < 0.1);
            let [r, g, b, a] = at(&photo, photo.width / 2, 5);
            assert!(r.abs_diff(127) < 14 && (g, b, a) == (255, 0, 255), "{r}");
            assert_eq!(at(&photo, 5, photo.height - 5), [0; 4]);
        }
        let photo = read(&file).unwrap();
        assert_eq!((photo.width, photo.height), (w, h));
        // Nobody waits for it any more.
        stop.store(true, Ordering::Relaxed);
        assert!(super::read(&file, ROOM, &stop).is_err());
    }

    #[test]
    fn bad_files_are_refused_kindly() {
        let good = jpeg(
            (64, 64),
            jpeg_encoder::ColorType::Luma,
            &[7; 64 * 64],
            false,
            None,
        );
        let picture = png((9, 9), png::ColorType::Grayscale, &[7; 81]);
        assert_eq!(read(b"hello"), Err("this is not a picture".into()));
        assert_eq!(read(b""), Err("this is not a picture".into()));
        assert!(read(&picture[..picture.len() / 2]).is_err());
        for file in [&good, &picture] {
            for i in 0..file.len() {
                let mut bad = file.clone();
                bad[i] ^= 0x55;
                let _ = read(&bad);
                let _ = read(&file[..i]);
            }
        }
        // Tiny files that claim to be enormous.
        let mut bomb = picture.clone();
        bomb[16..24].copy_from_slice(&[0, 1, 0, 0, 0, 1, 0, 0]);
        let crc = crc(&bomb[12..29]);
        bomb[29..33].copy_from_slice(&crc.to_be_bytes());
        assert_eq!(read(&bomb), Err(TOO_LARGE.into()));
        let mut bomb = good.clone();
        let frame = bomb.windows(2).position(|w| w == [0xff, 0xc0]).unwrap();
        bomb[frame + 5..frame + 9].fill(0xff);
        assert_eq!(read(&bomb), Err(TOO_LARGE.into()));

        let heic = b"\0\0\0\x18ftypheic\0\0\0\0";
        assert!(read(heic).unwrap_err().starts_with("HEIC pictures"));
    }

    fn crc(bytes: &[u8]) -> u32 {
        !bytes.iter().fold(!0, |crc, &byte| {
            (0..8).fold(crc ^ byte as u32, |crc, _| {
                (crc >> 1) ^ (0xedb8_8320 * (crc & 1))
            })
        })
    }

    /// `cargo test --release -p app-shell -- --ignored --nocapture how_long_photos`
    #[test]
    #[ignore = "only prints timings"]
    fn how_long_photos_take() {
        for (width, height) in [(4000u16, 3000u16), (12000, 9000)] {
            let samples: Vec<u8> = (0..width as usize * height as usize * 3)
                .map(|i| (i / 7 % 251) as u8)
                .collect();
            for progressive in [false, true] {
                let color = jpeg_encoder::ColorType::Rgb;
                let file = jpeg((width, height), color, &samples, progressive, None);
                let started = std::time::Instant::now();
                let photo = read(&file).map(|p| (p.width, p.height));
                println!(
                    "{width} x {height}, progressive {progressive}: {photo:?} in {:?}",
                    started.elapsed()
                );
            }
        }
    }

    #[test]
    fn layers_are_named_after_the_file() {
        let name = |path: &str| layer_name(&PathBuf::from(path));
        assert_eq!(name("a/My cat.jpeg"), "My cat");
        assert_eq!(name("a/v1.2.png"), "v1.2");
        assert_eq!(name("a/ .png"), "Picture");
        assert_eq!(name(""), "Picture");
        let long = name("Screenshot_20260102_103000_com.example.app.png");
        assert_eq!(long, "Screenshot_20260102_103\u{2026}");
        assert_eq!(name(&"\u{e4}".repeat(40)).chars().count(), NAME_LENGTH);
    }
}
