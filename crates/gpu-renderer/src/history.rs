use crate::layer_tiles::LayerTiles;
use crate::tile_pool::{PoolFull, TILE_BYTES, TilePool, TileSlot};
use crate::{GpuContext, MemoryUse};
use core_engine::{CanvasSize, LayerId, LayerStack, Selection, TileId};
use glam::Affine2;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use wgpu::*;

/// Tiles moved to RAM per batch, which bounds the readback buffer to 4 MB.
pub const BATCH: usize = 16;
/// Tiles on their way back to the GPU at once. They pile up in memory until they are submitted.
const UPLOADS: usize = 64;
/// Steps that only change layer settings take next to no memory, so they need a limit too.
const MAX_STEPS: usize = 1000;

/// Undo and redo as swaps of whole tiles and of the layer stack.
///
/// Recent steps keep their tiles on the GPU. Older ones are read back in the background and
/// compressed in RAM, and the oldest are forgotten once that budget is used up too.
pub struct History {
    undo: VecDeque<Step>,
    redo: Vec<Step>,
    /// The step that is being made, undone or done again right now. Such steps can be larger
    /// than what fits on the GPU, so their tiles may be moved to RAM like all others.
    open: Option<Step>,
    next_id: u64,
    max_gpu_tiles: usize,
    max_ram_bytes: usize,
    /// Tiles on their way to RAM.
    moving: HashSet<TileSlot>,
    batches: Vec<Batch>,
    mapped: (Sender<u64>, Receiver<u64>),
    compressor: Sender<(TileKey, Vec<u8>)>,
    compressed: Receiver<(TileKey, Arc<[u8]>)>,
}

/// The whole canvas got another size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reshaped {
    pub before: CanvasSize,
    pub after: CanvasSize,
    /// From where something was before to where it is after.
    pub change: Affine2,
}

/// What a step changes besides tiles, as it was before.
#[derive(Default)]
pub struct Before {
    pub stack: Option<LayerStack>,
    pub selection: Option<Option<Arc<Selection>>>,
    /// The whole canvas was mirrored, upside down if true. Takes no tiles, as doing it again is
    /// the way back. Whoever undoes the step has to do that.
    pub flip: Option<bool>,
    /// Whoever undoes the step has to change the size.
    pub reshaped: Option<Reshaped>,
}

struct Step {
    id: u64,
    tiles: Vec<(TileId, Saved)>,
    /// The other version of these, if the step changes them.
    before: Before,
}

/// The other version of a tile: before the step for undo, after it for redo.
enum Saved {
    Empty,
    Gpu(TileSlot),
    /// Compressed. Tiles that shared a slot share this as well.
    Ram(Arc<[u8]>),
}

/// Tiles that were brought back from RAM, by where their data was. Keeping that is what makes
/// sure that nothing else gets there in the meantime.
type Restored = HashMap<*const u8, (Arc<[u8]>, TileSlot)>;

#[derive(Clone, Copy)]
struct TileKey {
    step: u64,
    tile: TileId,
    slot: TileSlot,
}

struct Batch {
    id: u64,
    buffer: Buffer,
    tiles: Vec<TileKey>,
}

impl History {
    pub fn new(max_gpu_tiles: usize, max_ram_bytes: usize) -> Self {
        let (compressor, jobs) = channel::<(TileKey, Vec<u8>)>();
        let (results, compressed) = channel();
        // Ends when `compressor` is dropped.
        std::thread::Builder::new()
            .name("undo compression".into())
            .spawn(move || {
                for (key, pixels) in jobs {
                    if results.send((key, compress(&pixels))).is_err() {
                        break;
                    }
                }
            })
            .expect("could not start the undo thread");
        Self {
            undo: VecDeque::new(),
            redo: Vec::new(),
            open: None,
            next_id: 0,
            max_gpu_tiles,
            max_ram_bytes,
            moving: HashSet::new(),
            batches: Vec::new(),
            mapped: channel(),
            compressor,
            compressed,
        }
    }

