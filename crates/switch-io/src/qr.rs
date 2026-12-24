//! QR codes in pictures, such as screenshots and photos from a chat.

use crate::Error;
use image::{GenericImage, GenericImageView, Luma};
use rqrr::PreparedImage;
use std::cell::Cell;
use std::io::Cursor;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::rc::Rc;
use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;

const MAX_SIDE: usize = 8192;
const MAX_PIXELS: usize = 40_000_000;
/// Larger ones take long to search and are not easier to read.
const MAX_SEARCHED: usize = 12_000_000;
/// Each code has three. The search compares all of them with each other.
const MAX_MARKS: usize = 2000;
/// Pixels that the search may copy for one picture, which it does for all marks that could
/// belong together.
const MAX_COPIED: usize = 1_000_000_000;

/// The codes in a picture.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Codes {
    /// What they say, as it is.
    pub contents: Vec<Vec<u8>>,
    /// How many more there are that cannot be read.
    pub unreadable: usize,
}

struct Gray {
    width: usize,
    height: usize,
    pixels: Vec<u8>,
}

impl Gray {
    /// `down` pixels each way become one, and each of those becomes `up` each way.
    fn scaled(&self, up: usize, down: usize) -> Self {
        let (width, height) = (self.width * up / down, self.height * up / down);
        let at = |x: usize, y: usize| {
            self.pixels[y.min(self.height - 1) * self.width + x.min(self.width - 1)] as f32
        };
        let mut pixels = Vec::with_capacity(width * height);
        for y in 0..height {
            for x in 0..width {
                let value = if down > 1 {
                    let all = (0..down * down)
                        .map(|i| at(x * down + i % down, y * down + i / down))
                        .sum::<f32>();
                    all / (down * down) as f32
                } else {
                    // Smooth, or thin lines would only get wider.
                    let place = |v: usize| ((v as f32 + 0.5) / up as f32 - 0.5).max(0.0);
                    let (px, py) = (place(x), place(y));
                    let (left, top) = (px as usize, py as usize);
                    let (u, v) = (px.fract(), py.fract());
                    let upper = at(left, top) * (1.0 - u) + at(left + 1, top) * u;
                    let lower = at(left, top + 1) * (1.0 - u) + at(left + 1, top + 1) * u;
                    upper * (1.0 - v) + lower * v
                };
                pixels.push(value.round() as u8);
            }
        }
        Self {
            width,
            height,
            pixels,
        }
    }
}

/// What the search works on. Some pictures would keep it busy for hours, so it ends once it has
/// copied too much.
struct Searched {
    width: u32,
    pixels: Vec<Luma<u8>>,
    may_copy: Rc<Cell<usize>>,
}

impl Clone for Searched {
    fn clone(&self) -> Self {
        let Some(left) = self.may_copy.get().checked_sub(self.pixels.len()) else {
            // There is no other way out. This one does not count as a crash.
            resume_unwind(Box::new("too much to search"));
        };
        self.may_copy.set(left);
        Self {
            width: self.width,
            pixels: self.pixels.clone(),
            may_copy: self.may_copy.clone(),
        }
    }
}

impl Searched {
    fn place(&self, x: u32, y: u32) -> usize {
        y as usize * self.width as usize + x as usize
    }
}

impl GenericImageView for Searched {
    type Pixel = Luma<u8>;

    fn dimensions(&self) -> (u32, u32) {
        (self.width, (self.pixels.len() / self.width as usize) as u32)
    }

    fn get_pixel(&self, x: u32, y: u32) -> Luma<u8> {
        self.pixels[self.place(x, y)]
    }
}

impl GenericImage for Searched {
    fn get_pixel_mut(&mut self, x: u32, y: u32) -> &mut Luma<u8> {
        let place = self.place(x, y);
        &mut self.pixels[place]
    }

    fn put_pixel(&mut self, x: u32, y: u32, pixel: Luma<u8>) {
        let place = self.place(x, y);
        self.pixels[place] = pixel;
    }

    fn blend_pixel(&mut self, x: u32, y: u32, pixel: Luma<u8>) {
        self.put_pixel(x, y, pixel);
    }
}

