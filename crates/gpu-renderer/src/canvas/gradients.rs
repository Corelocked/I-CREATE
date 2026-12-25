//! Filling a layer or a mask with a gradient that can still be changed.

use super::GpuCanvas;
use crate::GpuContext;
use crate::gradient::GradientError;
use core_engine::{Gradient, TileId};

impl GpuCanvas {
    /// Get ready to put a gradient on what is painted on, as far as it is selected. It stays as
    /// it is until [`set_gradient`](Self::set_gradient).
    pub fn begin_gradient(&mut self, gpu: &GpuContext) -> Result<(), GradientError> {
        self.settle(gpu);
        // Holds on to memory that may be needed now.
        self.end_warp();
        let target = self.target().ok_or(GradientError::Nowhere)?;
        let selection = self.selection.clone();
        let region = selection.as_deref();
        let sources: Vec<_> = self
            .size
            .tiles()
            .filter(|&coord| region.is_none_or(|r| r.coverage(coord).is_some()))
            .map(|coord| {
                let layer = target.id;
                (coord, self.tiles.get(TileId { layer, coord }))
            })
            .filter(|(_, slot)| slot.is_some() || !target.lock_alpha)
            .collect();
        if sources.is_empty() {
            return Err(GradientError::Nowhere);
        }
        self.free(gpu, sources.len())?;
        let (masks, pool) = (&mut self.masks, &mut self.pool);
        self.gradient
            .begin(gpu, target, selection.as_ref(), sources, masks, pool);
        // Looking at all of the canvas has to stay possible until it is decided.
        let filled = self.gradient.filled(&self.tiles);
        let unseen = self
            .compositor
            .tiles_missing(gpu, &self.layers, &filled, self.size);
        let room = self.free(gpu, unseen);
        if room.is_err() {
            self.end_gradient(gpu, false);
        }
        room
    }

    /// Forgets old steps if it has to.
    fn free(&mut self, gpu: &GpuContext, needed: usize) -> Result<(), GradientError> {
        while self.pool.available() < needed {
            if !self.history.evict(gpu, &mut self.pool) {
                return Err(GradientError::PoolFull);
            }
        }
        Ok(())
    }

    pub fn is_filling(&self) -> bool {
        self.gradient.is_active()
    }

    /// What the gradient is like now.
    pub fn set_gradient(&mut self, gradient: Gradient) {
        self.gradient.set(gradient);
    }

    /// Keep the gradient, or go back to what was there before.
    pub fn end_gradient(&mut self, gpu: &GpuContext, keep: bool) {
        let (pool, tiles) = (&mut self.pool, &mut self.tiles);
        let replaced = self.gradient.finish(gpu, keep, pool, tiles);
        if !replaced.is_empty() {
            self.record(replaced, None);
        }
    }
}