    /// Record a step that has just been done, given what it replaced.
    pub fn push(
        &mut self,
        tiles: Vec<(TileId, Option<TileSlot>)>,
        before: Before,
        pool: &mut TilePool,
    ) {
        self.open(before);
        for (tile, slot) in tiles {
            self.add(tile, slot);
        }
        self.close(pool);
    }

    /// Start recording a step bit by bit. What it replaces can be moved to RAM at once.
    pub fn open(&mut self, before: Before) {
        debug_assert!(self.open.is_none());
        let id = self.new_id();
        self.open = Some(Step {
            id,
            tiles: Vec::new(),
            before,
        });
    }

    /// What a tile held before the open step changed it.
    pub fn add(&mut self, tile: TileId, old: Option<TileSlot>) {
        let step = self.open.as_mut().expect("open() comes first");
        let saved = old.map_or(Saved::Empty, Saved::Gpu);
        step.tiles.push((tile, saved));
    }

    /// The open step is complete.
    pub fn close(&mut self, pool: &mut TilePool) {
        let step = self.open.take().expect("open() comes first");
        for step in self.redo.drain(..) {
            forget(step, pool);
        }
        self.undo.push_back(step);
        if self.undo.len() > MAX_STEPS {
            forget(self.undo.pop_front().unwrap(), pool);
        }
    }

    /// Which step undo would take back. Every step has a number of its own, also after redo.
    pub fn last(&self) -> Option<u64> {
        self.undo.back().map(|step| step.id)
    }

    /// Whether this step can still be undone, and none since then replaced paint of the layer.
    pub fn is_latest_for(&self, id: u64, layer: LayerId) -> bool {
        let touches = |step: &Step| step.tiles.iter().any(|(tile, _)| tile.layer == layer);
        let mut since = self.undo.iter().rev().take_while(|step| step.id != id);
        !since.any(touches) && self.undo.iter().any(|step| step.id == id)
    }

    /// Let a step do something else as well, given what that replaced. It has to be the
    /// [latest](Self::is_latest_for) for these tiles.
    pub fn amend(&mut self, id: u64, tiles: Vec<(TileId, Option<TileSlot>)>, pool: &mut TilePool) {
        let Some(step) = self.undo.iter_mut().rev().find(|step| step.id == id) else {
            debug_assert!(false, "there is no step");
            return;
        };
        let known: HashSet<_> = step.tiles.iter().map(|(tile, _)| *tile).collect();
        for (tile, old) in tiles {
            if known.contains(&tile) {
                // Only the step itself ever made this one.
                old.into_iter().for_each(|slot| pool.release(slot));
            } else {
                step.tiles
                    .push((tile, old.map_or(Saved::Empty, Saved::Gpu)));
            }
        }
    }

    /// Give the open step up, and put everything back that it replaced. This cannot run out of
    /// memory, as it takes no more than there was before.
    pub fn take_back(&mut self, gpu: &GpuContext, pool: &mut TilePool, tiles: &mut LayerTiles) {
        let step = self.open.as_ref().expect("open() comes first");
        let ids: Vec<_> = step.tiles.iter().map(|(tile, _)| *tile).collect();
        for id in &ids {
            if let Some(new) = tiles.set(*id, None) {
                pool.release(new);
            }
        }
        let mut restored = Restored::new();
        for (index, id) in ids.iter().enumerate() {
            if self
                .exchange(index, gpu, pool, tiles, &mut restored)
                .is_err()
            {
                log::error!("{id:?} could not be restored");
            }
        }
        // Holds nothing any more.
        self.open = None;
    }

    /// Take a tile from the pool, moving undo steps to RAM if it is full.
    pub fn alloc(&mut self, gpu: &GpuContext, pool: &mut TilePool) -> Result<TileSlot, PoolFull> {
        while pool.available() == 0 && self.evict(gpu, pool) {}
        pool.alloc(&gpu.device)
    }

    fn new_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    /// Whether the next undo, or redo, has to mirror the canvas, and which way.
    pub fn next_flip(&self, redo: bool) -> Option<bool> {
        let step = if redo {
            self.redo.last()
        } else {
            self.undo.back()
        };
        step?.before.flip
    }

