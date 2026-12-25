use crate::tile_pool::TileSlot;
use brush_engine::Paint;
use core_engine::{LayerId, TileId, brightness};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};

/// Shared by all canvases, so that no two of them ever have the same version of a layer.
static VERSIONS: AtomicU64 = AtomicU64::new(1);

/// What is painted on: a layer, or a mask.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Target {
    /// Whose tiles these are.
    pub id: LayerId,
    pub lock_alpha: bool,
    pub is_mask: bool,
}

impl Target {
    /// White paint on a mask lets everything show again, which is just what erasing does.
    pub fn erases(&self, paint: &Paint) -> bool {
        paint.erase || (self.is_mask && brightness(paint.color) > 0.998)
    }

    /// The colour to paint with, and how opaque it is. On a mask, only how dark it is matters.
    pub fn color(&self, paint: &Paint) -> ([f32; 3], f32) {
        if self.is_mask {
            ([0.0; 3], 1.0 - brightness(paint.color))
        } else {
            (paint.color, 1.0)
        }
    }
}

/// The pixels of all layers, and what has to be refreshed because of changes to them.
///
/// Tiles in here are never modified, except by the stroke that created them. That is what
/// allows undo steps and duplicated layers to share them.
#[derive(Default)]
pub struct LayerTiles {
    map: HashMap<TileId, TileSlot>,
    /// Not yet seen by the compositor.
    pub changed: HashSet<TileId>,
    /// Refreshed when next seen from a distance.
    pub stale_mips: HashSet<TileSlot>,
    versions: HashMap<LayerId, u64>,
}

impl LayerTiles {
    pub fn get(&self, id: TileId) -> Option<TileSlot> {
        self.map.get(&id).copied()
    }

    /// Returns the tile that was there before, which the caller now owns.
    pub fn set(&mut self, id: TileId, slot: Option<TileSlot>) -> Option<TileSlot> {
        self.touch(id);
        match slot {
            Some(slot) => self.map.insert(id, slot),
            None => self.map.remove(&id),
        }
    }

    /// The pixels in `slot`, which `id` uses, are different now.
    pub fn repainted(&mut self, id: TileId, slot: TileSlot) {
        self.touch(id);
        self.stale_mips.insert(slot);
    }

    fn touch(&mut self, id: TileId) {
        self.changed.insert(id);
        let version = VERSIONS.fetch_add(1, Ordering::Relaxed);
        self.versions.insert(id.layer, version);
    }

    /// Changes whenever the pixels of the layer do. 0 if it never had any.
    pub fn version(&self, layer: LayerId) -> u64 {
        self.versions.get(&layer).copied().unwrap_or(0)
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn iter(&self) -> impl Iterator<Item = (TileId, TileSlot)> + '_ {
        self.map.iter().map(|(&id, &slot)| (id, slot))
    }
}
