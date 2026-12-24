//! How a drawing came to be, step by step.
//!
//! After each change only the parts of the picture that look different are kept, as small
//! JPEG files. All of it is stored with the document.

use core_engine::CanvasSize;
use jpeg_encoder::{ColorType, Encoder, SamplingFactor};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;

const MAGIC: &[u8; 5] = b"ICTL\x01";
/// Of the pictures. Enough for a sharp video, and still quick to make while painting.
const MAX_SIDE: u32 = 1280;
/// Side of the parts that are compared, in pixels.
const PART: usize = 64;
/// Parts next to each other in the JPEG files.
const COLUMNS: usize = 16;
const QUALITY: u8 = 86;
/// Beside pictures that have another shape than the film.
const AROUND: [u8; 3] = [46, 46, 50];
/// Beyond either of these, every other step is left out.
const MAX_STEPS: usize = 2400;
const MAX_BYTES: usize = 24 << 20;

/// What changed from one picture to the next.
struct Step {
    /// Which parts these are, line by line.
    parts: Vec<u16>,
    /// They are in here in the same order, line by line.
    jpeg: Vec<u8>,
}

/// Cheap to copy.
#[derive(Clone)]
pub struct Film {
    width: usize,
    height: usize,
    steps: Vec<Arc<Step>>,
    /// Changes of the canvas for each step.
    stride: u32,
}