    /// How the size of the canvas changes with the step that the next undo, or redo, is about.
    pub fn next_reshaped(&self, redo: bool) -> Option<Reshaped> {
        let step = if redo {
            self.redo.last()
        } else {
            self.undo.back()
        };
        step?.before.reshaped
    }

    /// How many tiles the next undo, or redo, has to bring back to the GPU.
    pub fn tiles_needed(&self, redo: bool) -> usize {
        let step = if redo {
            self.redo.last()
        } else {
            self.undo.back()
        };
        let tiles = step.into_iter().flat_map(|step| &step.tiles);
        tiles
            .filter(|(_, saved)| matches!(saved, Saved::Ram(_)))
            .count()
    }

    /// Returns false, having changed nothing, if there is no step or no memory for it.
    pub fn undo(
        &mut self,
        gpu: &GpuContext,
        pool: &mut TilePool,
        tiles: &mut LayerTiles,
        stack: &mut LayerStack,
        selection: &mut Option<Arc<Selection>>,
    ) -> bool {
        let Some(step) = self.undo.pop_back() else {
            return false;
        };
        let (step, done) = self.swap(step, gpu, pool, tiles, stack, selection);
        if done {
            self.redo.push(step);
        } else {
            self.undo.push_back(step);
        }
        done
    }

    /// Like [`undo`](Self::undo).
    pub fn redo(
        &mut self,
        gpu: &GpuContext,
        pool: &mut TilePool,
        tiles: &mut LayerTiles,
        stack: &mut LayerStack,
        selection: &mut Option<Arc<Selection>>,
    ) -> bool {
        let Some(step) = self.redo.pop() else {
            return false;
        };
        let (step, done) = self.swap(step, gpu, pool, tiles, stack, selection);
        if done {
            self.undo.push_back(step);
        } else {
            self.redo.push(step);
        }
        done
    }

    /// Exchange what the step holds with what the canvas shows. Returns it as it was, and false,
    /// if there is no memory for that.
    fn swap(
        &mut self,
        step: Step,
        gpu: &GpuContext,
        pool: &mut TilePool,
        tiles: &mut LayerTiles,
        stack: &mut LayerStack,
        selection: &mut Option<Arc<Selection>>,
    ) -> (Step, bool) {
        let count = step.tiles.len();
        self.open = Some(step);
        // One after the other, as there may not be room for both versions of the whole canvas.
        let mut restored = Restored::new();
        let failed = (0..count).find(|&index| {
            let done = self.exchange(index, gpu, pool, tiles, &mut restored);
            done.is_err()
        });
        if let Some(failed) = failed {
            log::error!("out of tile memory, {count} tiles cannot be exchanged");
            let mut restored = Restored::new();
            // Each of these has room, because it had on the way here.
            for index in (0..failed).rev() {
                if self
                    .exchange(index, gpu, pool, tiles, &mut restored)
                    .is_err()
                {
                    log::error!("a tile could not be put back");
                }
            }
        }
        let mut step = self.open.take().expect("it was put there above");
        // The saved tiles are different ones now, so results still on their way are stale.
        step.id = self.new_id();
        if failed.is_some() {
            return (step, false);
        }
        if let Some(other) = &mut step.before.stack {
            std::mem::swap(other, stack);
        }
        if let Some(other) = &mut step.before.selection {
            std::mem::swap(other, selection);
        }
        (step, true)
    }

    /// Exchange a single tile of the open step.
    fn exchange(
        &mut self,
        index: usize,
        gpu: &GpuContext,
        pool: &mut TilePool,
        tiles: &mut LayerTiles,
        restored: &mut Restored,
    ) -> Result<(), PoolFull> {
        let (tile, saved) = &self.open.as_ref().expect("a step is open").tiles[index];
        let tile = *tile;
        let incoming = match saved {
            Saved::Empty => None,
            Saved::Gpu(slot) => Some(*slot),
            Saved::Ram(data) => {
                let data = data.clone();
                let slot = match restored.get(&data.as_ptr()) {
                    Some((_, slot)) => pool.share(*slot),
                    None => {
                        let slot = self.alloc(gpu, pool)?;
                        pool.write(&gpu.queue, slot, &decompress(&data));
                        tiles.stale_mips.insert(slot);
                        restored.insert(data.as_ptr(), (data, slot));
                        if restored.len().is_multiple_of(UPLOADS) {
                            gpu.queue.submit([]);
                            gpu.wait_idle();
                        }
                        slot
                    }
                };
                Some(slot)
            }
        };
        let outgoing = tiles.set(tile, incoming);
        let step = self.open.as_mut().expect("a step is open");
        step.tiles[index].1 = outgoing.map_or(Saved::Empty, Saved::Gpu);
        Ok(())
    }

