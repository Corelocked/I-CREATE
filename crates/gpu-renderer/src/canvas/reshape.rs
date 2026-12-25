//! Another size for the whole canvas: cutting some of it off, adding room, or scaling it.

use super::{GpuCanvas, QuadInstance};
use crate::GpuContext;
use crate::history::{Before, Reshaped};
use crate::resample::{ResamplePass, Work, sources};
use crate::stroke::begin_pass;
use crate::tile_pool::{PoolFull, TilePool, TileSlot};
use core_engine::{CanvasSize, LayerId, TILE_SIZE, TileCoord, TileId};
use glam::{Affine2, DVec2, IVec2, Vec2};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use wgpu::*;

const TILE: i32 = TILE_SIZE as i32;

/// How a new tile gets its pixels.
enum Shape {
    /// From where the new canvas starts on the old one.
    Crop(IVec2),
    Scale(Box<ResamplePass>),
}

/// The tiles made so far, by their place and what they are made of. Layers that share tiles
/// go on sharing them this way.
type Made = HashMap<(TileCoord, Vec<(TileCoord, TileSlot)>), TileSlot>;

impl GpuCanvas {
    /// Make the canvas a different part of the plane, which starts at `origin` on the one there
    /// is now. What is outside is gone, and what is new is empty. Changes nothing if there is no
    /// memory for it.
    pub fn crop(
        &mut self,
        gpu: &GpuContext,
        origin: IVec2,
        size: CanvasSize,
    ) -> Result<(), PoolFull> {
        let change = Affine2::from_translation(-origin.as_vec2());
        self.reshape(gpu, size, change, Shape::Crop(origin))
    }

    /// Scale everything to a new size. Changes nothing if there is no memory for it.
    pub fn resize(&mut self, gpu: &GpuContext, size: CanvasSize) -> Result<(), PoolFull> {
        let sides = |s: CanvasSize| DVec2::new(s.width as f64, s.height as f64);
        let scale = sides(size) / sides(self.size);
        let pass = ResamplePass::new(gpu, &self.pool, self.size, size);
        let change = Affine2::from_scale(scale.as_vec2());
        self.reshape(gpu, size, change, Shape::Scale(Box::new(pass)))
    }

    /// How things moved on the canvas since the last call, if it was cropped, resized or
    /// mirrored, or if that was undone or done again.
    pub fn take_reshaped(&mut self) -> Option<Affine2> {
        self.reshaped.take()
    }

    fn reshape(
        &mut self,
        gpu: &GpuContext,
        size: CanvasSize,
        change: Affine2,
        shape: Shape,
    ) -> Result<(), PoolFull> {
        self.settle(gpu);
        if size == self.size && change == Affine2::IDENTITY {
            return Ok(());
        }
        self.end_warp();
        // None of these will be right any more.
        self.compositor.release_hidden(&[], &mut self.pool);
        let reshaped = Reshaped {
            before: self.size,
            after: size,
            change,
        };
        self.history.open(Before {
            stack: self.texts_before(),
            selection: Some(self.selection.clone()),
            reshaped: Some(reshaped),
            ..Default::default()
        });
        let layers = self.layers.tile_owners();
        let mut made = Made::new();
        // One after the other, as undo can move the old tiles of each to RAM.
        for layer in layers {
            if let Err(full) = self.reshape_layer(gpu, layer, size, &shape, &mut made) {
                self.history.take_back(gpu, &mut self.pool, &mut self.tiles);
                self.pool.ran_out = true;
                return Err(full);
            }
        }
        self.history.close(&mut self.pool);
        self.move_all_texts(self.size, change);
        self.remember_blurred();
        self.selection = match shape {
            Shape::Crop(origin) => {
                let old = self.selection.take();
                old.and_then(|old| old.cropped(origin, size)).map(Arc::new)
            }
            // Its edge would be neither sharp nor smooth.
            Shape::Scale(_) => None,
        };
        self.warp.forget(&mut self.pool);
        self.revision += 1;
        self.reshaped(gpu, size, change);
        Ok(())
    }

