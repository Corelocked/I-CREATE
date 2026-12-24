use crate::tile_pool::{TILE_BYTES, TilePool, TileSlot};
use crate::{GpuContext, MemoryUse};
use core_engine::TileCoord;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::mpsc::{Receiver, Sender, channel};
use wgpu::*;

/// Tiles moved to RAM per batch, which bounds the readback buffer to 4 MB.
const BATCH: usize = 16;

type Tiles = HashMap<TileCoord, TileSlot>;

/// Undo and redo as swaps of whole tiles.
///
/// Recent steps keep their tiles on the GPU. Older ones are read back in the background and
/// compressed in RAM, and the oldest are forgotten once that budget is used up too.
pub struct History {
    undo: VecDeque<Step>,
    redo: Vec<Step>,
    next_id: u64,
    max_gpu_tiles: usize,
    max_ram_bytes: usize,
    /// Tiles on their way to RAM.
    moving: HashSet<TileSlot>,
    batches: Vec<Batch>,
    mapped: (Sender<u64>, Receiver<u64>),
    compressor: Sender<(TileKey, Vec<u8>)>,
    compressed: Receiver<(TileKey, Box<[u8]>)>,
}

struct Step {
    id: u64,
    tiles: Vec<(TileCoord, Saved)>,
}

/// The other version of a tile: before the step for undo, after it for redo.
enum Saved {
    Empty,
    Gpu(TileSlot),
    Ram(Box<[u8]>),
}

#[derive(Clone, Copy)]
struct TileKey {
    step: u64,
    coord: TileCoord,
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

    pub fn push(&mut self, replaced: Vec<(TileCoord, Option<TileSlot>)>, pool: &mut TilePool) {
        for step in self.redo.drain(..) {
            forget(step, pool);
        }
        let id = self.new_id();
        self.undo.push_back(Step {
            id,
            tiles: replaced
                .into_iter()
                .map(|(coord, slot)| (coord, slot.map_or(Saved::Empty, Saved::Gpu)))
                .collect(),
        });
    }

    fn new_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    pub fn undo(
        &mut self,
        gpu: &GpuContext,
        pool: &mut TilePool,
        tiles: &mut Tiles,
        stale_mips: &mut HashSet<TileSlot>,
    ) -> bool {
        let Some(step) = self.undo.pop_back() else {
            return false;
        };
        let step = self.swap(step, gpu, pool, tiles, stale_mips);
        self.redo.push(step);
        true
    }

    pub fn redo(
        &mut self,
        gpu: &GpuContext,
        pool: &mut TilePool,
        tiles: &mut Tiles,
        stale_mips: &mut HashSet<TileSlot>,
    ) -> bool {
        let Some(step) = self.redo.pop() else {
            return false;
        };
        let step = self.swap(step, gpu, pool, tiles, stale_mips);
        self.undo.push_back(step);
        true
    }

    fn swap(
        &mut self,
        mut step: Step,
        gpu: &GpuContext,
        pool: &mut TilePool,
        tiles: &mut Tiles,
        stale_mips: &mut HashSet<TileSlot>,
    ) -> Step {
        for (coord, saved) in &mut step.tiles {
            let incoming = match saved {
                Saved::Empty => None,
                Saved::Gpu(slot) => Some(*slot),
                Saved::Ram(data) => {
                    while pool.available() == 0 && self.evict_one(gpu, pool) {}
                    let Ok(slot) = pool.alloc(&gpu.device) else {
                        log::error!("out of tile memory, {coord:?} was not restored");
                        continue;
                    };
                    pool.write(&gpu.queue, slot, &decompress(data));
                    stale_mips.insert(slot);
                    Some(slot)
                }
            };
            let outgoing = match incoming {
                Some(slot) => tiles.insert(*coord, slot),
                None => tiles.remove(coord),
            };
            *saved = outgoing.map_or(Saved::Empty, Saved::Gpu);
        }
        // The saved tiles are different ones now, so results still on their way are stale.
        step.id = self.new_id();
        step
    }

    /// Steps in the order they should be moved out: furthest from the present first.
    fn oldest_first(&self) -> impl Iterator<Item = &Step> {
        self.undo.iter().chain(&self.redo)
    }

    fn gpu_tiles(&self) -> impl Iterator<Item = TileKey> + '_ {
        self.oldest_first().flat_map(|step| {
            step.tiles.iter().filter_map(|(coord, saved)| match saved {
                Saved::Gpu(slot) => Some(TileKey {
                    step: step.id,
                    coord: *coord,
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
            let batch: Vec<_> = self
                .gpu_tiles()
                .filter(|key| !self.moving.contains(&key.slot))
                .take(excess.min(BATCH))
                .collect();
            self.start_batch(batch, gpu, pool);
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
        let buffer = read_out(&tiles, gpu, pool);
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
    fn store(&mut self, key: TileKey, data: Box<[u8]>, pool: &mut TilePool) {
        let saved = self
            .undo
            .iter_mut()
            .chain(&mut self.redo)
            .filter(|step| step.id == key.step)
            .flat_map(|step| &mut step.tiles)
            .find(|(coord, _)| *coord == key.coord)
            .map(|(_, saved)| saved);
        if let Some(saved @ Saved::Gpu(_)) = saved {
            *saved = Saved::Ram(data);
            pool.release(key.slot);
        }
    }

    /// Free GPU tiles right now, waiting for the GPU. Returns false if undo holds none.
    pub fn evict_one(&mut self, gpu: &GpuContext, pool: &mut TilePool) -> bool {
        let batch: Vec<_> = self.gpu_tiles().take(BATCH).collect();
        if batch.is_empty() {
            return false;
        }
        let buffer = read_out(&batch, gpu, pool);
        buffer
            .slice(..)
            .map_async(MapMode::Read, |r| r.expect("undo readback failed"));
        gpu.wait_idle();
        for (key, pixels) in batch.into_iter().zip(mapped_tiles(&buffer)) {
            self.store(key, compress(&pixels), pool);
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
                Saved::Ram(data) => data.len(),
                _ => 0,
            })
            .sum()
    }

    pub fn memory_use(&self) -> MemoryUse {
        MemoryUse {
            gpu_tiles: 0,
            undo_steps: self.undo.len(),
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

fn read_out(tiles: &[TileKey], gpu: &GpuContext, pool: &TilePool) -> Buffer {
    let buffer = gpu.device.create_buffer(&BufferDescriptor {
        label: Some("undo readback"),
        size: (tiles.len() * TILE_BYTES) as u64,
        usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    for (i, key) in tiles.iter().enumerate() {
        pool.copy_out(&mut encoder, key.slot, &buffer, (i * TILE_BYTES) as u64);
    }
    gpu.queue.submit([encoder.finish()]);
    buffer
}

fn mapped_tiles(buffer: &Buffer) -> Vec<Vec<u8>> {
    let mapped = buffer
        .slice(..)
        .get_mapped_range()
        .expect("buffer is mapped");
    mapped.chunks(TILE_BYTES).map(<[u8]>::to_vec).collect()
}

fn compress(pixels: &[u8]) -> Box<[u8]> {
    lz4_flex::compress(pixels).into()
}

fn decompress(data: &[u8]) -> Vec<u8> {
    lz4_flex::decompress(data, TILE_BYTES).expect("undo data was compressed by us")
}