    /// Steps in the order they should be moved out: furthest from the present first.
    fn oldest_first(&self) -> impl Iterator<Item = &Step> {
        self.undo.iter().chain(&self.redo).chain(&self.open)
    }

    fn all_tiles_mut(&mut self) -> impl Iterator<Item = &mut Saved> {
        let steps = self.undo.iter_mut().chain(&mut self.redo);
        let steps = steps.chain(&mut self.open);
        steps.flat_map(|step| step.tiles.iter_mut().map(|(_, saved)| saved))
    }

    fn gpu_tiles(&self) -> impl Iterator<Item = TileKey> + '_ {
        self.oldest_first().flat_map(|step| {
            step.tiles.iter().filter_map(|(tile, saved)| match saved {
                Saved::Gpu(slot) => Some(TileKey {
                    step: step.id,
                    tile: *tile,
                    slot: *slot,
                }),
                _ => None,
            })
        })
    }

    /// Returns whether there is still work on its way.
    pub fn maintain(&mut self, gpu: &GpuContext, pool: &mut TilePool) -> bool {
        let on_gpu = self.gpu_tiles().count();
        let staying = on_gpu.saturating_sub(self.moving.len());
        let excess = staying.saturating_sub(self.max_gpu_tiles);
        if excess > 0 && self.batches.len() < 2 {
            let mut seen = HashSet::new();
            let batch: Vec<_> = self
                .gpu_tiles()
                .filter(|key| !self.moving.contains(&key.slot) && seen.insert(key.slot))
                .take(excess.min(BATCH))
                .collect();
            // All that is left may share its slots with what is on its way already.
            if !batch.is_empty() {
                self.start_batch(batch, gpu, pool);
            }
        }
        if !self.batches.is_empty()
            && let Err(e) = gpu.device.poll(PollType::Poll)
        {
            log::warn!("polling the GPU failed: {e}");
        }
        while let Ok(id) = self.mapped.1.try_recv() {
            self.finish_batch(id);
        }
        while let Ok((key, data)) = self.compressed.try_recv() {
            self.moving.remove(&key.slot);
            self.store(key, data, pool);
        }
        self.trim_ram(pool);
        !self.moving.is_empty()
    }

    fn start_batch(&mut self, tiles: Vec<TileKey>, gpu: &GpuContext, pool: &TilePool) {
        let buffer = read_out(tiles.iter().map(|key| key.slot), gpu, pool);
        self.moving.extend(tiles.iter().map(|key| key.slot));
        let id = self.new_id();
        let mapped = self.mapped.0.clone();
        buffer.slice(..).map_async(MapMode::Read, move |result| {
            match result {
                // The receiver is only gone when the whole canvas is.
                Ok(()) => drop(mapped.send(id)),
                Err(e) => log::error!("undo readback failed: {e}"),
            }
        });
        self.batches.push(Batch { id, buffer, tiles });
    }

    fn finish_batch(&mut self, id: u64) {
        let Some(index) = self.batches.iter().position(|b| b.id == id) else {
            return;
        };
        let batch = self.batches.swap_remove(index);
        for (key, pixels) in batch.tiles.iter().zip(mapped_tiles(&batch.buffer)) {
            if self.compressor.send((*key, pixels)).is_err() {
                log::error!("the undo thread is gone");
            }
        }
    }

    /// Replace a saved GPU tile by its compressed copy, unless it was used in the meantime.
    fn store(&mut self, key: TileKey, data: Arc<[u8]>, pool: &mut TilePool) {
        let same = |other: TileKey| {
            other.step == key.step && other.tile == key.tile && other.slot == key.slot
        };
        if self.gpu_tiles().any(same) {
            self.replace(key.slot, &data, pool);
        }
    }

    /// Use the compressed copy of a slot wherever undo has it. Doing that for all at once is
    /// what frees the slot, and what remembers that they are the same.
    fn replace(&mut self, slot: TileSlot, data: &Arc<[u8]>, pool: &mut TilePool) {
        for saved in self.all_tiles_mut() {
            if matches!(saved, Saved::Gpu(own) if *own == slot) {
                *saved = Saved::Ram(data.clone());
                pool.release(slot);
            }
        }
    }

    /// Move some GPU tiles to RAM right now, waiting for the GPU. Returns false if that would
    /// free nothing, because undo holds none, or only such that are in use elsewhere.
    pub fn evict(&mut self, gpu: &GpuContext, pool: &mut TilePool) -> bool {
        let mut uses: HashMap<TileSlot, u32> = HashMap::new();
        for key in self.gpu_tiles() {
            *uses.entry(key.slot).or_default() += 1;
        }
        let mut batch: Vec<TileSlot> = Vec::new();
        for TileKey { slot, .. } in self.gpu_tiles() {
            if batch.len() == BATCH {
                break;
            }
            // Only once, however often it is used.
            if uses.remove(&slot) == Some(pool.owners(slot)) {
                batch.push(slot);
            }
        }
        if batch.is_empty() {
            return false;
        }
        let buffer = read_out(batch.iter().copied(), gpu, pool);
        buffer
            .slice(..)
            .map_async(MapMode::Read, |r| r.expect("undo readback failed"));
        gpu.wait_idle();
        for (slot, pixels) in batch.into_iter().zip(mapped_tiles(&buffer)) {
            self.replace(slot, &compress(&pixels), pool);
        }
        true
    }

    fn trim_ram(&mut self, pool: &mut TilePool) {
        while self.ram_bytes() > self.max_ram_bytes {
            // Never the step that undo would use next.
            if self.undo.len() < 2 {
                break;
            }
            forget(self.undo.pop_front().unwrap(), pool);
        }
    }

    fn ram_bytes(&self) -> usize {
        self.oldest_first()
            .flat_map(|step| &step.tiles)
            .map(|(_, saved)| match saved {
                // Together, those that share it come to its size.
                Saved::Ram(data) => data.len() / Arc::strong_count(data),
                _ => 0,
            })
            .sum()
    }

    pub fn memory_use(&self) -> MemoryUse {
        MemoryUse {
            gpu_tiles: 0,
            undo_steps: self.undo.len(),
            redo_steps: self.redo.len(),
            undo_gpu_tiles: self.gpu_tiles().count(),
            undo_ram_bytes: self.ram_bytes(),
        }
    }
}

