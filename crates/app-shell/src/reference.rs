//! A picture to look at while painting, made ready on a thread of its own.

use crate::{clipping, photo};
use egui::{Color32, ColorImage};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

/// The most that egui takes as a texture without being told otherwise.
const ROOM: photo::Room = photo::Room {
    side: 2048,
    pixels: 1 << 22,
};
/// It is saved with the artwork each time.
const MAX_BYTES: usize = 8 << 20;
/// Smaller ones look the same.
const LEAST_SIDE: usize = 64;

/// A picture and smaller versions of itself, each half as large as the one before, as shrinking
/// it a lot at once would make it flicker.
#[derive(Clone)]
pub struct Levels(pub Vec<Arc<ColorImage>>);

impl Levels {
    /// `rgba` is premultiplied.
    pub fn new(width: usize, height: usize, rgba: &[u8]) -> Self {
        let mut levels = vec![Arc::new(ColorImage::from_rgba_premultiplied(
            [width, height],
            rgba,
        ))];
        while let Some(last) = levels.last()
            && last.resolution()[0].max(last.resolution()[1]) > LEAST_SIDE
        {
            let next = half(last);
            levels.push(Arc::new(next));
        }
        Self(levels)
    }

    pub fn size(&self) -> egui::Vec2 {
        let [width, height] = self.0[0].resolution();
        egui::vec2(width as f32, height as f32)
    }

    /// The smallest one that is still sharp at this scale.
    pub fn level(&self, scale: f32) -> usize {
        let halvings = (1.0 / scale.max(1e-3)).log2().floor().max(0.0);
        (halvings as usize).min(self.0.len() - 1)
    }

    /// sRGB-encoded. `None` where there is nothing.
    pub fn color_at(&self, x: f32, y: f32) -> Option<[f32; 3]> {
        let image = &self.0[0];
        let [width, height] = image.resolution();
        let inside = x >= 0.0 && y >= 0.0 && x < width as f32 && y < height as f32;
        let color = inside.then(|| image.pixels()[y as usize * width + x as usize])?;
        let alpha = color.a() as f32;
        (alpha > 0.0)
            .then(|| [color.r(), color.g(), color.b()].map(|v| (v as f32 / alpha).min(1.0)))
    }
}

fn half(image: &ColorImage) -> ColorImage {
    let [width, height] = image.resolution();
    let size = [(width / 2).max(1), (height / 2).max(1)];
    let mut pixels = Vec::with_capacity(size[0] * size[1]);
    for y in 0..size[1] {
        for x in 0..size[0] {
            let mut sum = [2u32; 4];
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let (x, y) = ((x * 2 + dx).min(width - 1), (y * 2 + dy).min(height - 1));
                let color = image.pixels()[y * width + x].to_array();
                sum.iter_mut().zip(color).for_each(|(s, v)| *s += v as u32);
            }
            let [r, g, b, a] = sum.map(|v| (v / 4) as u8);
            pixels.push(Color32::from_rgba_premultiplied(r, g, b, a));
        }
    }
    ColorImage::new(size, pixels)
}

/// Ready to be shown, and to be saved with the artwork.
pub struct Reference {
    pub levels: Levels,
    pub png: Arc<Vec<u8>>,
}

/// Read any picture and make it small enough. Without its notes, as those of a photo tell where
/// it was taken, and artworks are shared.
pub fn from_picture(bytes: &[u8], stop: &AtomicBool) -> Result<Reference, String> {
    guarded(|| {
        let mut photo = photo::read(bytes, ROOM, stop)?;
        loop {
            let levels = Levels::new(photo.width, photo.height, &photo.rgba);
            clipping::unmultiply(&mut photo.rgba);
            let (width, height) = (photo.width as u32, photo.height as u32);
            let png = clipping::to_png(width, height, &photo.rgba)?;
            if png.len() <= MAX_BYTES || levels.0.len() < 2 {
                let png = Arc::new(png);
                return Ok(Reference { levels, png });
            }
            let next = &levels.0[1];
            [photo.width, photo.height] = next.resolution();
            photo.rgba = next.pixels().iter().flat_map(|p| p.to_array()).collect();
        }
    })
}

/// The one that was saved with an artwork, which stays as it is.
pub fn from_document(png: Arc<Vec<u8>>, stop: &AtomicBool) -> Result<Reference, String> {
    guarded(|| {
        let photo = photo::read(&png, ROOM, stop)?;
        let levels = Levels::new(photo.width, photo.height, &photo.rgba);
        Ok(Reference { levels, png })
    })
}

fn guarded(read: impl FnOnce() -> Result<Reference, String>) -> Result<Reference, String> {
    let result = catch_unwind(AssertUnwindSafe(read));
    result.unwrap_or_else(|_| Err("the file is damaged".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smaller_versions_look_the_same() {
        let rgba: Vec<u8> = (0..300 * 101)
            .flat_map(|i| {
                if i % 2 == 0 {
                    [200, 100, 0, 255]
                } else {
                    [0, 100, 0, 255]
                }
            })
            .collect();
        let levels = Levels::new(300, 101, &rgba);
        let sizes: Vec<_> = levels.0.iter().map(|l| l.resolution()).collect();
        assert_eq!(sizes, [[300, 101], [150, 50], [75, 25], [37, 12]]);
        for level in &levels.0[1..] {
            let color = level.pixels()[level.resolution()[0] + 5];
            assert_eq!(color, Color32::from_rgb(100, 100, 0));
        }
        assert_eq!(
            [2.0, 1.0, 0.6, 0.5, 0.2, 0.0].map(|s| levels.level(s)),
            [0, 0, 0, 1, 2, 3]
        );
        assert_eq!(levels.color_at(300.0, 5.0), None);
        assert_eq!(
            levels.color_at(0.5, 0.5),
            Some([200.0 / 255.0, 100.0 / 255.0, 0.0])
        );
        let clear = Levels::new(1, 1, &[0; 4]);
        assert_eq!(clear.color_at(0.0, 0.0), None);
        let faint = Levels::new(1, 1, &[50, 0, 25, 50]);
        assert_eq!(faint.color_at(0.0, 0.0), Some([1.0, 0.0, 0.5]));
    }

    #[test]
    fn what_is_saved_is_small_and_reads_the_same() {
        // Noise is the worst there is.
        let mut seed = 1u32;
        let noise: Vec<u8> = (0..2500 * 1500 * 4)
            .map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed >> 24) as u8
            })
            .collect();
        let file = clipping::to_png(2500, 1500, &noise).unwrap();
        let stop = AtomicBool::new(false);
        let reference = from_picture(&file, &stop).unwrap();
        assert!(reference.png.len() <= MAX_BYTES);
        let again = from_document(reference.png.clone(), &stop).unwrap();
        assert!(Arc::ptr_eq(&again.png, &reference.png));
        assert_eq!(
            again.levels.0[0].resolution(),
            reference.levels.0[0].resolution()
        );
        assert!(again.levels.0[0].pixels() == reference.levels.0[0].pixels());
        for bad in [&b""[..], b"hello", &file[..5000]] {
            assert!(from_picture(bad, &stop).is_err());
            assert!(from_document(Arc::new(bad.to_vec()), &stop).is_err());
        }
    }
}
