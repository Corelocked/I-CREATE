use crate::tile_pool::TileSlot;
use core_engine::TileId;
use std::collections::{HashMap, HashSet};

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
}

impl LayerTiles {
    pub fn get(&self, id: TileId) -> Option<TileSlot> {
        self.map.get(&id).copied()
    }

    /// Returns the tile that was there before, which the caller now owns.
    pub fn set(&mut self, id: TileId, slot: Option<TileSlot>) -> Option<TileSlot> {
        self.changed.insert(id);
        match slot {
            Some(slot) => self.map.insert(id, slot),
            None => self.map.remove(&id),
        }
    }

    /// The pixels in `slot`, which `id` uses, are different now.
    pub fn repainted(&mut self, id: TileId, slot: TileSlot) {
        self.changed.insert(id);
        self.stale_mips.insert(slot);
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn iter(&self) -> impl Iterator<Item = (TileId, TileSlot)> + '_ {
        self.map.iter().map(|(&id, &slot)| (id, slot))
    }
}