fn forget(step: Step, pool: &mut TilePool) {
    for (_, saved) in step.tiles {
        if let Saved::Gpu(slot) = saved {
            pool.release(slot);
        }
    }
}

pub fn read_out(
    slots: impl ExactSizeIterator<Item = TileSlot>,
    gpu: &GpuContext,
    pool: &TilePool,
) -> Buffer {
    let buffer = gpu.device.create_buffer(&BufferDescriptor {
        label: Some("tile readback"),
        size: (slots.len() * TILE_BYTES) as u64,
        usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    for (i, slot) in slots.enumerate() {
        pool.copy_out(&mut encoder, slot, &buffer, (i * TILE_BYTES) as u64);
    }
    gpu.queue.submit([encoder.finish()]);
    buffer
}

pub fn mapped_tiles(buffer: &Buffer) -> Vec<Vec<u8>> {
    let mapped = buffer
        .slice(..)
        .get_mapped_range()
        .expect("buffer is mapped");
    mapped.chunks(TILE_BYTES).map(<[u8]>::to_vec).collect()
}

fn compress(pixels: &[u8]) -> Arc<[u8]> {
    lz4_flex::compress(pixels).into()
}

fn decompress(data: &[u8]) -> Vec<u8> {
    lz4_flex::decompress(data, TILE_BYTES).expect("undo data was compressed by us")
}
