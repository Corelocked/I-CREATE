use crate::GpuContext;
use crate::history::{BATCH, mapped_tiles, read_out};
use crate::tile_pool::{TilePool, TileSlot};
use core_engine::{LayerStack, TileId};
use std::sync::mpsc::{Receiver, Sender, channel};
use wgpu::*;

const MAX_BATCHES: usize = 2;

/// All layers as they were at one moment, being read back from the GPU bit by bit while
/// drawing goes on.
pub struct Snapshot {
    pub layers: LayerStack,
    /// Shared with the canvas until they are read.
    waiting: Vec<(TileId, TileSlot)>,
    batches: Vec<Batch>,
    mapped: (Sender<Mapped>, Receiver<Mapped>),
    next_id: u64,
    failed: bool,
}

/// The id of a batch, and whether reading it worked.
type Mapped = (u64, bool);

struct Batch {
    id: u64,
    buffer: Buffer,
    tiles: Vec<TileId>,
}

impl Snapshot {
    pub(crate) fn new(
        layers: LayerStack,
        tiles: impl Iterator<Item = (TileId, TileSlot)>,
        pool: &mut TilePool,
    ) -> Self {
        let mut waiting: Vec<_> = tiles.map(|(id, slot)| (id, pool.share(slot))).collect();
        // Taken from the back, so this makes for files in layer order.
        waiting.sort_unstable_by_key(|(id, _)| std::cmp::Reverse(*id));
        Self {
            layers,
            waiting,
            batches: Vec::new(),
            mapped: channel(),
            next_id: 0,
            failed: false,
        }
    }

    pub fn tiles_left(&self) -> usize {
        self.waiting.len() + self.batches.iter().map(|b| b.tiles.len()).sum::<usize>()
    }

    /// Some tiles could not be read, for example because the GPU was reset.
    pub fn has_failed(&self) -> bool {
        self.failed
    }

    /// Returns the tiles that have arrived since the last call.
    pub(crate) fn read(
        &mut self,
        gpu: &GpuContext,
        pool: &mut TilePool,
        wait: bool,
    ) -> Vec<(TileId, Vec<u8>)> {
        while self.batches.len() < MAX_BATCHES && !self.waiting.is_empty() {
            let batch = self
                .waiting
                .split_off(self.waiting.len().saturating_sub(BATCH));
            let buffer = read_out(batch.iter().rev().map(|(_, slot)| *slot), gpu, pool);
            // Whatever overwrites these tiles next comes after the copy just submitted.
            batch.iter().for_each(|(_, slot)| pool.release(*slot));
            self.next_id += 1;
            let (id, mapped) = (self.next_id, self.mapped.0.clone());
            buffer.slice(..).map_async(MapMode::Read, move |result| {
                if let Err(e) = &result {
                    log::error!("reading back tiles failed: {e}");
                }
                // The receiver is gone if nobody wants the snapshot any more.
                let _ = mapped.send((id, result.is_ok()));
            });
            self.batches.push(Batch {
                id,
                buffer,
                tiles: batch.iter().rev().map(|(id, _)| *id).collect(),
            });
        }
        if wait {
            gpu.wait_idle();
        } else if let Err(e) = gpu.device.poll(PollType::Poll) {
            log::warn!("polling the GPU failed: {e}");
        }
        let mut arrived = Vec::new();
        while let Ok((id, ok)) = self.mapped.1.try_recv() {
            if let Some(index) = self.batches.iter().position(|b| b.id == id) {
                let batch = self.batches.remove(index);
                if ok {
                    arrived.extend(batch.tiles.into_iter().zip(mapped_tiles(&batch.buffer)));
                }
                self.failed |= !ok;
            }
        }
        arrived
    }

    pub(crate) fn release(self, pool: &mut TilePool) {
        for (_, slot) in self.waiting {
            pool.release(slot);
        }
    }
}
