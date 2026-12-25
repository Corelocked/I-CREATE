use super::GpuCanvas;
use crate::GpuContext;
use crate::history::{BATCH, mapped_tiles, read_out};
use core_engine::{Coverage, Selection, TILE_SIZE, TileId};
use glam::{IVec2, UVec2, ivec2, uvec2};
use wgpu::MapMode;

/// Paint that was copied off a layer, no larger than it has to be.
#[derive(Clone, Debug, PartialEq)]
pub struct Cutout {
    /// Its first pixel on the canvas.
    pub origin: IVec2,
    pub width: u32,
    pub height: u32,
    /// Tightly packed RGBA8, premultiplied.
    pub rgba: Vec<u8>,
}

impl GpuCanvas {
    /// What is selected on the active layer, or all of the layer if nothing is, without what its
    /// mask hides. Waits for the GPU. `None` if there is no paint.
    pub fn cutout(&mut self, gpu: &GpuContext) -> Option<Cutout> {
        self.settle(gpu);
        let selection = self.selection.clone();
        let selection = selection.as_deref();
        let tiles: Vec<_> = self
            .layer_tiles(self.layers.active().id)
            .into_iter()
            .filter(|(tile, _)| selection.is_none_or(|s| s.coverage(tile.coord).is_some()))
            .collect();
        let corner = |coord: core_engine::TileCoord| UVec2::from(coord.origin());
        let lo = tiles.iter().map(|(t, _)| corner(t.coord));
        let lo = lo.reduce(UVec2::min)?;
        let hi = tiles.iter().map(|(t, _)| corner(t.coord) + TILE_SIZE);
        // Paint can go on beyond the edge, where nobody sees it.
        let canvas = uvec2(self.size.width, self.size.height);
        let hi = hi.reduce(UVec2::max)?.min(canvas);
        let size = hi - lo;
        let row = size.x as usize * 4;
        let mut rgba = vec![0; row * size.y as usize];
        let mask = self.layers.active().mask.filter(|mask| mask.on);
        let hides = |tile: &TileId| {
            let layer = mask?.id;
            self.tiles.get(TileId { layer, ..*tile })
        };
        let hiding: Vec<_> = tiles.iter().filter_map(|(tile, _)| hides(tile)).collect();
        let mut hidden = Vec::with_capacity(hiding.len());
        for batch in hiding.chunks(BATCH) {
            let buffer = read_out(batch.iter().copied(), gpu, &self.pool);
            buffer
                .slice(..)
                .map_async(MapMode::Read, |r| r.expect("reading a mask failed"));
            gpu.wait_idle();
            for pixels in mapped_tiles(&buffer) {
                // Only how opaque it is counts.
                hidden.push(
                    pixels
                        .iter()
                        .skip(3)
                        .step_by(4)
                        .copied()
                        .collect::<Vec<u8>>(),
                );
            }
        }
        let mut hidden = hidden.into_iter();
        for batch in tiles.chunks(BATCH) {
            let buffer = read_out(batch.iter().map(|(_, slot)| *slot), gpu, &self.pool);
            buffer
                .slice(..)
                .map_async(MapMode::Read, |r| r.expect("reading a layer failed"));
            gpu.wait_idle();
            for ((tile, _), mut pixels) in batch.iter().zip(mapped_tiles(&buffer)) {
                if let Some(part) = selection.and_then(|s: &Selection| s.coverage(tile.coord)) {
                    keep(&mut pixels, part);
                }
                if hides(tile).is_some() {
                    let hidden = hidden.next().expect("read above");
                    for (pixel, hidden) in pixels.as_chunks_mut::<4>().0.iter_mut().zip(hidden) {
                        *pixel = pixel.map(|v| part_of(v, 255 - hidden));
                    }
                }
                let at = corner(tile.coord) - lo;
                let shown = (size - at).min(UVec2::splat(TILE_SIZE));
                let lines = pixels.chunks(TILE_SIZE as usize * 4);
                for (y, line) in lines.take(shown.y as usize).enumerate() {
                    let start = (at.y as usize + y) * row + at.x as usize * 4;
                    let count = shown.x as usize * 4;
                    rgba[start..][..count].copy_from_slice(&line[..count]);
                }
            }
        }
        trim(lo, size, rgba)
    }
}

fn part_of(v: u8, of: u8) -> u8 {
    ((v as u32 * of as u32 + 127) / 255) as u8
}

/// Only the part of a tile that is selected.
fn keep(pixels: &mut [u8], part: &Coverage) {
    if *part == Coverage::Full {
        return;
    }
    let side = TILE_SIZE as usize;
    for (i, pixel) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let inside = part.at(i % side, i / side);
        *pixel = pixel.map(|v| part_of(v, inside));
    }
}

/// Without the empty rows and columns around it.
fn trim(origin: UVec2, size: UVec2, mut rgba: Vec<u8>) -> Option<Cutout> {
    let row = size.x as usize * 4;
    let (mut lo, mut hi) = (size, UVec2::ZERO);
    for (y, line) in rgba.chunks_exact(row).enumerate() {
        let pixels = line.as_chunks::<4>().0;
        let painted = |p: &[u8; 4]| *p != [0; 4];
        if let (Some(first), Some(last)) = (
            pixels.iter().position(painted),
            pixels.iter().rposition(painted),
        ) {
            lo = lo.min(uvec2(first as u32, y as u32));
            hi = hi.max(uvec2(last as u32, y as u32) + 1);
        }
    }
    if hi == UVec2::ZERO {
        return None;
    }
    let new = hi - lo;
    let count = new.x as usize * 4;
    // In place, as this can be most of the memory there is.
    for y in 0..new.y as usize {
        let start = (lo.y as usize + y) * row + lo.x as usize * 4;
        rgba.copy_within(start..start + count, y * count);
    }
    rgba.truncate(new.y as usize * count);
    rgba.shrink_to_fit();
    let origin = origin + lo;
    Some(Cutout {
        origin: ivec2(origin.x as i32, origin.y as i32),
        width: new.x,
        height: new.y,
        rgba,
    })
}