impl Film {
    pub fn new(canvas: CanvasSize) -> Self {
        let zoom = MAX_SIDE as f32 / canvas.width.max(canvas.height) as f32;
        let side = |v: u32| (v as f32 * zoom.min(1.0)).round().max(1.0) as usize;
        Self {
            width: side(canvas.width),
            height: side(canvas.height),
            steps: Vec::new(),
            stride: 1,
        }
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width as u32, self.height as u32)
    }

    pub fn len(&self) -> usize {
        self.steps.len()
    }

    pub fn is_empty(&self) -> bool {
        self.steps.is_empty()
    }

    /// How large a picture of the canvas is in it. If the canvas was cropped since the film
    /// began, there can be room left on two sides.
    pub fn fit(frame: (u32, u32), canvas: CanvasSize) -> (u32, u32) {
        let (width, height) = (frame.0 as f64, frame.1 as f64);
        let zoom = (width / canvas.width as f64).min(height / canvas.height as f64);
        let side = |v: u32, room: u32| {
            let side = (v as f64 * zoom).round().max(1.0) as u32;
            // That much is only rounding.
            if side + 1 >= room { room } else { side }
        };
        (side(canvas.width, frame.0), side(canvas.height, frame.1))
    }

    fn columns(&self) -> usize {
        self.width.div_ceil(PART)
    }

    fn bytes(&self) -> usize {
        self.steps.iter().map(|s| s.jpeg.len()).sum()
    }

    pub fn write(&self) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        let number = |v: usize| (v as u32).to_le_bytes();
        for value in [self.width, self.height, self.stride as usize] {
            out.extend(number(value));
        }
        for step in &self.steps {
            out.extend(number(step.parts.len()));
            out.extend(number(step.jpeg.len()));
            out.extend(step.parts.iter().flat_map(|p| p.to_le_bytes()));
            out.extend(&step.jpeg);
        }
        out
    }

    /// `None` if it is not from here. The canvas may have had another size when it began.
    /// Damaged pictures only show up when playing it.
    pub fn read(bytes: &[u8]) -> Option<Self> {
        fn number(rest: &mut &[u8]) -> Option<usize> {
            let (value, after) = rest.split_first_chunk::<4>()?;
            *rest = after;
            Some(u32::from_le_bytes(*value) as usize)
        }
        let mut rest = bytes.strip_prefix(MAGIC)?;
        let (width, height) = (number(&mut rest)?, number(&mut rest)?);
        let stride = number(&mut rest)?;
        let sides = 1..=MAX_SIDE as usize;
        if !(sides.contains(&width) && sides.contains(&height)) {
            return None;
        }
        let mut film = Self {
            width,
            height,
            steps: Vec::new(),
            stride: u32::try_from(stride).ok()?.clamp(1, 1 << 16),
        };
        let count = film.columns() * height.div_ceil(PART);
        while !rest.is_empty() {
            let (parts, length) = (number(&mut rest)?, number(&mut rest)?);
            if parts == 0 || parts > count || length > MAX_BYTES {
                return None;
            }
            let (places, after) = rest.split_at_checked(parts * 2)?;
            let (jpeg, after) = after.split_at_checked(length)?;
            rest = after;
            let places = places.as_chunks::<2>().0.iter();
            let parts: Vec<_> = places.map(|p| u16::from_le_bytes(*p)).collect();
            if parts.iter().any(|&p| p as usize >= count) {
                return None;
            }
            let jpeg = jpeg.to_vec();
            film.steps.push(Arc::new(Step { parts, jpeg }));
        }
        Some(film)
    }

    /// Where a part is in the picture: its first pixel, and how many lines and columns of it
    /// are inside.
    fn place(&self, part: u16) -> (usize, usize, usize) {
        let (x, y) = (
            part as usize % self.columns() * PART,
            part as usize / self.columns() * PART,
        );
        let (w, h) = (PART.min(self.width - x), PART.min(self.height - y));
        (y * self.width + x, w, h)
    }

    /// As RGB, in the middle of the frame.
    fn framed(&self, rgba: &[u8], (width, height): (u32, u32)) -> Option<Vec<u8>> {
        let (width, height) = (width as usize, height as usize);
        let fits = width <= self.width && height <= self.height;
        if !fits || width == 0 || rgba.len() != width * height * 4 {
            return None;
        }
        let mut rgb = AROUND.repeat(self.width * self.height);
        let first = (self.height - height) / 2 * self.width + (self.width - width) / 2;
        for (y, line) in rgba.chunks(width * 4).enumerate() {
            let target = &mut rgb[(first + y * self.width) * 3..][..width * 3];
            for (to, from) in target.chunks_mut(3).zip(line.chunks(4)) {
                to.copy_from_slice(&from[..3]);
            }
        }
        Some(rgb)
    }

    /// Add what is different between two pictures, both RGB. Without the first one all of it is.
    fn push(&mut self, before: Option<&[u8]>, after: &[u8]) {
        let count = self.columns() * self.height.div_ceil(PART);
        let changed = |part: &u16| {
            let Some(before) = before else { return true };
            let (first, w, h) = self.place(*part);
            (0..h).any(|y| {
                let line = (first + y * self.width) * 3;
                let line = line..line + w * 3;
                before[line.clone()] != after[line]
            })
        };
        let parts: Vec<u16> = (0..count as u16).filter(changed).collect();
        if let Some(step) = self.pack(parts, after) {
            self.steps.push(Arc::new(step));
        }
        while (self.steps.len() > MAX_STEPS || self.bytes() > MAX_BYTES) && self.steps.len() > 16 {
            self.thin_out();
        }
    }

    fn pack(&self, parts: Vec<u16>, picture: &[u8]) -> Option<Step> {
        if parts.is_empty() {
            return None;
        }
        let (width, height) = sheet(parts.len());
        let mut pixels = vec![0; width * height * 3];
        for (i, &part) in parts.iter().enumerate() {
            let (first, w, h) = self.place(part);
            let corner = i / COLUMNS * PART * width + i % COLUMNS * PART;
            for y in 0..PART {
                // The edge goes on outside, which takes the least space.
                let from = (first + y.min(h - 1) * self.width) * 3;
                let to = (corner + y * width) * 3;
                pixels[to..to + w * 3].copy_from_slice(&picture[from..from + w * 3]);
                for x in w..PART {
                    let last = to + (w - 1) * 3;
                    pixels.copy_within(last..last + 3, to + x * 3);
                }
            }
        }
        let mut jpeg = Vec::new();
        let mut encoder = Encoder::new(&mut jpeg, QUALITY);
        encoder.set_sampling_factor(SamplingFactor::F_1_1);
        let done = encoder.encode(&pixels, width as u16, height as u16, ColorType::Rgb);
        if let Err(e) = done {
            log::error!("could not record a step: {e}");
            return None;
        }
        Some(Step { parts, jpeg })
    }

    /// Bring a picture from the step before to this one. Damaged steps change nothing.
    fn apply(&self, step: &Step, picture: &mut [u8]) {
        let (width, height) = sheet(step.parts.len());
        let options = DecoderOptions::default()
            .jpeg_set_out_colorspace(ColorSpace::RGB)
            .set_max_width(width)
            .set_max_height(height);
        let mut decoder = JpegDecoder::new_with_options(ZCursor::new(&step.jpeg), options);
        let pixels = match decoder.decode() {
            Ok(pixels) if pixels.len() == width * height * 3 => pixels,
            _ => {
                log::warn!("a step of the recording is damaged");
                return;
            }
        };
        for (i, &part) in step.parts.iter().enumerate() {
            let (first, w, h) = self.place(part);
            let corner = i / COLUMNS * PART * width + i % COLUMNS * PART;
            for y in 0..h {
                let to = (first + y * self.width) * 3;
                let from = (corner + y * width) * 3;
                picture[to..to + w * 3].copy_from_slice(&pixels[from..from + w * 3]);
            }
        }
    }

    /// Two steps become one.
    fn thin_out(&mut self) {
        let mut scratch = vec![255; self.width * self.height * 3];
        let steps = std::mem::take(&mut self.steps);
        for pair in steps.chunks(2) {
            let [first, second] = pair else {
                self.steps.extend_from_slice(pair);
                continue;
            };
            let is_new = |part: &&u16| !second.parts.contains(part);
            let left = first.parts.iter().filter(is_new).count();
            if left == 0 {
                self.steps.push(second.clone());
                continue;
            }
            self.apply(first, &mut scratch);
            self.apply(second, &mut scratch);
            let mut parts = [&first.parts[..], &second.parts[..]].concat();
            parts.sort_unstable();
            parts.dedup();
            let both = self.pack(parts, &scratch);
            self.steps.extend(both.map(Arc::new));
        }
        self.stride *= 2;
    }

    /// Calls `show` with one RGB picture after the other, `count` in all, until it returns
    /// false.
    pub fn play(&self, count: usize, mut show: impl FnMut(usize, &[u8]) -> bool) {
        let mut picture = vec![255; self.width * self.height * 3];
        let mut done = 0;
        for i in 0..count {
            let until = ((i + 1) * self.len()).div_ceil(count);
            for step in &self.steps[done..until] {
                self.apply(step, &mut picture);
            }
            done = until;
            if !show(i, &picture) {
                break;
            }
        }
    }
}