    /// Follow a new size, which the tiles have already.
    fn reshaped(&mut self, gpu: &GpuContext, size: CanvasSize, change: Affine2) {
        self.size = size;
        self.remove_strays();
        self.compositor.release_hidden(&[], &mut self.pool);
        self.visible.clear();
        if self.instances.size() < instances_size(size) {
            self.instances = create_instances(&gpu.device, size);
        }
        let before = self.reshaped.unwrap_or(Affine2::IDENTITY);
        self.reshaped = Some(change * before);
    }

    /// Everything is on the other side now. Returns how it got there.
    pub(super) fn mirrored(&mut self, vertical: bool) -> Affine2 {
        let size = Vec2::new(self.size.width as f32, self.size.height as f32);
        let (scale, offset) = if vertical {
            (Vec2::new(1.0, -1.0), Vec2::new(0.0, size.y))
        } else {
            (Vec2::new(-1.0, 1.0), Vec2::new(size.x, 0.0))
        };
        let change = Affine2::from_scale_angle_translation(scale, 0.0, offset);
        let before = self.reshaped.unwrap_or(Affine2::IDENTITY);
        self.reshaped = Some(change * before);
        change
    }

    /// What undo, or redo, does to the size of the canvas once the tiles and layers are back.
    pub(super) fn follow(&mut self, gpu: &GpuContext, step: Option<Reshaped>, redo: bool) {
        if let Some(step) = step {
            if redo {
                self.reshaped(gpu, step.after, step.change);
            } else {
                self.reshaped(gpu, step.before, step.change.inverse());
            }
        } else {
            self.remove_strays();
        }
    }

    /// Mirroring a canvas there and back can leave empty tiles that no step knows about. They
    /// must not outlive their layer either, as its number can be given to another one.
    fn remove_strays(&mut self) {
        let (cols, rows) = self.size.tile_counts();
        let outside = |tile: &TileId| tile.coord.x >= cols || tile.coord.y >= rows;
        let owners: HashSet<_> = self.layers.tile_owners().into_iter().collect();
        let lost = |tile: &TileId| outside(tile) || !owners.contains(&tile.layer);
        let tiles = self.tiles.iter().map(|(tile, _)| tile);
        for tile in tiles.filter(lost).collect::<Vec<_>>() {
            let slot = self.tiles.set(tile, None);
            slot.into_iter().for_each(|slot| self.pool.release(slot));
        }
    }

    fn reshape_layer(
        &mut self,
        gpu: &GpuContext,
        layer: LayerId,
        size: CanvasSize,
        shape: &Shape,
        made: &mut Made,
    ) -> Result<(), PoolFull> {
        let old: HashMap<_, _> = self
            .layer_tiles(layer)
            .into_iter()
            .map(|(tile, slot)| (tile.coord, slot))
            .collect();
        let mut new = HashMap::new();
        let mut work = Vec::new();
        for coord in size.tiles() {
            let sources: Vec<_> = sources_of(shape, coord, self.size, size)
                .filter_map(|from| Some((from, *old.get(&from)?)))
                .collect();
            if sources.is_empty() {
                continue;
            }
            let slot = if let Some(slot) = same_tile(shape, coord, &sources, self.size, size) {
                self.pool.share(slot)
            } else if let Some(&slot) = made.get(&(coord, sources.clone())) {
                self.pool.share(slot)
            } else {
                let Ok(slot) = self.history.alloc(gpu, &mut self.pool) else {
                    new.into_values().for_each(|slot| self.pool.release(slot));
                    return Err(PoolFull);
                };
                made.insert((coord, sources.clone()), slot);
                work.push(Work {
                    coord,
                    sources,
                    slot,
                });
                slot
            };
            new.insert(coord, slot);
        }
        match shape {
            Shape::Crop(origin) => copy(gpu, &self.pool, *origin, self.size, size, &work),
            Shape::Scale(pass) => pass.run(gpu, &self.pool, &work),
        }
        for coord in old.keys().filter(|coord| !new.contains_key(coord)) {
            let tile = TileId {
                layer,
                coord: *coord,
            };
            let slot = self.tiles.set(tile, None);
            self.history.add(tile, slot);
        }
        for (coord, slot) in new {
            if old.get(&coord) == Some(&slot) {
                self.pool.release(slot);
                continue;
            }
            let tile = TileId { layer, coord };
            let before = self.tiles.set(tile, Some(slot));
            self.history.add(tile, before);
        }
        let stale = work.iter().map(|work| work.slot);
        self.tiles.stale_mips.extend(stale);
        Ok(())
    }
}

