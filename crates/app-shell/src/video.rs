//! Turns a recording into a video. The system does the compression.

use crate::film::Film;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub const RATE: u32 = 30;
/// Videos cannot be smaller, in pixels.
const LEAST_SIDE: f32 = 256.0;
const MAX_SIDE: f32 = 1280.0;
/// What encoders everywhere can work with.
const STEP: usize = 16;
/// The finished drawing can be seen for this long at the end, in seconds.
const REST: usize = 2;

/// For whoever makes the file.
#[derive(Clone, Debug, PartialEq)]
pub struct VideoPlan {
    pub path: PathBuf,
    /// Both are multiples of 16.
    pub width: u32,
    pub height: u32,
    /// Pictures per second.
    pub rate: u32,
    pub bits_per_second: u32,
}

/// Makes an MP4 file.
pub trait VideoWriter {
    /// NV12 without gaps: brightness, then both colours at half the size, taking turns.
    /// BT.709 with the range that is usual for videos.
    fn picture(&mut self, nv12: &[u8]) -> Result<(), String>;

    fn finish(self: Box<Self>) -> Result<(), String>;
}

/// Called on a thread of its own, on which the writer stays.
pub type VideoMaker = Arc<dyn Fn(&VideoPlan) -> Result<Box<dyn VideoWriter>, String> + Send + Sync>;

/// How long the video gets.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Length {
    /// As many pictures as there are steps.
    All,
    #[default]
    Seconds15,
    Seconds30,
    Seconds60,
}

impl Length {
    pub const ALL: [Self; 4] = [Self::Seconds15, Self::Seconds30, Self::Seconds60, Self::All];

    pub fn name(self) -> &'static str {
        match self {
            Self::All => "Every step",
            Self::Seconds15 => "15 s",
            Self::Seconds30 => "30 s",
            Self::Seconds60 => "60 s",
        }
    }

    /// Without the rest at the end.
    pub fn pictures(self, steps: usize) -> usize {
        let seconds = match self {
            // Short ones would be over at once.
            Self::All => return steps.max(steps.min(50) * 3),
            Self::Seconds15 => 15,
            Self::Seconds30 => 30,
            Self::Seconds60 => 60,
        };
        seconds * RATE as usize
    }
}

/// Which part of the video the picture covers, in one direction.
struct Side {
    video: usize,
    /// Where the picture begins, and how large it is there.
    start: usize,
    size: usize,
}

impl Side {
    fn new(size: f32) -> Self {
        let video =
            ((size / STEP as f32).round().max(1.0) as usize * STEP).max(LEAST_SIDE as usize);
        // Nobody can see a difference of a few pixels, but a line at the edge.
        let size = if size + STEP as f32 > video as f32 {
            video
        } else {
            size.round().max(1.0) as usize
        };
        Self {
            video,
            start: (video - size) / 2,
            size,
        }
    }

    /// For each pixel of the video the two next to it in the picture, and the share of the
    /// second. `None` outside.
    fn sources(&self, picture: usize) -> Vec<Option<(usize, usize, f32)>> {
        let scale = picture as f32 / self.size as f32;
        (0..self.video)
            .map(|v| {
                let at = v.checked_sub(self.start).filter(|v| *v < self.size)?;
                let at = ((at as f32 + 0.5) * scale - 0.5).clamp(0.0, picture as f32 - 1.0);
                let first = at as usize;
                Some((first, (first + 1).min(picture - 1), at - first as f32))
            })
            .collect()
    }
}

struct Converter {
    width: usize,
    columns: Vec<Option<(usize, usize, f32)>>,
    rows: Vec<Option<(usize, usize, f32)>>,
}

impl Converter {
    fn new(width: usize, height: usize) -> Self {
        let (w, h) = (width as f32, height as f32);
        let scale = (LEAST_SIDE / w.min(h)).max(1.0).min(MAX_SIDE / w.max(h));
        Self {
            width,
            columns: Side::new(w * scale).sources(width),
            rows: Side::new(h * scale).sources(height),
        }
    }

    fn convert(&self, rgb: &[u8]) -> Vec<u8> {
        let (width, height) = (self.columns.len(), self.rows.len());
        let mut out = vec![0; width * height * 3 / 2];
        let (light, colors) = out.split_at_mut(width * height);
        // Sums over the four pixels that share a colour.
        let mut sums = vec![[0.0f32; 2]; width / 2];
        for (y, row) in self.rows.iter().enumerate() {
            if y % 2 == 0 {
                sums.fill([0.0; 2]);
            }
            for (x, column) in self.columns.iter().enumerate() {
                let [r, g, b] = match (row, column) {
                    (Some(row), Some(column)) => self.pixel(rgb, *row, *column),
                    _ => [0.0; 3],
                };
                let y_ = 0.2126 * r + 0.7152 * g + 0.0722 * b;
                light[y * width + x] = (16.5 + y_ * (219.0 / 255.0)) as u8;
                let sum = &mut sums[x / 2];
                sum[0] += (b - y_) / 1.8556;
                sum[1] += (r - y_) / 1.5748;
            }
            if y % 2 == 1 {
                let line = &mut colors[y / 2 * width..][..width];
                for (out, sum) in line.as_chunks_mut::<2>().0.iter_mut().zip(&sums) {
                    *out = sum.map(|v| (128.5 + v * 0.25 * (224.0 / 255.0)) as u8);
                }
            }
        }
        out
    }