/// Whether there are more things that look like the corner of a code than can be compared.
/// Counts a few too many, but none too few.
fn has_too_many_marks(image: &PreparedImage<Searched>) -> bool {
    let (width, height) = (image.width(), image.height());
    let dark = |x: usize, y: usize| u8::from(image.get_pixel_at(x, y)) != 0;
    let mut marks = 0;
    for y in 0..height {
        // Lengths of the last five stretches of the same colour.
        let mut runs = [0; 5];
        let (mut start, mut last) = (0, dark(0, y));
        for x in 1..=width {
            let now = x < width && dark(x, y);
            if now == last && x < width {
                continue;
            }
            runs.rotate_left(1);
            runs[4] = x - start;
            let ended_dark = std::mem::replace(&mut last, now);
            start = x;
            let thin = (runs[0] + runs[1] + runs[3] + runs[4]) / 4;
            let off = thin * 3 / 4;
            let fits = |(run, share): (usize, usize)| run.abs_diff(share * thin) <= off;
            if !ended_dark || runs[0] == 0 || !runs.into_iter().zip([1, 1, 3, 1, 1]).all(fits) {
                continue;
            }
            // Only in the middle line, or every mark would count many times.
            let middle = x - runs[4] - runs[3] - runs[2].div_ceil(2);
            let above = (0..y).rev().take_while(|&y| dark(middle, y)).count();
            let below = (y + 1..height).take_while(|&y| dark(middle, y)).count();
            if above == below || above == below + 1 {
                marks += 1;
                if marks > MAX_MARKS {
                    return true;
                }
            }
        }
    }
    false
}

/// What is in each code that was found, or `None` for those that cannot be read.
fn search(picture: Gray, may_copy: &Rc<Cell<usize>>) -> Vec<Option<Vec<u8>>> {
    let searched = Searched {
        width: picture.width as u32,
        pixels: picture.pixels.into_iter().map(|v| Luma([v])).collect(),
        may_copy: may_copy.clone(),
    };
    let found = catch_unwind(AssertUnwindSafe(|| {
        let mut image = PreparedImage::prepare(searched);
        if has_too_many_marks(&image) {
            return Vec::new();
        }
        let grids = image.detect_grids();
        let read = |grid: &rqrr::Grid<_>| {
            let mut content = Vec::new();
            grid.decode_to(&mut content).is_ok().then_some(content)
        };
        grids.iter().map(read).collect()
    }));
    // Odd shapes can also trip the search up. Another size may still work.
    found.unwrap_or_default()
}

/// From a PNG or JPEG file. It is no error if there are none.
pub fn read_codes(picture: &[u8]) -> Result<Codes, Error> {
    let picture = decode(picture, 255)?;
    let mut codes = Codes::default();
    let (mut most, mut most_read) = (0, 0);
    let may_copy = Rc::new(Cell::new(MAX_COPIED));
    // Small and blurry ones are often only found in a larger picture, and noisy ones in a
    // smaller one.
    for (up, down) in [(1, 1), (2, 1), (3, 1), (1, 2), (1, 3)] {
        let size = picture.width * picture.height * up * up / (down * down);
        if size > MAX_SEARCHED || picture.width.min(picture.height) * up / down < 21 {
            continue;
        }
        let found = search(picture.scaled(up, down), &may_copy);
        let count = found.len();
        let mut read = 0;
        for content in found.into_iter().flatten() {
            read += 1;
            // The same one may be there twice.
            if !codes.contents.contains(&content) {
                codes.contents.push(content);
            }
        }
        most = most.max(count);
        most_read = most_read.max(read);
        if read > 0 && read == count {
            break;
        }
    }
    codes.unreadable = most.saturating_sub(most_read.max(codes.contents.len()));
    Ok(codes)
}

pub fn is_jpeg(file: &[u8]) -> bool {
    file.starts_with(&[0xff, 0xd8, 0xff])
}

/// Width, height, and how bright each pixel is, with nothing being black.
pub fn brightness(file: &[u8]) -> Result<(usize, usize, Vec<u8>), Error> {
    let gray = decode(file, 0)?;
    Ok((gray.width, gray.height, gray.pixels))
}

/// `paper` is what shows through transparent parts.
fn decode(file: &[u8], paper: u32) -> Result<Gray, Error> {
    if is_jpeg(file) {
        decode_jpeg(file)
    } else {
        decode_png(file, paper)
    }
}

fn check(width: usize, height: usize) -> Result<(), Error> {
    if width.max(height) > MAX_SIDE || width * height > MAX_PIXELS {
        return Err(Error::TooLarge);
    }
    Ok(())
}

/// Of red, green and blue.
pub(crate) fn gray(p: &[u8]) -> u32 {
    (p[0] as u32 * 54 + p[1] as u32 * 183 + p[2] as u32 * 19) >> 8
}

