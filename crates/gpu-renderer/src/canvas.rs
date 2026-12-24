use crate::GpuContext;
use crate::compositor::Compositor;
use crate::history::{History, mapped_tiles, read_out};
use crate::layer_tiles::LayerTiles;
use crate::snapshot::Snapshot;
use crate::stroke::StrokePass;
use crate::tile_pool::{MIP_LEVELS, PoolFull, TILE_BYTES, TilePool, TileSlot};
use brush_engine::{Dab, Paint};
use bytemuck::{Pod, Zeroable};
use core_engine::{CanvasSize, LayerId, LayerStack, TILE_SIZE, TileCoord, TileId, ViewTransform};
use glam::Vec2;
use std::collections::HashMap;
use wgpu::*;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ViewUniform {
    row_x: [f32; 4],
    row_y: [f32; 4],
    canvas_size: [f32; 2],
    zoom: f32,
    max_lod: f32,
    paper: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct QuadInstance {
    origin: [f32; 2],
    size: [f32; 2],
    layer: u32,
}

/// Hard limits on tile memory. A GPU tile takes about 340 KB with its mips.
#[derive(Clone, Copy, Debug)]
pub struct TileBudget {
    /// Everything on the GPU: layers, their flattened view, undo, and the stroke being drawn.
    /// Should be at least four times the canvas, plus one for every full layer.
    pub gpu_tiles: u32,
    /// How much of that undo may keep before it is moved to RAM.
    pub undo_gpu_tiles: usize,
    /// Compressed undo tiles. The oldest steps are forgotten beyond this.
    pub undo_ram_bytes: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryUse {
    pub gpu_tiles: usize,
    pub undo_steps: usize,
    pub redo_steps: usize,
    pub undo_gpu_tiles: usize,
    pub undo_ram_bytes: usize,
}

/// The sparse tiled layers of a document, and everything that changes them.
pub struct GpuCanvas {
    size: CanvasSize,
    pool: TilePool,
    layers: LayerStack,
    /// The layers before an edit that is not an undo step yet.
    before_edit: Option<LayerStack>,
    tiles: LayerTiles,
    compositor: Compositor,
    revision: u64,
    /// The tiles in view when the last frame was drawn.
    visible: Vec<TileCoord>,
    stroke: StrokePass,
    history: History,
    view_buffer: Buffer,
    view_layout: BindGroupLayout,
    view_bind_group: BindGroup,
    instances: Buffer,
    shader: ShaderModule,
    pipelines: Option<Pipelines>,
    /// (slab, instance range) for the current frame.
    batches: Vec<(usize, std::ops::Range<u32>)>,
}

struct Pipelines {
    format: TextureFormat,
    paper: RenderPipeline,
    tile: RenderPipeline,
}

/// Put a line of premultiplied pixels on the paper and undo the premultiplication.
fn flatten_line(source: Option<&[u8]>, paper: [f32; 4], target: &mut [u8]) {
    for (i, out) in target.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let pixel = source.map_or([0; 4], |s| {
            [s[i * 4], s[i * 4 + 1], s[i * 4 + 2], s[i * 4 + 3]]
        });
        if pixel[3] == 255 {
            *out = pixel;
            continue;
        }
        let clear = 1.0 - pixel[3] as f32 / 255.0;
        let sum: [f32; 4] = std::array::from_fn(|c| pixel[c] as f32 + paper[c] * clear);
        let scale = if sum[3] > 0.0 { 255.0 / sum[3] } else { 0.0 };
        *out = [sum[0] * scale, sum[1] * scale, sum[2] * scale, sum[3]].map(|v| v.round() as u8);
    }
}

impl GpuCanvas {
    pub fn new(gpu: &GpuContext, size: CanvasSize, budget: TileBudget) -> Self {
        let device = &gpu.device;
        let view_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("view"),
            size: size_of::<ViewUniform>() as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let view_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("view"),
            entries: &[BindGroupLayoutEntry {
                binding: 0,
                visibility: ShaderStages::VERTEX_FRAGMENT,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let view_bind_group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("view"),
            layout: &view_layout,
            entries: &[BindGroupEntry {
                binding: 0,
                resource: view_buffer.as_entire_binding(),
            }],
        });
        let (cols, rows) = size.tile_counts();
        let instances = device.create_buffer(&BufferDescriptor {
            label: Some("tile quads"),
            // One quad per tile, plus the paper.
            size: (cols as u64 * rows as u64 + 1) * size_of::<QuadInstance>() as u64,
            usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            size,
            pool: TilePool::new(device, budget.gpu_tiles),
            stroke: StrokePass::new(gpu),
            history: History::new(budget.undo_gpu_tiles, budget.undo_ram_bytes),
            layers: LayerStack::default(),
            before_edit: None,
            tiles: LayerTiles::default(),
            compositor: Compositor::new(gpu),
            revision: 0,
            visible: Vec::new(),
            view_buffer,
            view_layout,
            view_bind_group,
            instances,
            shader: device.create_shader_module(include_wgsl!("canvas.wgsl")),
            pipelines: None,
            batches: Vec::new(),
        }
    }

    pub fn size(&self) -> CanvasSize {
        self.size
    }

    /// In all layers together.
    pub fn tile_count(&self) -> usize {
        self.tiles.len()
    }

    pub fn layers(&self) -> &LayerStack {
        &self.layers
    }

    /// Choose the layer to draw on. Not an undo step.
    pub fn select_layer(&mut self, gpu: &GpuContext, id: LayerId) -> bool {
        self.end_stroke(gpu);
        self.revision += 1;
        self.layers.select(id)
    }

    /// Change layer settings or their order, but not which layers there are. Everything up to
    /// [`commit_edit`](Self::commit_edit) becomes a single undo step, for example a slider
    /// being dragged.
    pub fn edit_layers<R>(
        &mut self,
        gpu: &GpuContext,
        edit: impl FnOnce(&mut LayerStack) -> R,
    ) -> R {
        self.end_stroke(gpu);
        self.revision += 1;
        self.before_edit.get_or_insert_with(|| self.layers.clone());
        edit(&mut self.layers)
    }

    pub fn commit_edit(&mut self) {
        if let Some(before) = self.before_edit.take()
            && !before.same_content(&self.layers)
        {
            self.record(Vec::new(), Some(before));
        }
    }

    /// Finish whatever is in progress, so that a new undo step can start.
    fn settle(&mut self, gpu: &GpuContext) {
        self.end_stroke(gpu);
        self.commit_edit();
    }

    /// Add an empty layer above the active one. `None` if there are too many already.
    pub fn add_layer(&mut self, gpu: &GpuContext) -> Option<LayerId> {
        self.settle(gpu);
        let id = self.edit_layers(gpu, LayerStack::add);
        self.commit_edit();
        id
    }

    /// Takes no extra memory until one of the two is painted on.
    pub fn duplicate_layer(&mut self, gpu: &GpuContext, id: LayerId) -> Option<LayerId> {
        self.settle(gpu);
        let before = self.layers.clone();
        let copy = self.layers.duplicate(id)?;
        let mut added = Vec::new();
        for (tile, slot) in self.layer_tiles(id) {
            let slot = self.pool.share(slot);
            let tile = TileId {
                layer: copy,
                ..tile
            };
            self.tiles.set(tile, Some(slot));
            added.push((tile, None));
        }
        self.record(added, Some(before));
        Some(copy)
    }

    /// The last layer cannot be removed.
    pub fn remove_layer(&mut self, gpu: &GpuContext, id: LayerId) -> bool {
        self.settle(gpu);
        let before = self.layers.clone();
        if !self.layers.remove(id) {
            return false;
        }
        let removed = self.take_layer_tiles(id);
        self.record(removed, Some(before));
        true
    }

    /// Remove all paint from a layer.
    pub fn clear_layer(&mut self, gpu: &GpuContext, id: LayerId) -> bool {
        self.settle(gpu);
        let removed = self.take_layer_tiles(id);
        let any = !removed.is_empty();
        if any {
            self.record(removed, None);
        }
        any
    }

    /// Flatten a layer into the one below. `Ok(false)` if [`LayerStack::can_merge_down`] says
    /// no; nothing changes on errors either.
    pub fn merge_down(&mut self, gpu: &GpuContext, id: LayerId) -> Result<bool, PoolFull> {
        self.settle(gpu);
        if !self.layers.can_merge_down(id) {
            return Ok(false);
        }
        let index = self.layers.index_of(id).expect("checked above");
        let lower_id = self.layers.layers()[index - 1].id;
        // Two layers clipped to the same one do not hide each other.
        let clip = self.layers.is_clipped(index) && !self.layers.is_clipped(index - 1);
        let mut pairs: Vec<_> = self
            .tiles
            .iter()
            .filter(|(tile, _)| tile.layer == lower_id || tile.layer == id)
            .map(|(tile, _)| tile.coord)
            .collect();
        pairs.sort_unstable();
        pairs.dedup();
        let slot = |layer, coord| self.tiles.get(TileId { layer, coord });
        let pairs: Vec<_> = pairs
            .into_iter()
            .map(|coord| (coord, slot(lower_id, coord), slot(id, coord)))
            .collect();
        self.make_room(pairs.len());
        let (lower, upper) = (
            &self.layers.layers()[index - 1],
            &self.layers.layers()[index],
        );
        let merged = self.compositor.merge(
            gpu,
            &mut self.pool,
            &mut self.history,
            (lower, upper),
            clip,
            &pairs,
        )?;

        let before = self.layers.clone();
        let mut replaced = self.take_layer_tiles(id);
        replaced.extend(self.take_layer_tiles(lower_id));
        for (coord, slot) in merged {
            let tile = TileId {
                layer: lower_id,
                coord,
            };
            self.tiles.set(tile, Some(slot));
            self.tiles.stale_mips.insert(slot);
            // Paint above an empty tile is new to this layer.
            if !replaced.iter().any(|(old, _)| *old == tile) {
                replaced.push((tile, None));
            }
        }
        self.layers.remove(id);
        self.layers.select(lower_id);
        self.layers.get_mut(lower_id).expect("it exists").opacity = 1.0;
        self.record(replaced, Some(before));
        Ok(true)
    }

    /// Give up flattened tiles if fewer than `needed` tiles are free. They can be made again.
    fn make_room(&mut self, needed: usize) {
        for keep in [self.visible.as_slice(), &[]] {
            if self.pool.available() < needed {
                self.compositor.release_hidden(keep, &mut self.pool);
            }
        }
    }

    fn record(&mut self, replaced: Vec<(TileId, Option<TileSlot>)>, before: Option<LayerStack>) {
        self.revision += 1;
        self.history.push(replaced, before, &mut self.pool);
    }

    /// Changes whenever the document does.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Hold on to the current state, to read it back while drawing goes on. Ends any stroke or
    /// edit in progress.
    pub fn snapshot(&mut self, gpu: &GpuContext) -> Snapshot {
        self.settle(gpu);
        Snapshot::new(self.layers.clone(), self.tiles.iter(), &mut self.pool)
    }

    /// Returns the tiles that have arrived since the last call, each as premultiplied RGBA8.
    /// Call this until none are [left](Snapshot::tiles_left). `wait` blocks until some arrive.
    pub fn read_snapshot(
        &mut self,
        gpu: &GpuContext,
        snapshot: &mut Snapshot,
        wait: bool,
    ) -> Vec<(TileId, Vec<u8>)> {
        snapshot.read(gpu, &mut self.pool, wait)
    }

    pub fn drop_snapshot(&mut self, snapshot: Snapshot) {
        snapshot.release(&mut self.pool);
    }

    /// Replace all layers of a canvas that nothing was painted on yet.
    pub fn load_layers(&mut self, layers: LayerStack) {
        assert_eq!(self.tiles.len(), 0, "this canvas is in use");
        self.layers = layers;
    }

    /// Let one tile use the pixels of another, on a canvas that is being loaded. Like
    /// [`write_tile`](Self::write_tile), but takes no memory. `from` must not be empty.
    pub fn share_tile(&mut self, from: TileId, to: TileId) {
        let slot = self.tiles.get(from).expect("there is nothing to share");
        let slot = self.pool.share(slot);
        self.revision += 1;
        if let Some(old) = self.tiles.set(to, Some(slot)) {
            self.pool.release(old);
        }
    }

    /// The flattened picture as tightly packed RGBA8, not premultiplied, waiting for the GPU.
    pub fn flat_pixels(&mut self, gpu: &GpuContext) -> Result<Vec<u8>, PoolFull> {
        self.settle(gpu);
        let (width, height) = (self.size.width as usize, self.size.height as usize);
        let mut out = vec![0; width * height * 4];
        let background = self.layers.background;
        let paper = if background.visible {
            let [r, g, b] = background.color;
            [r, g, b, 1.0].map(|v| v * 255.0)
        } else {
            [0.0; 4]
        };
        let (cols, rows) = self.size.tile_counts();
        for y in 0..rows {
            // One row at a time, so that it takes no more tiles than drawing does, or even less
            // if there is no room for that.
            let row: Vec<_> = (0..cols).map(|x| TileCoord { x, y }).collect();
            let mut pixels = HashMap::new();
            let mut rest = row.as_slice();
            while !rest.is_empty() {
                self.make_room(rest.len());
                let (part, later) = rest.split_at(rest.len().min(self.pool.available().max(1)));
                pixels.extend(self.flat_tiles(gpu, part)?);
                rest = later;
            }
            let top = (y * TILE_SIZE) as usize;
            for line in top..height.min(top + TILE_SIZE as usize) {
                let target = &mut out[line * width * 4..][..width * 4];
                for (x, target) in target.chunks_mut(TILE_SIZE as usize * 4).enumerate() {
                    let tile = pixels.get(&(x as u32));
                    let from = (line - top) * TILE_SIZE as usize * 4;
                    let source = tile.map(|tile| &tile[from..][..target.len()]);
                    flatten_line(source, paper, target);
                }
            }
        }
        Ok(out)
    }

    /// The flattened pixels of those tiles of a row that are not empty, by column.
    fn flat_tiles(
        &mut self,
        gpu: &GpuContext,
        coords: &[TileCoord],
    ) -> Result<Vec<(u32, Vec<u8>)>, PoolFull> {
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        self.compositor.update(
            gpu,
            &mut encoder,
            &self.layers,
            false,
            &mut self.tiles,
            &mut self.pool,
            &mut self.history,
            coords,
        );
        gpu.queue.submit([encoder.finish()]);
        if !coords.iter().all(|&c| self.compositor.is_up_to_date(c)) {
            return Err(PoolFull);
        }
        let shown: Vec<_> = coords
            .iter()
            .filter_map(|&coord| Some((coord.x, self.compositor.shown(coord)?)))
            .collect();
        if shown.is_empty() {
            return Ok(Vec::new());
        }
        let buffer = read_out(shown.iter().map(|(_, slot)| *slot), gpu, &self.pool);
        buffer
            .slice(..)
            .map_async(MapMode::Read, |r| r.expect("reading the picture failed"));
        gpu.wait_idle();
        let columns = shown.iter().map(|(x, _)| *x);
        Ok(columns.zip(mapped_tiles(&buffer)).collect())
    }

    fn layer_tiles(&self, layer: LayerId) -> Vec<(TileId, TileSlot)> {
        let tiles = self.tiles.iter();
        tiles.filter(|(tile, _)| tile.layer == layer).collect()
    }

    /// Remove a layer's tiles, in the form that undo keeps them.
    fn take_layer_tiles(&mut self, layer: LayerId) -> Vec<(TileId, Option<TileSlot>)> {
        self.layer_tiles(layer)
            .into_iter()
            .map(|(tile, _)| (tile, self.tiles.set(tile, None)))
            .collect()
    }

    /// Set a whole tile, bypassing undo, from tightly packed premultiplied RGBA8.
    pub fn write_tile(
        &mut self,
        gpu: &GpuContext,
        id: TileId,
        rgba: &[u8],
    ) -> Result<(), PoolFull> {
        assert_eq!(rgba.len(), TILE_BYTES);
        let (cols, rows) = self.size.tile_counts();
        assert!(
            id.coord.x < cols && id.coord.y < rows,
            "{id:?} is off canvas"
        );
        assert!(self.layers.get(id.layer).is_some(), "{id:?} has no layer");
        let slot = match self.tiles.get(id) {
            Some(slot) if !self.pool.is_shared(slot) => slot,
            _ => {
                self.make_room(1);
                let slot = self.history.alloc(gpu, &mut self.pool)?;
                if let Some(old) = self.tiles.set(id, Some(slot)) {
                    self.pool.release(old);
                }
                slot
            }
        };
        self.revision += 1;
        self.pool.write(&gpu.queue, slot, rgba);
        self.tiles.repainted(id, slot);
        Ok(())
    }

    /// Draws on the active layer. Any stroke still in progress is committed first.
    pub fn begin_stroke(&mut self, gpu: &GpuContext, paint: Paint) {
        self.settle(gpu);
        self.stroke.begin(gpu, paint, self.layers.active());
    }

    /// Queue dabs for the next [`flush_stroke`](Self::flush_stroke).
    pub fn add_dabs(&mut self, dabs: &[Dab]) {
        self.stroke.add(dabs);
    }

    /// Replace the provisional end of the stroke. It is shown exactly as if it were real, but
    /// leaves no trace once replaced.
    pub fn set_tail(&mut self, dabs: Vec<Dab>) {
        self.stroke.set_tail(dabs);
    }

    /// Bring the visible canvas up to date with the stroke. Call once per frame.
    pub fn flush_stroke(&mut self, gpu: &GpuContext) {
        let needed = self.stroke.new_tiles_needed(self.size);
        if self.pool.available() < needed {
            self.compositor
                .release_hidden(&self.visible, &mut self.pool);
        }
        while self.pool.available() < needed && self.history.evict(gpu, &mut self.pool) {}
        self.stroke
            .flush(gpu, self.size, &mut self.pool, &mut self.tiles);
    }

    /// Make the stroke permanent and undoable.
    pub fn end_stroke(&mut self, gpu: &GpuContext) {
        self.stroke.set_tail(Vec::new());
        self.flush_stroke(gpu);
        let replaced = self.stroke.finish(true, &mut self.pool, &mut self.tiles);
        if !replaced.is_empty() {
            self.record(replaced, None);
        }
    }

    pub fn cancel_stroke(&mut self) {
        self.stroke.finish(false, &mut self.pool, &mut self.tiles);
    }

    /// Returns whether anything was undone. If there is no memory for it, nothing changes.
    pub fn undo(&mut self, gpu: &GpuContext) -> bool {
        self.settle(gpu);
        self.make_room(self.history.tiles_needed(false));
        let (pool, tiles, layers) = (&mut self.pool, &mut self.tiles, &mut self.layers);
        let done = self.history.undo(gpu, pool, tiles, layers);
        self.revision += done as u64;
        done
    }

    pub fn redo(&mut self, gpu: &GpuContext) -> bool {
        self.settle(gpu);
        self.make_room(self.history.tiles_needed(true));
        let (pool, tiles, layers) = (&mut self.pool, &mut self.tiles, &mut self.layers);
        let done = self.history.redo(gpu, pool, tiles, layers);
        self.revision += done as u64;
        done
    }

    /// The colour shown at a canvas position as of the last frame, or `None` where there is
    /// nothing. Waits for the GPU.
    pub fn color_at(&self, gpu: &GpuContext, pos: Vec2) -> Option<[f32; 3]> {
        let inside = pos.x >= 0.0
            && pos.y >= 0.0
            && pos.x < self.size.width as f32
            && pos.y < self.size.height as f32;
        if !inside {
            return None;
        }
        let (x, y) = (pos.x as u32, pos.y as u32);
        let coord = TileCoord {
            x: x / TILE_SIZE,
            y: y / TILE_SIZE,
        };
        let background = self.layers.background;
        let paper = background.visible.then_some(background.color);
        let Some(slot) = self.compositor.shown(coord) else {
            return paper;
        };
        let pixel = self
            .pool
            .read_pixel(gpu, slot, x % TILE_SIZE, y % TILE_SIZE);
        let [r, g, b, a] = pixel.map(|v| v as f32 / 255.0);
        match paper {
            Some(paper) => {
                let over = |c: f32, below: f32| c + below * (1.0 - a);
                Some([over(r, paper[0]), over(g, paper[1]), over(b, paper[2])])
            }
            None if a > 0.0 => Some([r, g, b].map(|c| (c / a).min(1.0))),
            None => None,
        }
    }

    /// Whether something could not be drawn for lack of tiles since the last call.
    pub fn take_ran_out(&mut self) -> bool {
        std::mem::take(&mut self.pool.ran_out)
    }

    /// Move old undo steps off the GPU. Never blocks; call regularly, and keep calling while
    /// it returns true.
    pub fn maintain(&mut self, gpu: &GpuContext) -> bool {
        self.history.maintain(gpu, &mut self.pool)
    }

    pub fn memory_use(&self) -> MemoryUse {
        MemoryUse {
            gpu_tiles: self.pool.in_use(),
            ..self.history.memory_use()
        }
    }

    /// Upload this frame's view and tile list, and refresh whatever is stale in view.
    pub(crate) fn prepare(
        &mut self,
        gpu: &GpuContext,
        encoder: &mut CommandEncoder,
        format: TextureFormat,
        view: &ViewTransform,
        viewport: Vec2,
    ) {
        if self.pipelines.as_ref().is_none_or(|p| p.format != format) {
            self.pipelines = Some(self.create_pipelines(&gpu.device, format));
        }
        let (sin, cos) = view.rotation.sin_cos();
        let (sx, sy) = (2.0 / viewport.x, -2.0 / viewport.y);
        let background = self.layers.background;
        let [r, g, b] = background.color;
        let uniform = ViewUniform {
            row_x: [
                cos * view.zoom * sx,
                -sin * view.zoom * sx,
                view.pan.x * sx - 1.0,
                0.0,
            ],
            row_y: [
                sin * view.zoom * sy,
                cos * view.zoom * sy,
                view.pan.y * sy + 1.0,
                0.0,
            ],
            canvas_size: [self.size.width as f32, self.size.height as f32],
            zoom: view.zoom,
            max_lod: (MIP_LEVELS - 1) as f32,
            paper: if background.visible {
                [r, g, b, 1.0]
            } else {
                [0.0; 4]
            },
        };
        gpu.queue
            .write_buffer(&self.view_buffer, 0, bytemuck::bytes_of(&uniform));

        self.visible.clear();
        self.visible.extend(view.visible_tiles(self.size, viewport));
        self.compositor.update(
            gpu,
            encoder,
            &self.layers,
            self.stroke.is_active(),
            &mut self.tiles,
            &mut self.pool,
            &mut self.history,
            &self.visible,
        );
        let mut visible: Vec<_> = self
            .visible
            .iter()
            .filter_map(|&coord| Some((self.compositor.shown(coord)?, coord)))
            .collect();
        visible.sort_unstable_by_key(|(slot, _)| slot.slab());
        if view.zoom < 1.0 {
            for (slot, _) in &visible {
                if self.tiles.stale_mips.remove(slot) {
                    self.pool.generate_mips(&gpu.device, encoder, *slot);
                }
            }
        }

        let mut quads = vec![QuadInstance {
            origin: [0.0, 0.0],
            size: uniform.canvas_size,
            layer: 0,
        }];
        self.batches.clear();
        for (slot, coord) in visible {
            let index = quads.len() as u32;
            match self.batches.last_mut() {
                Some((slab, range)) if *slab == slot.slab() => range.end = index + 1,
                _ => self.batches.push((slot.slab(), index..index + 1)),
            }
            let [x, y] = coord.origin();
            quads.push(QuadInstance {
                origin: [x as f32, y as f32],
                // Edge tiles are clipped to the canvas.
                size: [
                    TILE_SIZE.min(self.size.width - x) as f32,
                    TILE_SIZE.min(self.size.height - y) as f32,
                ],
                layer: slot.layer(),
            });
        }
        gpu.queue
            .write_buffer(&self.instances, 0, bytemuck::cast_slice(&quads));
    }

    pub(crate) fn draw(&self, pass: &mut RenderPass<'_>) {
        let pipelines = self.pipelines.as_ref().expect("prepare() comes first");
        pass.set_bind_group(0, &self.view_bind_group, &[]);
        pass.set_vertex_buffer(0, self.instances.slice(..));
        pass.set_pipeline(&pipelines.paper);
        pass.draw(0..4, 0..1);
        pass.set_pipeline(&pipelines.tile);
        for (slab, range) in &self.batches {
            pass.set_bind_group(1, self.pool.bind_group(*slab), &[]);
            pass.draw(0..4, range.clone());
        }
    }

    fn create_pipelines(&self, device: &Device, format: TextureFormat) -> Pipelines {
        let create = |label, entry, layouts: &[Option<&BindGroupLayout>]| {
            let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts: layouts,
                immediate_size: 0,
            });
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&layout),
                vertex: VertexState {
                    module: &self.shader,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[Some(VertexBufferLayout {
                        array_stride: size_of::<QuadInstance>() as u64,
                        step_mode: VertexStepMode::Instance,
                        attributes: &vertex_attr_array![0 => Float32x2, 1 => Float32x2, 2 => Uint32],
                    })],
                },
                primitive: PrimitiveState {
                    topology: PrimitiveTopology::TriangleStrip,
                    ..Default::default()
                },
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(FragmentState {
                    module: &self.shader,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(ColorTargetState {
                        format,
                        blend: Some(BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                        write_mask: ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        Pipelines {
            format,
            paper: create("paper", "fs_paper", &[Some(&self.view_layout)]),
            tile: create(
                "tiles",
                "fs_tile",
                &[Some(&self.view_layout), Some(&self.pool.layout)],
            ),
        }
    }
}