    fn pixel(&self, rgb: &[u8], row: (usize, usize, f32), column: (usize, usize, f32)) -> [f32; 3] {
        let at = |y: usize, x: usize| &rgb[(y * self.width + x) * 3..][..3];
        if row.2 == 0.0 && column.2 == 0.0 {
            let p = at(row.0, column.0);
            return [p[0] as f32, p[1] as f32, p[2] as f32];
        }
        let (a, b) = (at(row.0, column.0), at(row.0, column.1));
        let (c, d) = (at(row.1, column.0), at(row.1, column.1));
        std::array::from_fn(|i| {
            let mix = |a: u8, b: u8| a as f32 + (b as f32 - a as f32) * column.2;
            let (top, bottom) = (mix(a[i], b[i]), mix(c[i], d[i]));
            top + (bottom - top) * row.2
        })
    }
}

/// Takes a while. `progress` gets values from 0 to 1. A file that is not finished is removed.
pub fn make(
    film: &Film,
    length: Length,
    path: PathBuf,
    maker: &VideoMaker,
    stop: &AtomicBool,
    mut progress: impl FnMut(f32),
) -> Result<(), String> {
    if film.is_empty() {
        return Err("nothing was recorded yet".into());
    }
    let (width, height) = film.size();
    let converter = Converter::new(width as usize, height as usize);
    let (width, height) = (converter.columns.len(), converter.rows.len());
    let plan = VideoPlan {
        path,
        width: width as u32,
        height: height as u32,
        rate: RATE,
        bits_per_second: ((width * height) as u32 * 8).clamp(1_500_000, 10_000_000),
    };
    let mut result = Ok(());
    let write = || {
        let mut writer = maker(&plan)?;
        let count = length.pictures(film.len());
        let all = (count + REST * RATE as usize) as f32;
        let mut last = Vec::new();
        let mut steps = 0;
        film.play(count, |i, rgb| {
            if stop.load(Ordering::Relaxed) {
                result = Err("it was stopped".into());
                return false;
            }
            // Slower than there are steps, the same one is shown several times.
            let step = ((i + 1) * film.len()).div_ceil(count);
            if step != steps {
                (steps, last) = (step, converter.convert(rgb));
            }
            result = writer.picture(&last);
            progress((i + 1) as f32 / all);
            result.is_ok()
        });
        result?;
        for i in 0..REST * RATE as usize {
            writer.picture(&last)?;
            progress((count + i + 1) as f32 / all);
        }
        writer.finish()
    };
    let written = write();
    if written.is_err() {
        // There may be none yet.
        let _ = std::fs::remove_file(&plan.path);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_suit_encoders() {
        let size = |w, h| {
            let c = Converter::new(w, h);
            (c.columns.len(), c.rows.len())
        };
        assert_eq!(size(1280, 720), (1280, 720));
        assert_eq!(size(1280, 625), (1280, 624));
        assert_eq!(size(100, 60), (432, 256));
        // With black bars.
        let thin = Converter::new(1280, 20);
        assert_eq!((thin.columns.len(), thin.rows.len()), (1280, 256));
        assert!(thin.rows[0].is_none() && thin.rows[128].is_some());
        for (w, h) in [(1, 1), (1, 1280), (333, 517), (1280, 1279)] {
            let (w, h) = size(w, h);
            assert!(w % 16 == 0 && h % 16 == 0 && w <= 1280 && h <= 1280 && w.min(h) >= 256);
        }
    }

    #[test]
    fn colours_are_those_of_videos() {
        let converter = Converter::new(256, 256);
        let color = |rgb: [u8; 3]| {
            let nv12 = converter.convert(&rgb.repeat(256 * 256));
            [nv12[0], nv12[256 * 256], nv12[256 * 256 + 1]]
        };
        assert_eq!(color([255; 3]), [235, 128, 128]);
        assert_eq!(color([0; 3]), [16, 128, 128]);
        assert_eq!(color([255, 0, 0]), [63, 102, 240]);
        assert_eq!(color([0, 0, 255]), [32, 240, 118]);
    }

    #[test]
    fn lengths_are_what_they_say() {
        assert_eq!(Length::Seconds15.pictures(9), 450);
        assert_eq!(Length::All.pictures(2000), 2000);
        assert_eq!(Length::All.pictures(10), 30);
        assert_eq!(Length::All.pictures(100), 150);
        assert_eq!(Length::All.pictures(0), 0);
    }
}