fn decode_jpeg(file: &[u8]) -> Result<Gray, Error> {
    let options = DecoderOptions::default()
        // `check` says what is wrong with larger ones.
        .set_max_width(u16::MAX as usize)
        .set_max_height(u16::MAX as usize)
        .jpeg_set_out_colorspace(ColorSpace::Luma);
    let mut decoder = JpegDecoder::new_with_options(Cursor::new(file), options);
    decoder.decode_headers().map_err(|_| Error::Unreadable)?;
    let (width, height) = decoder.dimensions().ok_or(Error::Unreadable)?;
    check(width, height)?;
    let gray_inside = [Some(ColorSpace::YCbCr), Some(ColorSpace::Luma)];
    let in_color = !gray_inside.contains(&decoder.input_colorspace());
    if in_color {
        // Those for printing, for example.
        decoder.set_options(options.jpeg_set_out_colorspace(ColorSpace::RGB));
    }
    let mut pixels = decoder.decode().map_err(|_| Error::Unreadable)?;
    if in_color {
        pixels = pixels
            .as_chunks::<3>()
            .0
            .iter()
            .map(|p| gray(p) as u8)
            .collect();
    }
    if pixels.is_empty() || pixels.len() != width * height {
        return Err(Error::Unreadable);
    }
    Ok(Gray {
        width,
        height,
        pixels,
    })
}