/// One quad per tile, plus the paper.
fn instances_size(size: CanvasSize) -> u64 {
    let (cols, rows) = size.tile_counts();
    (cols as u64 * rows as u64 + 1) * size_of::<QuadInstance>() as u64
}

pub(super) fn create_instances(device: &Device, size: CanvasSize) -> Buffer {
    device.create_buffer(&BufferDescriptor {
        label: Some("tile quads"),
        size: instances_size(size),
        usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

/// The part of the old canvas that a tile shows after cropping. Empty if `min` is not below
/// `max`.
fn part_of(coord: TileCoord, origin: IVec2, before: CanvasSize, after: CanvasSize) -> [IVec2; 2] {
    let sides = |s: CanvasSize| IVec2::new(s.width as i32, s.height as i32);
    let start = IVec2::from(coord.origin().map(|v| v as i32));
    let end = (start + TILE).min(sides(after));
    let (min, max) = (start + origin, end + origin);
    [min.max(IVec2::ZERO), max.min(sides(before))]
}

fn sources_of(
    shape: &Shape,
    coord: TileCoord,
    before: CanvasSize,
    after: CanvasSize,
) -> impl Iterator<Item = TileCoord> {
    let (xs, ys) = match shape {
        Shape::Crop(origin) => {
            let [min, max] = part_of(coord, *origin, before, after);
            if min.cmplt(max).all() {
                let (first, last) = (min / TILE, (max - 1) / TILE);
                (
                    first.x as u32..=last.x as u32,
                    first.y as u32..=last.y as u32,
                )
            } else {
                #[expect(clippy::reversed_empty_ranges)]
                (1..=0, 1..=0)
            }
        }
        Shape::Scale(_) => (
            sources(coord.x, before.width, after.width),
            sources(coord.y, before.height, after.height),
        ),
    };
    ys.flat_map(move |y| xs.clone().map(move |x| TileCoord { x, y }))
}

/// The old tile, if cropping only gives it another place.
fn same_tile(
    shape: &Shape,
    coord: TileCoord,
    from: &[(TileCoord, TileSlot)],
    before: CanvasSize,
    after: CanvasSize,
) -> Option<TileSlot> {
    let (Shape::Crop(origin), [(_, slot)]) = (shape, from) else {
        return None;
    };
    let [min, max] = part_of(coord, *origin, before, after);
    // Next to an edge there may be something outside of the canvas.
    (min % TILE == IVec2::ZERO && max - min == IVec2::splat(TILE)).then_some(*slot)
}

/// Put cropped tiles together from parts of the old ones.
fn copy(
    gpu: &GpuContext,
    pool: &TilePool,
    origin: IVec2,
    before: CanvasSize,
    after: CanvasSize,
    work: &[Work],
) {
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    for work in work {
        let view = pool.level_view(work.slot, 0);
        begin_pass(
            &mut encoder,
            "new tile",
            &view,
            LoadOp::Clear(Color::TRANSPARENT),
        );
        let [min, max] = part_of(work.coord, origin, before, after);
        let start = IVec2::from(work.coord.origin().map(|v| v as i32)) + origin;
        for (coord, slot) in &work.sources {
            let tile = IVec2::from(coord.origin().map(|v| v as i32));
            let (min, max) = (min.max(tile), max.min(tile + TILE));
            let at = |info: TexelCopyTextureInfo<'_>, p: IVec2| Origin3d {
                x: p.x as u32,
                y: p.y as u32,
                z: info.origin.z,
            };
            let (mut from, mut to) = (pool.level_0(*slot), pool.level_0(work.slot));
            from.origin = at(from, min - tile);
            to.origin = at(to, min - start);
            let extent = (max - min).as_uvec2();
            encoder.copy_texture_to_texture(
                from,
                to,
                Extent3d {
                    width: extent.x,
                    height: extent.y,
                    depth_or_array_layers: 1,
                },
            );
        }
    }
    gpu.queue.submit([encoder.finish()]);
}