/// Width and height of the JPEG file for this many parts.
fn sheet(parts: usize) -> (usize, usize) {
    (parts.min(COLUMNS) * PART, parts.div_ceil(COLUMNS) * PART)
}

enum Job {
    /// RGBA8 without transparency, and its size.
    Picture(Vec<u8>, (u32, u32)),
    Copy(Sender<Film>),
}

/// Compares and compresses on a thread of its own.
pub struct Recorder {
    jobs: Sender<Job>,
    waiting: Arc<AtomicUsize>,
    stride: Arc<AtomicUsize>,
}

impl Recorder {
    pub fn new(film: Film) -> Self {
        let (jobs, inbox) = channel();
        let waiting = Arc::new(AtomicUsize::new(0));
        let stride = Arc::new(AtomicUsize::new(film.stride as usize));
        let shared = (waiting.clone(), stride.clone());
        // Ends when `jobs` is dropped.
        std::thread::Builder::new()
            .name("timelapse".into())
            .spawn(move || record(film, &inbox, &shared.0, &shared.1))
            .expect("could not start the timelapse thread");
        Self {
            jobs,
            waiting,
            stride,
        }
    }

    fn send(&self, job: Job) {
        if self.jobs.send(job).is_err() {
            log::error!("the timelapse thread is gone");
        }
    }

    /// It must not be larger than the film.
    pub fn picture(&self, rgba: Vec<u8>, size: (u32, u32)) {
        self.waiting.fetch_add(1, Ordering::AcqRel);
        self.send(Job::Picture(rgba, size));
    }

    /// Whether it is still working on earlier pictures.
    pub fn is_busy(&self) -> bool {
        self.waiting.load(Ordering::Acquire) > 0
    }

    /// Changes of the canvas until the next picture is needed.
    pub fn stride(&self) -> usize {
        self.stride.load(Ordering::Acquire)
    }

    /// The recording with all pictures so far, once those are done.
    pub fn copy(&self) -> Receiver<Film> {
        let (sender, receiver) = channel();
        self.send(Job::Copy(sender));
        receiver
    }
}

