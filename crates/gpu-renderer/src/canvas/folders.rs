//! What can be done with a whole folder, beyond what [`LayerStack`] does on its own.

use super::GpuCanvas;
use crate::GpuContext;
use crate::tile_pool::PoolFull;
use crate::transform::LiftError;
use core_engine::{LayerId, LayerStack, Spot};
use glam::Vec2;

/// Tiles that can be picked up at once with a folder, together with the empty room between
/// them. 256 MB, all of which have to be read back to find the paint.
const MOST_LIFTED: usize = 1024;

impl GpuCanvas {
    /// Add an empty folder above the active layer. `None` if there are too many layers, or too
    /// many folders inside of each other.
    pub fn add_folder(&mut self, gpu: &GpuContext) -> Option<LayerId> {
        self.settle(gpu);
        let id = self.edit_layers(gpu, LayerStack::add_folder);
        self.commit_edit();
        id
    }

    /// Show in the panel what is in a folder, or not. Not an undo step.
    pub fn open_folder(&mut self, id: LayerId, open: bool) {
        self.revision += 1;
        self.layers.open_folder(id, open);
    }

    /// Put a layer somewhere else, with everything in it. Returns false if it cannot go there.
    pub fn move_layer(&mut self, gpu: &GpuContext, id: LayerId, spot: Spot) -> bool {
        self.settle(gpu);
        if !self.layers.can_move(id, spot) {
            return false;
        }
        self.edit_layers(gpu, |layers| layers.move_to(id, spot));
        self.commit_edit();
        true
    }

    /// Turn a folder into a layer that shows what could be seen in it. Its own settings and its
    /// mask stay as they are.
    pub(super) fn merge_folder(&mut self, gpu: &GpuContext, id: LayerId) -> Result<(), PoolFull> {
        let own_mask = self.layers.get(id).and_then(|l| l.mask).map(|m| m.id);
        let mut owners = self.layers.tile_owners_of(id);
        owners.retain(|owner| Some(*owner) != own_mask);
        let inside = self
            .tiles
            .iter()
            .filter(|(tile, _)| owners.contains(&tile.layer));
        let mut coords: Vec<_> = inside.map(|(tile, _)| tile.coord).collect();
        coords.sort_unstable();
        coords.dedup();
        self.make_room(coords.len());
        let flat = self.compositor.flatten_folder(
            gpu,
            &mut self.pool,
            &mut self.history,
            &self.tiles,
            (&self.layers, id),
            &coords,
        )?;
        let before = self.layers.clone();
        let mut replaced = self.take_all_tiles(&owners);
        self.layers.flatten_folder(id);
        self.put_tiles(id, flat, &mut replaced);
        self.record(replaced, Some(before));
        Ok(())
    }

    /// Pick up the active layer with all that belongs to it.
    pub(super) fn lift_all(&mut self, gpu: &GpuContext) -> Result<[Vec2; 2], LiftError> {
        let active = self.layers.active();
        let owners = self.layers.tile_owners_of(active.id);
        // Not more than half of what the device has for everything else.
        let most = (self.pool.in_use() + self.pool.available()) / 2;
        if active.is_folder() && self.tiles_to_lift(&owners) > most.min(MOST_LIFTED) {
            return Err(LiftError::TooLarge);
        }
        // The masks last, as they are only moved along with paint.
        let is_paint = |id: &LayerId| self.layers.get(*id).is_some();
        let (paint, masks): (Vec<_>, Vec<_>) = owners.into_iter().partition(is_paint);
        let mut bounds: Option<[Vec2; 2]> = None;
        for (layers, is_paint) in [(paint, true), (masks, false)] {
            if !is_paint && bounds.is_none() {
                break;
            }
            for layer in layers {
                let is_first = !self.transform.is_moving();
                let mut pass = self.transform.another();
                let lifted = pass.lift(
                    gpu,
                    self.size,
                    layer,
                    self.selection.clone(),
                    &mut self.masks,
                    &self.pool,
                    &self.tiles,
                );
                let [min, max] = match lifted {
                    Ok(bounds) => bounds,
                    Err(LiftError::Empty) => continue,
                    Err(e) => return Err(e),
                };
                if !is_paint {
                    pass.go_on_beyond(self.size);
                } else {
                    let [lo, hi] = bounds.unwrap_or([min, max]);
                    bounds = Some([lo.min(min), hi.max(max)]);
                }
                if is_first {
                    self.transform = pass;
                } else {
                    self.followers.push(pass);
                }
            }
        }
        let bounds = bounds.ok_or(LiftError::Empty)?;
        self.movers().for_each(|pass| pass.belong_to(bounds));
        Ok(bounds)
    }

    /// Give up what was lifted, before anything was moved.
    pub(super) fn put_back(&mut self) {
        self.transform
            .finish(false, &mut self.pool, &mut self.tiles);
        self.followers.clear();
    }

    /// The room that all of these take when they are lifted.
    fn tiles_to_lift(&self, layers: &[LayerId]) -> usize {
        let selected = |coord| {
            let selection = self.selection.as_ref();
            selection.is_none_or(|s| s.coverage(coord).is_some())
        };
        let room = |&layer: &LayerId| {
            let tiles = self.layer_tiles(layer);
            let coords = tiles.iter().map(|(tile, _)| tile.coord);
            let mut around: Option<[u32; 4]> = None;
            for c in coords.filter(|&coord| selected(coord)) {
                let [x, y, right, bottom] = around.unwrap_or([c.x, c.y, c.x, c.y]);
                around = Some([x.min(c.x), y.min(c.y), right.max(c.x), bottom.max(c.y)]);
            }
            around.map_or(0, |[x, y, right, bottom]| {
                (right - x + 1) as usize * (bottom - y + 1) as usize
            })
        };
        layers.iter().map(room).sum()
    }
}
