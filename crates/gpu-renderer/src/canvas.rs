mod cutout;
mod folders;
mod gradients;
mod layer_masks;
mod reshape;
mod texts;

use crate::GpuContext;
use crate::adjust::{AdjustError, AdjustPass};
use crate::compositor::{Compositor, MAX_CACHED, Masked};
use crate::gradient::GradientPass;
use crate::history::{BATCH, Before, History, mapped_tiles, read_out};
use crate::layer_tiles::{LayerTiles, Target};
use crate::marks::{Mark, MarkPass};
use crate::masks::Masks;
use crate::picture::LoadedPicture;
use crate::smear::SmearPass;
use crate::snapshot::Snapshot;
use crate::stroke::StrokePass;
use crate::tile_pool::{MIP_LEVELS, PoolFull, TILE_BYTES, TilePool, TileSlot};
use crate::tips::Tips;
use crate::transform::{LiftError, TransformPass, flip_sources, painted_bounds};
use crate::warp::WarpPass;
use brush_engine::{Dab, Effects, Paint, Smear, Warp};
use bytemuck::{Pod, Zeroable};
use core_engine::{
    Adjustment, CanvasSize, Change, Coverage, Layer, LayerId, LayerStack, Selection, Surface,
    TILE_SIZE, TileCoord, TileId, ViewTransform, flood,
};
use glam::{Affine2, Vec2};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use wgpu::*;

pub use cutout::Cutout;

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

/// Why a picture cannot be added.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PictureError {
    TooManyLayers,
    OutOfMemory,
}

/// What the canvas is drawn for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Look {
    Screen,
    /// A picture of what is painted, with the usual checkerboard where there is no paper.
    Checkered,
    /// The same, with white paper if there is none.
    White,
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
    /// Where things went since anyone asked, if the size changed.
    reshaped: Option<Affine2>,
    /// The tiles in view when the last frame was drawn.
    visible: Vec<TileCoord>,
    stroke: StrokePass,
    smear: SmearPass,
    warp: WarpPass,
    tips: Tips,
    /// Only this can be painted on.
    selection: Option<Arc<Selection>>,
    /// The one whose edge is on the GPU, and how wide it is drawn.
    outlined: Option<Arc<Selection>>,
    outline_width: f32,
    masks: Masks,
    transform: TransformPass,
    /// For everything that moves along with that: the mask of the layer, or all of a folder.
    followers: Vec<TransformPass>,
    adjust: AdjustPass,
    gradient: GradientPass,
    /// The layers before the picture that is being placed got one.
    before_picture: Option<LayerStack>,
    /// A text that is being written.
    texting: Option<texts::Texting>,
    /// The words of a layer are gone, as something was done to its paint.
    text_lost: bool,
    blurred: texts::Blurred,
    marks: MarkPass,
    pub(crate) look: Look,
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