fn record(mut film: Film, jobs: &Receiver<Job>, waiting: &AtomicUsize, stride: &AtomicUsize) {
    let mut last: Option<Vec<u8>> = None;
    for job in jobs {
        match job {
            Job::Picture(rgba, size) => {
                if let Some(rgb) = film.framed(&rgba, size) {
                    film.push(last.as_deref(), &rgb);
                    last = Some(rgb);
                    stride.store(film.stride as usize, Ordering::Release);
                }
                waiting.fetch_sub(1, Ordering::AcqRel);
            }
            Job::Copy(reply) => drop(reply.send(film.clone())),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const CANVAS: CanvasSize = CanvasSize {
        width: 300,
        height: 170,
    };

    /// White, with a black square for each step.
    fn picture(steps: usize) -> Vec<u8> {
        let mut rgba = vec![255; 300 * 170 * 4];
        for step in 0..steps {
            let (left, top) = (step * 37 % 280, step * 23 % 150);
            for y in top..top + 20 {
                for x in left..left + 20 {
                    let i = (y * 300 + x) * 4;
                    rgba[i..i + 3].copy_from_slice(&[(step * 40 % 200) as u8, 0, 60]);
                }
            }
        }
        rgba
    }

    pub(crate) fn film(steps: usize) -> Film {
        let recorder = Recorder::new(Film::new(CANVAS));
        for step in 0..steps {
            recorder.picture(picture(step), (300, 170));
            // Nothing new.
            recorder.picture(picture(step), (300, 170));
        }
        let film = recorder.copy().recv().unwrap();
        assert!(!recorder.is_busy());
        film
    }

    fn looks_like(rgb: &[u8], rgba: &[u8]) {
        let far = rgb.chunks(3).zip(rgba.chunks(4)).map(|(a, b)| {
            let far = (0..3).map(|c| a[c].abs_diff(b[c]) as u64);
            far.max().unwrap()
        });
        let (sum, count) = far.fold((0, 0), |(sum, n), v| (sum + v, n + 1));
        assert!(sum < count * 3, "{} on average", sum as f32 / count as f32);
    }

    #[test]
    fn plays_what_was_recorded() {
        let film = film(12);
        assert_eq!(film.len(), 12);
        let film = Film::read(&film.write()).unwrap();
        let mut shown = 0;
        film.play(12, |i, rgb| {
            looks_like(rgb, &picture(i));
            shown += 1;
            true
        });
        assert_eq!(shown, 12);
        // Faster and slower, it always ends with the last one.
        for count in [1, 5, 40] {
            let mut last = Vec::new();
            film.play(count, |_, rgb| {
                last = rgb.to_vec();
                true
            });
            looks_like(&last, &picture(11));
        }
        let mut first = Vec::new();
        film.play(40, |_, rgb| {
            first = rgb.to_vec();
            false
        });
        looks_like(&first, &picture(0));
    }

    #[test]
    fn thinning_out_keeps_the_end() {
        let mut film = film(15);
        film.thin_out();
        assert_eq!((film.len(), film.stride), (8, 2));
        film.play(8, |i, rgb| {
            looks_like(rgb, &picture((i * 2 + 1).min(14)));
            true
        });
        film.thin_out();
        film.play(4, |i, rgb| {
            looks_like(rgb, &picture((i * 4 + 3).min(14)));
            true
        });
    }

    #[test]
    fn damaged_recordings_are_no_problem() {
        let bytes = film(5).write();
        for (at, side) in [(5, 0), (9, 1281), (9, u32::MAX)] {
            let mut bytes = bytes.clone();
            bytes[at..at + 4].copy_from_slice(&u32::to_le_bytes(side));
            assert!(Film::read(&bytes).is_none(), "{side}");
        }
        for end in 0..bytes.len() {
            // Only whole steps count.
            if let Some(film) = Film::read(&bytes[..end]) {
                film.play(3, |_, _| true);
            }
        }
        for i in (0..bytes.len()).step_by(3) {
            let mut bytes = bytes.clone();
            bytes[i] ^= 0x5a;
            if let Some(film) = Film::read(&bytes) {
                film.play(5, |_, _| true);
            }
        }
    }

    #[test]
    fn large_canvases_are_recorded_smaller() {
        let film = Film::new(CanvasSize::new(4096, 2000));
        assert_eq!(film.size(), (1280, 625));
        assert_eq!(Film::new(CanvasSize::new(1, 32768)).size(), (1, 1280));
    }

    #[test]
    fn pictures_of_another_shape_are_framed() {
        let frame = Film::new(CANVAS).size();
        // The same shape, and one that is off by the last bit.
        for (width, height) in [(300, 170), (3000, 1700), (151, 85)] {
            let size = Film::fit(frame, CanvasSize::new(width, height));
            assert_eq!(size, (300, 170));
        }
        assert_eq!(Film::fit(frame, CanvasSize::new(50, 100)), (85, 170));
        assert_eq!(Film::fit(frame, CanvasSize::new(8192, 16)), (300, 1));

        // It goes on with what was saved.
        let film = Film::read(&film(3).write()).unwrap();
        let recorder = Recorder::new(film);
        recorder.picture([200, 10, 10, 255].repeat(85 * 170), (85, 170));
        // Not what was agreed.
        recorder.picture(vec![0; 40], (85, 170));
        recorder.picture(vec![0; 400 * 170 * 4], (400, 170));
        recorder.picture(picture(8), (300, 170));
        let film = recorder.copy().recv().unwrap();
        assert_eq!((film.len(), film.size()), (5, (300, 170)));
        film.play(5, |i, rgb| {
            let near = |x: usize, y: usize, color: [u8; 3]| {
                let at = &rgb[(y * 300 + x) * 3..][..3];
                at.iter().zip(color).all(|(a, b)| a.abs_diff(b) < 12)
            };
            if i == 3 {
                assert!(near(150, 5, [200, 10, 10]) && near(150, 165, [200, 10, 10]));
                assert!(near(20, 80, AROUND) && near(280, 80, AROUND));
            } else if i == 4 {
                looks_like(rgb, &picture(8));
            }
            true
        });
    }
}