fn decode_png(file: &[u8], paper: u32) -> Result<Gray, Error> {
    let limits = png::Limits { bytes: 400 << 20 };
    let mut decoder = png::Decoder::new_with_limits(Cursor::new(file), limits);
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().map_err(|_| Error::WrongKind)?;
    let (width, height) = (reader.info().width as usize, reader.info().height as usize);
    check(width, height)?;
    let size = reader.output_buffer_size().ok_or(Error::TooLarge)?;
    let mut samples = vec![0; size];
    let info = reader
        .next_frame(&mut samples)
        .map_err(|_| Error::Unreadable)?;
    let channels = info.color_type.samples();
    let on_paper =
        |v: u32, alpha: u8| ((v * alpha as u32 + paper * (255 - alpha as u32)) / 255) as u8;
    let pixels = samples[..info.buffer_size()]
        .chunks_exact(channels)
        .map(|p| match p {
            [v] => *v,
            [v, a] => on_paper(*v as u32, *a),
            [_, _, _] => gray(p) as u8,
            [_, _, _, a] => on_paper(gray(p), *a),
            _ => 255,
        });
    Ok(Gray {
        width,
        height,
        pixels: pixels.collect(),
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use qrcode::{Color, QrCode};

    /// Codes side by side on white, as a greyscale PNG.
    pub fn picture(contents: &[&[u8]], module: usize) -> Vec<u8> {
        let codes: Vec<_> = contents.iter().map(|c| QrCode::new(c).unwrap()).collect();
        let side = |code: &QrCode| (code.width() + 8) * module;
        let height = codes.iter().map(side).max().unwrap();
        let width = codes.iter().map(side).sum::<usize>();
        let mut pixels = vec![255; width * height];
        let mut left = 0;
        for code in &codes {
            for y in 0..code.width() * module {
                for x in 0..code.width() * module {
                    if code[(x / module, y / module)] == Color::Dark {
                        pixels[(y + 4 * module) * width + left + x + 4 * module] = 0;
                    }
                }
            }
            left += side(code);
        }
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, width as u32, height as u32);
        encoder.set_color(png::ColorType::Grayscale);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&pixels).unwrap();
        writer.finish().unwrap();
        bytes
    }

    #[test]
    fn bytes_come_out_as_they_went_in() {
        let all: Vec<u8> = (0..=255).collect();
        let other = [0xed, 0xa0, 0xbd, 0, 0xff, 1];
        for module in [1, 2, 4, 9] {
            let codes = read_codes(&picture(&[&all, &other], module)).unwrap();
            let mut contents = codes.contents.clone();
            contents.sort_by_key(|c| c.len());
            assert_eq!(contents, [&other[..], &all[..]], "{module} pixels wide");
            assert_eq!(codes.unreadable, 0);
        }
    }

    #[test]
    fn pictures_from_a_chat_work_too() {
        // As large as those of real brushes.
        let content: Vec<u8> = (0..300).map(|i| (i * 89 % 251) as u8).collect();
        let gray = decode(&picture(&[&content], 6), 255).unwrap();
        for (up, down) in [(1, 1), (1, 2), (2, 3), (3, 4)] {
            let small = gray.scaled(up, 1).scaled(1, down);
            let mut jpeg = Vec::new();
            let encoder = jpeg_encoder::Encoder::new(&mut jpeg, 40);
            let (width, height) = (small.width as u16, small.height as u16);
            let color = jpeg_encoder::ColorType::Luma;
            encoder.encode(&small.pixels, width, height, color).unwrap();
            let codes = read_codes(&jpeg).unwrap();
            assert_eq!(codes.contents, [&content[..]], "{up}/{down} of the size");
        }
    }

    fn png(gray: &Gray) -> Vec<u8> {
        let mut bytes = Vec::new();
        let (width, height) = (gray.width as u32, gray.height as u32);
        let mut encoder = png::Encoder::new(&mut bytes, width, height);
        encoder.set_color(png::ColorType::Grayscale);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&gray.pixels).unwrap();
        writer.finish().unwrap();
        bytes
    }

    #[test]
    fn the_same_code_twice_is_no_problem() {
        let codes = read_codes(&picture(&[&[7; 50], &[7; 50]], 4)).unwrap();
        assert_eq!((codes.contents.len(), codes.unreadable), (1, 0));
    }

    /// Those can make the search crash at full size.
    #[test]
    fn huge_codes_work() {
        const MODULE: usize = 150;
        let with_margin = decode(&picture(&[b"hello"], MODULE), 255).unwrap();
        let cut = 3 * MODULE;
        let side = with_margin.width - 2 * cut;
        let rows = with_margin.pixels.chunks(with_margin.width);
        let rows = rows.skip(cut).take(side);
        let gray = Gray {
            width: side,
            height: side,
            pixels: rows.flat_map(|row| &row[cut..][..side]).copied().collect(),
        };
        assert!(side * side <= MAX_SEARCHED);
        assert_eq!(read_codes(&png(&gray)).unwrap().contents, [b"hello"]);
    }

    /// Would take hours without limits.
    #[test]
    fn pictures_full_of_marks_do_not_take_forever() {
        for (side, step) in [(3000, 10), (3000, 80), (1500, 40)] {
            let start = std::time::Instant::now();
            let mark = |x: usize, y: usize| {
                let ring = x.abs_diff(3).max(y.abs_diff(3));
                ring == 3 || ring < 2
            };
            let size = step / 10;
            let at = |i: usize| (i % side % step / size, i / side % step / size);
            let dark = (0..side * side)
                .map(at)
                .map(|(x, y)| x < 7 && y < 7 && mark(x, y));
            let gray = Gray {
                width: side,
                height: side,
                pixels: dark.map(|dark| if dark { 0 } else { 255 }).collect(),
            };
            let codes = read_codes(&png(&gray)).unwrap();
            assert!(codes.contents.is_empty());
            println!("{side} {step}: {:?}", start.elapsed());
            assert!(start.elapsed().as_secs() < 60);
        }
    }

    #[test]
    fn jpegs_for_printing_work_too() {
        let gray = decode(&picture(&[b"hello"], 6), 255).unwrap();
        let (width, height) = (gray.width as u16, gray.height as u16);
        // No ink where it is white.
        let inks: Vec<u8> = gray.pixels.iter().flat_map(|&v| [255 - v; 4]).collect();
        for color in [
            jpeg_encoder::ColorType::Cmyk,
            jpeg_encoder::ColorType::CmykAsYcck,
        ] {
            let mut jpeg = Vec::new();
            let encoder = jpeg_encoder::Encoder::new(&mut jpeg, 90);
            encoder.encode(&inks, width, height, color).unwrap();
            assert_eq!(read_codes(&jpeg).unwrap().contents, [b"hello"], "{color:?}");
        }
    }

    #[test]
    fn too_large_pictures_are_called_that() {
        let mut jpeg = Vec::new();
        let encoder = jpeg_encoder::Encoder::new(&mut jpeg, 50);
        let color = jpeg_encoder::ColorType::Luma;
        encoder
            .encode(&vec![255; 9000 * 8], 9000, 8, color)
            .unwrap();
        assert_eq!(read_codes(&jpeg), Err(Error::TooLarge));
    }

    #[test]
    fn covered_codes_are_noticed_and_other_files_refused() {
        let good = picture(&[&[7; 200]], 4);
        let mut gray = decode(&good, 255).unwrap();
        let (width, height) = (gray.width, gray.height);
        for y in height * 2 / 5..height * 4 / 5 {
            gray.pixels[y * width + width * 2 / 5..][..width * 2 / 5].fill(0);
        }
        let codes = read_codes(&png(&gray)).unwrap();
        assert!(codes.contents.is_empty() && codes.unreadable == 1);

        assert_eq!(read_codes(b"GIF89a"), Err(Error::WrongKind));
        assert_eq!(read_codes(&good[..90]), Err(Error::Unreadable));
        assert_eq!(read_codes(&[0xff, 0xd8, 0xff, 0]), Err(Error::Unreadable));
    }
}