const ERASER: Paint = Paint {
    color: [0.0; 3],
    opacity: 1.0,
    erase: true,
    tip: None,
    grain: None,
    sheet: None,
    effects: Effects::NONE,
};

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
        let instances = reshape::create_instances(device, size);
        let tips = Tips::new(gpu);
        let pool = TilePool::new(device, budget.gpu_tiles);
        Self {
            size,
            warp: WarpPass::new(gpu, &pool),
            pool,
            stroke: StrokePass::new(gpu, &tips),
            smear: SmearPass::new(gpu, &tips),
            tips,
            selection: None,
            outlined: None,
            outline_width: 1.5,
            masks: Masks::new(gpu),
            transform: TransformPass::new(gpu),
            followers: Vec::new(),
            adjust: AdjustPass::new(gpu),
            gradient: GradientPass::new(gpu),
            before_picture: None,
            texting: None,
            text_lost: false,
            blurred: texts::Blurred::default(),
            marks: MarkPass::new(device),
            look: Look::Screen,
            history: History::new(budget.undo_gpu_tiles, budget.undo_ram_bytes),
            layers: LayerStack::default(),
            before_edit: None,
            tiles: LayerTiles::default(),
            compositor: Compositor::new(gpu),
            revision: 0,
            reshaped: None,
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
        self.finish(gpu);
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
        self.finish(gpu);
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

    /// End a stroke, put down what is being moved, or keep adjusted colours or a gradient.
    fn finish(&mut self, gpu: &GpuContext) {
        self.end_stroke(gpu);
        self.end_move(gpu, true);
        self.end_adjust(gpu, true);
        self.end_gradient(gpu, true);
        self.end_text(gpu, true);
    }

    /// Finish whatever is in progress, so that a new undo step can start.
    fn settle(&mut self, gpu: &GpuContext) {
        self.finish(gpu);
        self.commit_edit();
    }

    /// Add an empty layer above the active one. `None` if there are too many already.
    pub fn add_layer(&mut self, gpu: &GpuContext) -> Option<LayerId> {
        self.settle(gpu);
        let id = self.edit_layers(gpu, LayerStack::add);
        self.commit_edit();
        id
    }

    /// Takes no extra memory until one of the two is painted on. A folder is copied with
    /// everything in it.
    pub fn duplicate_layer(&mut self, gpu: &GpuContext, id: LayerId) -> Option<LayerId> {
        self.settle(gpu);
        let before = self.layers.clone();
        let pairs = self.layers.duplicate(id)?;
        let mut added = Vec::new();
        for (from, to) in pairs {
            for (tile, slot) in self.layer_tiles(from) {
                let slot = self.pool.share(slot);
                let tile = TileId { layer: to, ..tile };
                self.tiles.set(tile, Some(slot));
                added.push((tile, None));
            }
        }
        // Texts can still be changed in both.
        self.record_as_it_is(
            added,
            Before {
                stack: Some(before),
                ..Default::default()
            },
        );
        Some(self.layers.active().id)
    }

    /// The last layer cannot be removed. A folder goes with everything in it.
    pub fn remove_layer(&mut self, gpu: &GpuContext, id: LayerId) -> bool {
        self.settle(gpu);
        let before = self.layers.clone();
        let owners = self.layers.tile_owners_of(id);
        if !self.layers.remove(id) {
            return false;
        }
        let removed = self.take_all_tiles(&owners);
        self.record(removed, Some(before));
        true
    }

    /// Remove all paint from a layer, or from its mask if that is painted on. Then all of the
    /// layer shows again.
    pub fn clear_layer(&mut self, gpu: &GpuContext, id: LayerId) -> bool {
        self.settle(gpu);
        let painted = self.layers.painted_id();
        let id = painted
            .filter(|_| self.layers.active().id == id)
            .unwrap_or(id);
        let removed = self.take_layer_tiles(id);
        let any = !removed.is_empty();
        if any {
            self.record(removed, None);
        }
        any
    }

    /// Flatten a layer into the one below, or all of a folder into a layer. `Ok(false)` if
    /// [`LayerStack::can_merge_down`] says no; nothing changes on errors either.
    pub fn merge_down(&mut self, gpu: &GpuContext, id: LayerId) -> Result<bool, PoolFull> {
        self.settle(gpu);
        if !self.layers.can_merge_down(id) {
            return Ok(false);
        }
        let index = self.layers.index_of(id).expect("checked above");
        if self.layers.layers()[index].is_folder() {
            return self.merge_folder(gpu, id).map(|()| true);
        }
        // Two layers clipped to the same one do not hide each other.
        let clip = self.layers.is_clipped(index) && !self.layers.is_clipped(index - 1);
        let (lower, upper) = (
            &self.layers.layers()[index - 1],
            &self.layers.layers()[index],
        );
        let lower_id = lower.id;
        let mut coords: Vec<_> = self
            .tiles
            .iter()
            .filter(|(tile, _)| tile.layer == lower_id || tile.layer == id)
            .map(|(tile, _)| tile.coord)
            .collect();
        coords.sort_unstable();
        coords.dedup();
        let pairs: Vec<_> = coords
            .into_iter()
            .map(|coord| (coord, [lower, upper].map(|layer| self.masked(layer, coord))))
            .collect();
        self.make_room(pairs.len());
        let merged = self.compositor.merge(
            gpu,
            &mut self.pool,
            &mut self.history,
            (
                &self.layers.layers()[index - 1],
                &self.layers.layers()[index],
            ),
            clip,
            &pairs,
        )?;

        let before = self.layers.clone();
        let mut owners = self.layers.tile_owners_of(id);
        owners.extend(self.layers.tile_owners_of(lower_id));
        let mut replaced = self.take_all_tiles(&owners);
        self.put_tiles(lower_id, merged, &mut replaced);
        self.layers.remove(id);
        self.layers.select(lower_id);
        self.layers.remove_mask(lower_id);
        let lower = self.layers.get_mut(lower_id).expect("it exists");
        (lower.opacity, lower.text) = (1.0, None);
        self.record(replaced, Some(before));
        Ok(true)
    }

    fn masked(&self, layer: &Layer, coord: TileCoord) -> Masked {
        let find = |layer| self.tiles.get(TileId { layer, coord });
        Masked {
            paint: find(layer.id),
            mask: layer.active_mask().and_then(find),
        }
    }

    /// Give a layer new tiles. `replaced` is what the step changes, with the old ones of this
    /// layer already in it.
    fn put_tiles(
        &mut self,
        layer: LayerId,
        new: Vec<(TileCoord, TileSlot)>,
        replaced: &mut Vec<(TileId, Option<TileSlot>)>,
    ) {
        let known: HashSet<_> = replaced.iter().map(|(tile, _)| *tile).collect();
        for (coord, slot) in new {
            let tile = TileId { layer, coord };
            self.tiles.set(tile, Some(slot));
            self.tiles.stale_mips.insert(slot);
            // Where there was nothing before, undo has to remove it.
            if !known.contains(&tile) {
                replaced.push((tile, None));
            }
        }
    }

    /// Give up flattened tiles if fewer than `needed` tiles are free. They can be made again.
    /// Then what is only for going on with liquify, as giving up undo steps does not free tiles
    /// that it holds on to.
    fn make_room(&mut self, needed: usize) {
        for keep in [self.visible.as_slice(), &[]] {
            if self.pool.available() < needed {
                self.compositor.release_hidden(keep, &mut self.pool);
            }
        }
        if self.pool.available() < needed {
            self.end_warp();
        }
    }

    fn record(&mut self, replaced: Vec<(TileId, Option<TileSlot>)>, before: Option<LayerStack>) {
        self.record_step(
            replaced,
            Before {
                stack: before,
                ..Default::default()
            },
        );
    }

    fn record_step(&mut self, replaced: Vec<(TileId, Option<TileSlot>)>, mut before: Before) {
        self.part_from_texts(&replaced, &mut before, None);
        self.record_as_it_is(replaced, before);
    }

    /// Unlike the ones above, this trusts that the words of texts still belong to their paint.
    fn record_as_it_is(&mut self, replaced: Vec<(TileId, Option<TileSlot>)>, before: Before) {
        self.warp.forget(&mut self.pool);
        self.revision += 1;
        self.history.push(replaced, before, &mut self.pool);
    }

    /// Changes whenever the document does.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Changes whenever the paint on this layer does, also while a stroke is going on.
    pub(crate) fn layer_version(&self, layer: LayerId) -> u64 {
        self.tiles.version(layer)
    }

    /// The paint itself, to look at without ending what is in progress.
    pub(crate) fn pixels(&mut self) -> (&mut TilePool, &mut LayerTiles) {
        (&mut self.pool, &mut self.tiles)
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

    fn take_all_tiles(&mut self, layers: &[LayerId]) -> Vec<(TileId, Option<TileSlot>)> {
        let taken = layers.iter().flat_map(|&id| self.take_layer_tiles(id));
        taken.collect()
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
        assert!(self.layers.owns_tiles(id.layer), "{id:?} has no layer");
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
        self.end_warp();
        self.revision += 1;
        self.pool.write(&gpu.queue, slot, rgba);
        self.tiles.repainted(id, slot);
        Ok(())
    }

    /// What strokes and filling change now: the active layer, or its mask.
    fn target(&self) -> Option<Target> {
        let id = self.layers.painted_id()?;
        let is_mask = self.layers.surface() == Surface::Mask;
        Some(Target {
            id,
            lock_alpha: self.layers.active().lock_alpha && !is_mask,
            is_mask,
        })
    }

    /// Draws on the active layer, or on its mask. Any stroke still in progress is committed
    /// first. Does nothing if there is only a folder to draw on.
    pub fn begin_stroke(&mut self, gpu: &GpuContext, paint: Paint) {
        self.settle(gpu);
        let selection = self.selection.clone();
        if let Some(target) = self.target() {
            self.stroke.begin(
                gpu,
                &paint,
                &mut self.tips,
                &self.pool,
                self.size,
                target,
                selection,
            );
        }
    }

    /// The same for a stroke that changes the paint it goes over.
    pub fn begin_smear(&mut self, gpu: &GpuContext, smear: Smear) {
        self.settle(gpu);
        let selection = self.selection.clone();
        if let Some(target) = self.target() {
            self.smear
                .begin(gpu, &smear, &mut self.tips, target, selection);
        }
    }

    /// The same for liquify. Paint that was moved can be put back until something else changes
    /// the canvas, or [`end_warp`](Self::end_warp).
    pub fn begin_warp(&mut self, gpu: &GpuContext, warp: Warp) {
        self.settle(gpu);
        let selection = self.selection.clone();
        let Some(target) = self.target() else { return };
        let (pool, tiles) = (&mut self.pool, &self.tiles);
        self.warp
            .begin(gpu, warp, self.size, target, selection, pool, tiles);
    }

    /// Free the memory that is only for going on with liquify.
    pub fn end_warp(&mut self) {
        if !self.warp.is_active() {
            self.warp.forget(&mut self.pool);
        }
    }

    /// Queue dabs for the next [`flush_stroke`](Self::flush_stroke).
    pub fn add_dabs(&mut self, dabs: &[Dab]) {
        self.stroke.add(dabs);
        self.smear.add(dabs);
        self.warp.add(dabs);
    }

    /// Replace the provisional end of the stroke. It is shown exactly as if it were real, but
    /// leaves no trace once replaced.
    pub fn set_tail(&mut self, dabs: Vec<Dab>) {
        self.stroke.set_tail(dabs);
    }

    /// Bring the visible canvas up to date with the stroke. Call once per frame.
    pub fn flush_stroke(&mut self, gpu: &GpuContext) {
        let needed = self.stroke.new_tiles_needed(self.size)
            + self.smear.new_tiles_needed(self.size)
            + self.warp.new_tiles_needed();
        if self.pool.available() < needed {
            self.compositor
                .release_hidden(&self.visible, &mut self.pool);
        }
        if self.pool.available() < needed {
            self.end_warp();
        }
        while self.pool.available() < needed && self.history.evict(gpu, &mut self.pool) {}
        self.stroke.flush(
            gpu,
            self.size,
            &mut self.masks,
            &mut self.pool,
            &mut self.tiles,
        );
        self.smear.flush(
            gpu,
            self.size,
            &mut self.masks,
            &mut self.pool,
            &mut self.tiles,
        );
        self.warp
            .flush(gpu, &mut self.masks, &mut self.pool, &mut self.tiles);
    }

    /// Make the stroke permanent and undoable.
    pub fn end_stroke(&mut self, gpu: &GpuContext) {
        self.stroke.set_tail(Vec::new());
        self.flush_stroke(gpu);
        let mut replaced = self.stroke.finish(true, &mut self.pool, &mut self.tiles);
        replaced.extend(self.smear.finish(true, &mut self.pool, &mut self.tiles));
        if !replaced.is_empty() {
            self.record(replaced, None);
        }
        let warped = self.warp.finish(gpu);
        if !warped.is_empty() {
            // Unlike other steps, this does not end it.
            self.revision += 1;
            let mut before = Before::default();
            self.part_from_texts(&warped, &mut before, None);
            self.history.push(warped, before, &mut self.pool);
        }
    }

    pub fn cancel_stroke(&mut self) {
        self.warp.cancel(&mut self.pool, &mut self.tiles);
        self.stroke.finish(false, &mut self.pool, &mut self.tiles);
        self.smear.finish(false, &mut self.pool, &mut self.tiles);
    }

    pub fn selection(&self) -> Option<&Arc<Selection>> {
        self.selection.as_ref()
    }

    /// Choose what can be painted on. `None` is everything.
    pub fn select(&mut self, gpu: &GpuContext, new: Option<Selection>) {
        self.settle(gpu);
        if self.selection.as_deref() == new.as_ref() {
            return;
        }
        let old = std::mem::replace(&mut self.selection, new.map(Arc::new));
        let before = Before {
            selection: Some(old),
            ..Default::default()
        };
        // What was not selected before must stay as it is.
        self.warp.forget(&mut self.pool);
        // The document itself is still the same.
        self.history.push(Vec::new(), before, &mut self.pool);
    }

    /// The area around a position where the picture has about the same colour.
    pub fn flood(
        &mut self,
        gpu: &GpuContext,
        start: Vec2,
        tolerance: f32,
    ) -> Result<Option<Selection>, PoolFull> {
        let size = Vec2::new(self.size.width as f32, self.size.height as f32);
        if start.cmplt(Vec2::ZERO).any() || start.cmpge(size).any() {
            return Ok(None);
        }
        let pixels = self.flat_pixels(gpu)?;
        Ok(flood(self.size, &pixels, start, tolerance))
    }

    /// Paint evenly on a region of the active layer, as far as it is selected.
    pub fn fill(
        &mut self,
        gpu: &GpuContext,
        paint: &Paint,
        region: Selection,
    ) -> Result<(), PoolFull> {
        self.settle(gpu);
        let region = match &self.selection {
            None => Some(region),
            Some(selection) => Selection::combine(
                Some(selection),
                Some(&region),
                core_engine::Combine::Intersect,
            ),
        };
        let (Some(region), Some(target)) = (region, self.target()) else {
            return Ok(());
        };
        let replaced = self.fill_layer(gpu, paint, target, &Arc::new(region))?;
        if !replaced.is_empty() {
            self.record(replaced, None);
        }
        Ok(())
    }

    /// Returns what each changed tile held before.
    fn fill_layer(
        &mut self,
        gpu: &GpuContext,
        paint: &Paint,
        target: Target,
        region: &Arc<Selection>,
    ) -> Result<Vec<(TileId, Option<TileSlot>)>, PoolFull> {
        self.make_room(region.tiles().count());
        self.stroke.fill(
            gpu,
            paint,
            target,
            region,
            &mut self.masks,
            &mut self.pool,
            &mut self.tiles,
            &mut self.history,
        )
    }

    /// Remove the paint that is selected on the active layer, or let that part of it show again
    /// if its mask is painted on.
    pub fn erase_selected(&mut self, gpu: &GpuContext) -> Result<(), PoolFull> {
        self.settle(gpu);
        if let (Some(selection), Some(target)) = (self.selection.clone(), self.target()) {
            let target = Target {
                lock_alpha: false,
                ..target
            };
            let replaced = self.fill_layer(gpu, &ERASER, target, &selection)?;
            if !replaced.is_empty() {
                self.record(replaced, None);
            }
        }
        Ok(())
    }

    /// Put a copy of what is selected on a layer of its own, and with `cut` take it off the
    /// active one. `Ok(false)` if there is no paint, or no room for another layer.
    pub fn copy_selected(&mut self, gpu: &GpuContext, cut: bool) -> Result<bool, PoolFull> {
        self.settle(gpu);
        let Some(selection) = self.selection.clone() else {
            return Ok(false);
        };
        let from = self.layers.active().id;
        let shared: Vec<_> = self
            .layer_tiles(from)
            .into_iter()
            .filter(|(tile, _)| selection.coverage(tile.coord).is_some())
            .collect();
        if shared.is_empty() {
            return Ok(false);
        }
        let before = self.layers.clone();
        let index = self.layers.index_of(from).expect("it is active");
        let has_clipped = self.layers.has_clipped(index);
        let Some(pairs) = self.layers.duplicate(from) else {
            return Ok(false);
        };
        let copy = self.layers.active().id;
        if has_clipped && !cut {
            // Otherwise they would only be seen on the copy, and no longer on the rest.
            self.layers.get_mut(copy).expect("just made").clip = true;
        }
        // Only a part of the letters, which is no text. The one it is from stays.
        self.layers.get_mut(copy).expect("just made").text = None;
        // Its mask is copied as a whole, so that the same can be seen of it.
        let masks = pairs.iter().filter(|(old, _)| *old != from);
        let masks = masks.flat_map(|&(old, new)| {
            let tiles = self.layer_tiles(old).into_iter();
            tiles.map(move |(tile, slot)| (TileId { layer: new, ..tile }, slot))
        });
        let shared = shared.into_iter().map(|(tile, slot)| {
            let layer = copy;
            (TileId { layer, ..tile }, slot)
        });
        for (tile, slot) in shared.chain(masks).collect::<Vec<_>>() {
            let slot = self.pool.share(slot);
            self.tiles.set(tile, Some(slot));
        }
        let paint = |id| Target {
            id,
            lock_alpha: false,
            is_mask: false,
        };
        let result = self.cut_out(gpu, paint(copy), &selection).and_then(|()| {
            if cut {
                self.fill_layer(gpu, &ERASER, paint(from), &selection)
            } else {
                Ok(Vec::new())
            }
        });
        let mut replaced = match result {
            Ok(replaced) => replaced,
            Err(full) => {
                let copies: Vec<_> = pairs.iter().map(|(_, new)| *new).collect();
                for (_, slot) in self.take_all_tiles(&copies) {
                    slot.into_iter().for_each(|slot| self.pool.release(slot));
                }
                self.layers = before;
                return Err(full);
            }
        };
        for (_, new) in pairs {
            let added = self.layer_tiles(new).into_iter();
            replaced.extend(added.map(|(tile, _)| (tile, None)));
        }
        self.record(replaced, Some(before));
        Ok(true)
    }

    /// Remove what is not selected, on a layer that only has paint in selected tiles.
    fn cut_out(
        &mut self,
        gpu: &GpuContext,
        target: Target,
        selection: &Selection,
    ) -> Result<(), PoolFull> {
        let Some(outside) = selection.inverted() else {
            return Ok(());
        };
        let outside = outside.within(|coord| {
            let part = selection.coverage(coord);
            part.is_some_and(|c| *c != Coverage::Full)
        });
        let Some(outside) = outside else {
            return Ok(());
        };
        for (_, slot) in self.fill_layer(gpu, &ERASER, target, &Arc::new(outside))? {
            slot.into_iter().for_each(|slot| self.pool.release(slot));
        }
        Ok(())
    }

    /// Pick up what is selected on the active layer, or all of it, together with its mask. Of a
    /// folder, that is everything in it. Returns where the paint is. It stays in place until
    /// [`set_move`](Self::set_move).
    pub fn begin_move(&mut self, gpu: &GpuContext) -> Result<[Vec2; 2], LiftError> {
        self.settle(gpu);
        let lifted = self.lift_all(gpu);
        if lifted.is_err() {
            self.put_back();
        }
        lifted
    }

    /// Put a picture on a new layer above the active one. Until [`end_move`](Self::end_move) it
    /// can be moved like paint that was picked up, and keeps all of its pixels. `change` is where
    /// it is at first, counted from the corner of the canvas. Nothing changes on errors.
    pub fn begin_picture(
        &mut self,
        gpu: &GpuContext,
        picture: &LoadedPicture,
        name: &str,
        change: Affine2,
    ) -> Result<(), PictureError> {
        self.settle(gpu);
        // Holds on to memory that may be needed now.
        self.end_warp();
        let before = self.layers.clone();
        let id = self.layers.add().ok_or(PictureError::TooManyLayers)?;
        self.layers.get_mut(id).expect("just added").name = name.into();
        self.transform.hold(id, picture, change);
        let needed = self.transform.new_tiles_needed(self.size);
        self.make_room(needed);
        while self.pool.available() < needed {
            if !self.history.evict(gpu, &mut self.pool) {
                self.transform
                    .finish(false, &mut self.pool, &mut self.tiles);
                self.layers = before;
                return Err(PictureError::OutOfMemory);
            }
        }
        self.before_picture = Some(before);
        Ok(())
    }

    /// Whatever is selected stays selected: it did not touch the picture.
    fn end_picture(&mut self, gpu: &GpuContext, keep: bool, before: LayerStack) {
        if keep {
            self.flush_move(gpu);
        }
        // Better none of it than a part.
        let failed = self.transform.is_incomplete();
        let keep = keep && !failed;
        let replaced = self.transform.finish(keep, &mut self.pool, &mut self.tiles);
        if keep {
            self.record(replaced, Some(before));
        } else {
            self.layers = before;
            self.pool.ran_out |= failed;
        }
    }

    pub fn is_moving(&self) -> bool {
        self.transform.is_moving()
    }

    /// Where to put the paint, counted from where it was picked up.
    pub fn set_move(&mut self, change: impl Into<Change>) {
        let (change, size) = (change.into(), self.size);
        for pass in self.movers() {
            pass.set_change(change, size);
        }
    }

    fn movers(&mut self) -> impl Iterator<Item = &mut TransformPass> {
        std::iter::once(&mut self.transform).chain(&mut self.followers)
    }

    /// Bring the canvas up to date with the move. Call once per frame.
    pub fn flush_move(&mut self, gpu: &GpuContext) {
        let size = self.size;
        let needed = self.movers().map(|pass| pass.new_tiles_needed(size)).sum();
        self.make_room(needed);
        for pass in std::iter::once(&mut self.transform).chain(&mut self.followers) {
            pass.show(
                gpu,
                size,
                &mut self.masks,
                &mut self.pool,
                &mut self.tiles,
                &mut self.history,
            );
        }
    }

    /// Put the paint down, or back where it was. Nothing is selected after moving it, as that
    /// is no longer where the paint is.
    pub fn end_move(&mut self, gpu: &GpuContext, keep: bool) {
        if !self.is_moving() {
            return;
        }
        if let Some(before) = self.before_picture.take() {
            return self.end_picture(gpu, keep, before);
        }
        if keep {
            self.flush_move(gpu);
        }
        // Better none of it than a part, or a mask without its paint.
        let failed = self.movers().any(|pass| pass.is_incomplete());
        let keep = keep && !failed;
        self.pool.ran_out |= failed;
        // Letters go along with their paint, as long as all of it goes and stays in shape.
        let whole = self.selection.is_none();
        let change = self.transform.even_change().filter(|_| whole);
        let mut replaced = self.transform.finish(keep, &mut self.pool, &mut self.tiles);
        for mut pass in std::mem::take(&mut self.followers) {
            replaced.extend(pass.finish(keep, &mut self.pool, &mut self.tiles));
        }
        if !replaced.is_empty() {
            let mut before = Before {
                selection: self.selection.take().map(Some),
                ..Default::default()
            };
            self.part_from_texts(&replaced, &mut before, change);
            self.record_as_it_is(replaced, before);
            self.remember_blurred();
        }
    }

    /// Get ready to change the colours of the active layer, as far as it is selected. It stays
    /// as it is until [`set_adjust`](Self::set_adjust).
    pub fn begin_adjust(&mut self, gpu: &GpuContext) -> Result<(), AdjustError> {
        self.settle(gpu);
        // Holds on to memory that may be needed now.
        self.end_warp();
        let layer = self.layers.active().id;
        let selection = self.selection.clone();
        let region = selection.as_deref();
        let mut sources: Vec<_> = self
            .layer_tiles(layer)
            .into_iter()
            .filter(|(tile, _)| region.is_none_or(|r| r.coverage(tile.coord).is_some()))
            .map(|(tile, slot)| (tile.coord, slot))
            .collect();
        sources.sort_unstable_by_key(|(coord, _)| *coord);
        // Bit by bit, as the first few usually have some.
        let painted = |part| painted_bounds(gpu, self.size, &self.pool, part, region).is_some();
        if !sources.chunks(BATCH).any(painted) {
            return Err(AdjustError::Empty);
        }
        // Looking at all of the canvas has to stay possible until it is decided.
        let unseen = self
            .compositor
            .tiles_missing(gpu, &self.layers, &self.tiles, self.size);
        while self.pool.available() < sources.len() + unseen {
            if !self.history.evict(gpu, &mut self.pool) {
                return Err(AdjustError::PoolFull);
            }
        }
        let (masks, pool) = (&mut self.masks, &mut self.pool);
        self.adjust
            .begin(gpu, layer, selection.as_ref(), sources, masks, pool);
        Ok(())
    }

    pub fn is_adjusting(&self) -> bool {
        self.adjust.is_active()
    }

    /// How to change the colours, counted from what they were at first. With `original`, those
    /// are shown for now.
    pub fn set_adjust(&mut self, adjustment: Adjustment, original: bool) {
        self.adjust.set(adjustment, original);
    }

    /// Keep the new colours, or go back to the old ones.
    pub fn end_adjust(&mut self, gpu: &GpuContext, keep: bool) {
        let (pool, tiles) = (&mut self.pool, &mut self.tiles);
        let replaced = self.adjust.finish(gpu, keep, pool, tiles);
        if !replaced.is_empty() {
            self.record(replaced, None);
        }
    }

    /// Mirror the whole canvas left to right, or upside down.
    pub fn flip(&mut self, gpu: &GpuContext, vertical: bool) -> Result<(), PoolFull> {
        self.settle(gpu);
        self.flip_tiles(gpu, vertical)?;
        let stack = self.texts_before();
        let change = self.mirrored(vertical);
        self.move_all_texts(self.size, change);
        // Mirrored letters are just as sharp.
        self.take_blurred_texts();
        self.record_as_it_is(
            Vec::new(),
            Before {
                stack,
                flip: Some(vertical),
                ..Default::default()
            },
        );
        Ok(())
    }

    fn flip_tiles(&mut self, gpu: &GpuContext, vertical: bool) -> Result<(), PoolFull> {
        self.end_warp();
        let ids = self.layers.tile_owners();
        let plans: Vec<_> = ids
            .into_iter()
            .map(|id| {
                let old = self.layer_tiles(id);
                let sources = old.iter().map(|(tile, slot)| (tile.coord, *slot));
                (id, old.len(), flip_sources(self.size, vertical, sources))
            })
            .collect();
        // One layer at a time, so that each can use the memory of the one before. Paint can
        // reach into more tiles than before.
        let most = plans.iter().map(|(_, _, new)| new.len()).max().unwrap_or(0);
        let growth = plans
            .iter()
            .map(|(_, old, new)| new.len().saturating_sub(*old));
        let needed = most + growth.sum::<usize>();
        loop {
            // Those are not free once this layer no longer uses them.
            let shared = self.tiles.iter().filter(|(_, s)| self.pool.is_shared(*s));
            let needed = needed + shared.count();
            self.make_room(needed);
            if self.pool.available() >= needed {
                break;
            }
            if !self.history.evict(gpu, &mut self.pool) {
                self.pool.ran_out = true;
                return Err(PoolFull);
            }
        }
        for (layer, _, sources) in plans {
            let mut work = Vec::with_capacity(sources.len());
            for (coord, sources) in sources {
                let slot = self.pool.alloc(&gpu.device).expect("counted above");
                work.push((coord, sources, slot));
            }
            self.transform
                .flip(gpu, self.size, vertical, &self.pool, &work);
            let old = self.take_layer_tiles(layer);
            old.into_iter()
                .filter_map(|(_, slot)| slot)
                .for_each(|slot| self.pool.release(slot));
            for (coord, _, slot) in work {
                let tile = TileId { layer, coord };
                self.tiles.set(tile, Some(slot));
                self.tiles.repainted(tile, slot);
            }
        }
        if let Some(selection) = &mut self.selection {
            *selection = Arc::new(selection.flipped(vertical));
        }
        Ok(())
    }

    /// Lines to show on top of the canvas, and how wide the edge of the selection is, in pixels
    /// of the screen.
    pub fn set_marks(&mut self, gpu: &GpuContext, marks: &[Mark], outline_width: f32) {
        self.marks.set_marks(gpu, marks);
        if self.outline_width != outline_width {
            self.outline_width = outline_width;
            self.outlined = None;
        }
    }

    /// Returns whether anything was undone. If there is no memory for it, nothing changes.
    pub fn undo(&mut self, gpu: &GpuContext) -> bool {
        self.settle(gpu);
        let flip = self.history.next_flip(false);
        if let Some(vertical) = flip
            && self.flip_tiles(gpu, vertical).is_err()
        {
            return false;
        }
        let reshaped = self.history.next_reshaped(false);
        if reshaped.is_some() {
            self.compositor.release_hidden(&[], &mut self.pool);
        }
        self.make_room(self.history.tiles_needed(false));
        let (pool, tiles, layers) = (&mut self.pool, &mut self.tiles, &mut self.layers);
        let selection = &mut self.selection;
        let done = self.history.undo(gpu, pool, tiles, layers, selection);
        if done {
            self.warp.stepped(gpu, false, &mut self.pool);
            self.follow(gpu, reshaped, false);
            if let Some(vertical) = flip {
                self.mirrored(vertical);
            }
        }
        self.revision += done as u64;
        done
    }

    pub fn redo(&mut self, gpu: &GpuContext) -> bool {
        self.settle(gpu);
        let flip = self.history.next_flip(true);
        if let Some(vertical) = flip
            && self.flip_tiles(gpu, vertical).is_err()
        {
            return false;
        }
        let reshaped = self.history.next_reshaped(true);
        if reshaped.is_some() {
            self.compositor.release_hidden(&[], &mut self.pool);
        }
        self.make_room(self.history.tiles_needed(true));
        let (pool, tiles, layers) = (&mut self.pool, &mut self.tiles, &mut self.layers);
        let selection = &mut self.selection;
        let done = self.history.redo(gpu, pool, tiles, layers, selection);
        if done {
            self.warp.stepped(gpu, true, &mut self.pool);
            self.follow(gpu, reshaped, true);
            if let Some(vertical) = flip {
                self.mirrored(vertical);
            }
        }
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

    /// Whether a stroke that mixes colours came to the most it can cover since the last call.
    /// Room for more tiles would not help.
    pub fn take_stroke_cut(&mut self) -> bool {
        std::mem::take(&mut self.pool.stroke_cut)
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
        let scale = view.scale();
        let (sx, sy) = (2.0 / viewport.x, -2.0 / viewport.y);
        let background = self.layers.background;
        let [r, g, b] = background.color;
        let uniform = ViewUniform {
            row_x: [
                cos * scale.x * sx,
                -sin * scale.y * sx,
                view.pan.x * sx - 1.0,
                viewport.x,
            ],
            row_y: [
                sin * scale.x * sy,
                cos * scale.y * sy,
                view.pan.y * sy + 1.0,
                viewport.y,
            ],
            canvas_size: [self.size.width as f32, self.size.height as f32],
            zoom: view.zoom,
            max_lod: (MIP_LEVELS - 1) as f32,
            paper: if background.visible {
                [r, g, b, 1.0]
            } else if self.look == Look::White {
                [1.0; 4]
            } else {
                [0.0; 4]
            },
        };
        gpu.queue
            .write_buffer(&self.view_buffer, 0, bytemuck::bytes_of(&uniform));

        self.visible.clear();
        self.visible.extend(view.visible_tiles(self.size, viewport));
        self.adjust.show(gpu, &mut self.tiles, &self.visible);
        self.gradient.show(gpu, &mut self.tiles, &self.visible);
        let changes_all = self.adjust.is_active() || self.gradient.is_active();
        // Adjusting changes all that is in view, and for too many tiles nothing can be reused.
        self.compositor.update(
            gpu,
            encoder,
            &self.layers,
            self.stroke.is_active()
                || self.smear.is_active()
                || self.warp.is_active()
                || self.transform.is_moving()
                || (changes_all && self.visible.len() <= MAX_CACHED),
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

        self.marks.prepare(&gpu.device, format, &self.view_layout);
        let same = match (&self.selection, &self.outlined) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if !same {
            let lines = self.selection.as_ref().map(|s| s.outline());
            self.marks
                .set_outline(gpu, &lines.unwrap_or_default(), self.outline_width);
            self.outlined.clone_from(&self.selection);
        }
        self.marks.show_outline(!self.transform.is_moving());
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
        if self.look == Look::Screen {
            self.marks.draw(pass);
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
