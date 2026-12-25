//! Masks of layers. Everything that paints on them is the same as for layers.

use super::GpuCanvas;
use crate::GpuContext;
use crate::layer_tiles::Target;
use crate::tile_pool::{PoolFull, TILE_BYTES, TileSlot};
use brush_engine::{Effects, Paint};
use core_engine::{Coverage, LayerId, Selection, TileCoord, TileId};
use std::sync::Arc;

/// Hides everything.
const BLACK: Paint = Paint {
    color: [0.0; 3],
    opacity: 1.0,
    erase: false,
    tip: None,
    grain: None,
    sheet: None,
    effects: Effects::NONE,
};

impl GpuCanvas {
    /// Make a layer active, and paint on its mask from now on. Not an undo step.
    pub fn select_mask(&mut self, gpu: &GpuContext, id: LayerId) -> bool {
        self.finish(gpu);
        self.revision += 1;
        self.layers.select_mask(id)
    }

    /// Give a layer a mask to paint on. It shows everything, or only what is selected. Returns
    /// false if there is one already.
    pub fn add_mask(&mut self, gpu: &GpuContext, id: LayerId) -> Result<bool, PoolFull> {
        self.settle(gpu);
        let before = self.layers.clone();
        let Some(mask) = self.layers.add_mask(id) else {
            return Ok(false);
        };
        if let Some(selection) = self.selection.clone()
            && let Err(full) = self.hide_outside(gpu, mask, &selection)
        {
            for (_, slot) in self.take_layer_tiles(mask) {
                slot.into_iter().for_each(|slot| self.pool.release(slot));
            }
            self.layers = before;
            return Err(full);
        }
        let tiles = self.layer_tiles(mask).into_iter();
        let added = tiles.map(|(tile, _)| (tile, None)).collect();
        self.record(added, Some(before));
        Ok(true)
    }

    fn hide_outside(
        &mut self,
        gpu: &GpuContext,
        mask: LayerId,
        selection: &Selection,
    ) -> Result<(), PoolFull> {
        let Some(outside) = selection.inverted() else {
            return Ok(());
        };
        let is_full = |coord| outside.coverage(coord) == Some(&Coverage::Full);
        let full: Vec<_> = self.size.tiles().filter(|&coord| is_full(coord)).collect();
        if !full.is_empty() {
            let black = self.black_tile(gpu)?;
            for coord in full {
                self.pool.share(black);
                self.tiles.set(TileId { layer: mask, coord }, Some(black));
            }
            self.pool.release(black);
        }
        let edge = outside.clone().within(|coord| !is_full(coord));
        if let Some(edge) = edge {
            let target = Target {
                id: mask,
                lock_alpha: false,
                is_mask: true,
            };
            // There was nothing before.
            self.fill_layer(gpu, &BLACK, target, &Arc::new(edge))?;
        }
        Ok(())
    }

    /// A tile that hides everything. The caller owns it.
    fn black_tile(&mut self, gpu: &GpuContext) -> Result<TileSlot, PoolFull> {
        self.make_room(1);
        let slot = self.history.alloc(gpu, &mut self.pool)?;
        let black = [0, 0, 0, 255].repeat(TILE_BYTES / 4);
        self.pool.write(&gpu.queue, slot, &black);
        self.tiles.stale_mips.insert(slot);
        Ok(slot)
    }

    /// Show what the mask of a layer hides, and hide what it shows.
    pub fn invert_mask(&mut self, gpu: &GpuContext, id: LayerId) -> Result<bool, PoolFull> {
        self.settle(gpu);
        let Some(mask) = self.layers.get(id).and_then(|l| l.mask) else {
            return Ok(false);
        };
        let old = self.layer_tiles(mask.id);
        let black = self.black_tile(gpu)?;
        self.make_room(old.len());
        // Black without what the mask covers is just the opposite of it.
        let work: Vec<_> = old
            .iter()
            .map(|(t, slot)| (t.coord, black, *slot))
            .collect();
        let (pool, history) = (&mut self.pool, &mut self.history);
        let mut new = match self.compositor.apply_masks(gpu, pool, history, &work) {
            Ok(new) => new,
            Err(full) => {
                self.pool.release(black);
                return Err(full);
            }
        };
        let was_empty = |coord: &TileCoord| !old.iter().any(|(tile, _)| tile.coord == *coord);
        for coord in self.size.tiles().filter(was_empty) {
            new.push((coord, self.pool.share(black)));
        }
        self.pool.release(black);
        let mut replaced = self.take_layer_tiles(mask.id);
        self.put_tiles(mask.id, new, &mut replaced);
        self.record(replaced, None);
        Ok(true)
    }

    /// Erase what the mask of a layer hides, and remove the mask. Not for folders, as they have
    /// no paint.
    pub fn apply_mask(&mut self, gpu: &GpuContext, id: LayerId) -> Result<bool, PoolFull> {
        self.settle(gpu);
        let layer = self.layers.get(id).filter(|l| !l.is_folder());
        let Some(mask) = layer.and_then(|l| l.mask) else {
            return Ok(false);
        };
        let find = |layer, coord| self.tiles.get(TileId { layer, coord });
        let work: Vec<_> = self
            .layer_tiles(id)
            .into_iter()
            .filter_map(|(tile, slot)| Some((tile.coord, slot, find(mask.id, tile.coord)?)))
            .collect();
        self.make_room(work.len());
        let (pool, history) = (&mut self.pool, &mut self.history);
        let new = self.compositor.apply_masks(gpu, pool, history, &work)?;
        let before = self.layers.clone();
        let mut replaced = self.take_layer_tiles(mask.id);
        for (coord, slot) in new {
            let tile = TileId { layer: id, coord };
            replaced.push((tile, self.tiles.set(tile, Some(slot))));
            self.tiles.stale_mips.insert(slot);
        }
        self.layers.remove_mask(id);
        self.record(replaced, Some(before));
        Ok(true)
    }

    /// Everything shows again.
    pub fn remove_mask(&mut self, gpu: &GpuContext, id: LayerId) -> bool {
        self.settle(gpu);
        let before = self.layers.clone();
        let Some(mask) = self.layers.remove_mask(id) else {
            return false;
        };
        let removed = self.take_layer_tiles(mask);
        self.record(removed, Some(before));
        true
    }
}
