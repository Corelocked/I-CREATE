mod rich;
mod wet;

use self::rich::{Rich, RichPass};
use crate::GpuContext;
use crate::history::History;
use crate::layer_tiles::{LayerTiles, Target};
use crate::masks::Masks;
use crate::tile_pool::{PoolFull, TILE_FORMAT, TilePool, TileSlot};
use crate::tips::{DabInstance, Tips};
use brush_engine::{Dab, DabKind, Paint, Sheet};
use bytemuck::{Pod, Zeroable};
use core_engine::{CanvasSize, Coverage, LayerId, Selection, TILE_SIZE, TileCoord, TileId};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;
use wgpu::*;

/// Low-flow brushes build up in steps far finer than 8 bits can hold.
const MASK_FORMAT: TextureFormat = TextureFormat::R16Float;
/// Kept after strokes that needed several for each tile, 0.1 MB each.
const MAX_SPARE_MASKS: usize = 256;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct PaintUniform {
    color: [f32; 3],
    opacity: f32,
    erase: u32,
    lock_alpha: u32,
    cover: f32,
    _pad: u32,
}

/// Paper over a whole stroke, on one tile.
#[repr(C)]
#[derive(Clone, Copy, Default, Pod, Zeroable)]
struct SheetUniform {
    from: [f32; 2],
    scale: f32,
    strength: f32,
}

/// Draws the stroke in progress.
///
/// Dabs accumulate in per-tile coverage masks. Each touched tile gets a fresh "live" copy,
/// rebuilt from the untouched original plus the mask, and the canvas shows that copy. So
/// committing is just keeping the live tiles, and the originals are the undo step.
pub struct StrokePass {
    dab_pipeline: RenderPipeline,
    composite_pipeline: RenderPipeline,
    inputs: Inputs,
    /// Stands in for a missing base. Needs an alpha channel: formats without one read as
    /// opaque.
    blank_base: TextureView,
    /// Stands in for a missing tail.
    blank_mask: TextureView,
    instances: Buffer,
    spare_masks: Vec<TextureView>,
    /// For brushes that need more than this. Made when the first one is used.
    rich: Option<RichPass>,
    active: Option<Active>,
}

/// What compositing always needs.
struct Inputs {
    layout: BindGroupLayout,
    paint: Buffer,
    /// Stands in for paper that is not over the whole stroke.
    no_sheet: (Buffer, TextureView),
    repeated: Sampler,
}

impl Inputs {
    /// `views` are the base, the mask, the tail and the selection.
    fn group(
        &self,
        device: &Device,
        sheet: Option<&(Buffer, TextureView)>,
        views: [&TextureView; 4],
    ) -> BindGroup {
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("composite"),
            layout: &self.layout,
            entries: &self.entries(sheet, views),
        })
    }

    fn entries<'a>(
        &'a self,
        sheet: Option<&'a (Buffer, TextureView)>,
        views: [&'a TextureView; 4],
    ) -> Vec<BindGroupEntry<'a>> {
        let [base, mask, tail, selection] = views;
        let (sheet, paper) = sheet.unwrap_or(&self.no_sheet);
        vec![
            BindGroupEntry {
                binding: 0,
                resource: self.paint.as_entire_binding(),
            },
            view_entry(1, base),
            view_entry(2, mask),
            view_entry(3, tail),
            view_entry(4, selection),
            BindGroupEntry {
                binding: 5,
                resource: sheet.as_entire_binding(),
            },
            view_entry(6, paper),
            BindGroupEntry {
                binding: 7,
                resource: BindingResource::Sampler(&self.repeated),
            },
        ]
    }
}

struct Active {
    layer: LayerId,
    /// The most tiles it can cover.
    most: usize,
    /// What the dabs are drawn with.
    tip: BindGroup,
    /// What lies over all of them.
    sheet: Option<(Sheet, TextureView)>,
    /// Whether tiles without paint stay that way.
    existing_only: bool,
    /// Nothing else can be painted on.
    selection: Option<Arc<Selection>>,
    tiles: HashMap<TileCoord, StrokeTile>,
    queued: Vec<Dab>,
    tail: Vec<Dab>,
    /// Tiles showing the previous tail, which has to be wiped.
    tail_shown: Vec<TileCoord>,
    tail_changed: bool,
    /// What the brush does besides covering tiles with one colour.
    rich: Option<Rich>,
}

struct StrokeTile {
    base: Option<TileSlot>,
    live: TileSlot,
    live_view: TextureView,
    base_view: Option<TextureView>,
    mask: TextureView,
    mask_cleared: bool,
    tail_mask: Option<TextureView>,
    selection: TextureView,
    /// Valid until `tail_mask` appears or disappears.
    composite: Option<BindGroup>,
    /// Whether anything but a provisional tail was ever drawn here.
    marked: bool,
    /// Whether `composite` knows of a second brush here.
    has_second: bool,
}

impl StrokePass {
    pub fn new(gpu: &GpuContext, tips: &Tips) -> Self {
        let device = &gpu.device;
        let dab_shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("dabs"),
            source: ShaderSource::Wgsl(
                concat!(include_str!("tip.wgsl"), include_str!("dab.wgsl")).into(),
            ),
        });
        let keep_most = BlendComponent {
            src_factor: BlendFactor::One,
            dst_factor: BlendFactor::OneMinusSrc,
            operation: BlendOperation::Add,
        };
        let dab_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("dabs"),
            bind_group_layouts: &[Some(&tips.layout)],
            immediate_size: 0,
        });
        let dab_pipeline = pipeline(
            device,
            Some(&dab_layout),
            &dab_shader,
            &[Some(VertexBufferLayout {
                array_stride: size_of::<DabInstance>() as u64,
                step_mode: VertexStepMode::Instance,
                attributes: &DabInstance::ATTRIBUTES,
            })],
            PrimitiveTopology::TriangleStrip,
            ColorTargetState {
                format: MASK_FORMAT,
                blend: Some(BlendState {
                    color: keep_most,
                    alpha: BlendComponent::OVER,
                }),
                write_mask: ColorWrites::ALL,
            },
        );
        let composite_shader = device.create_shader_module(include_wgsl!("composite.wgsl"));
        let composite_pipeline = pipeline(
            device,
            None,
            &composite_shader,
            &[],
            PrimitiveTopology::TriangleList,
            TILE_FORMAT.into(),
        );
        Self {
            dab_pipeline,
            inputs: Inputs {
                layout: composite_pipeline.get_bind_group_layout(0),
                no_sheet: (
                    sheet_buffer(gpu, SheetUniform::default()),
                    blank(device, TextureFormat::R8Unorm),
                ),
                repeated: tips.repeated.clone(),
                paint: device.create_buffer(&BufferDescriptor {
                    label: Some("paint"),
                    size: size_of::<PaintUniform>() as u64,
                    usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }),
            },
            composite_pipeline,
            blank_base: blank(device, TILE_FORMAT),
            blank_mask: blank(device, MASK_FORMAT),
            instances: instance_buffer::<DabInstance>(device, 1024),
            spare_masks: Vec::new(),
            rich: None,
            active: None,
        }
    }

    fn set_paint(&self, gpu: &GpuContext, paint: &Paint, target: Target) {
        let (color, cover) = target.color(paint);
        gpu.queue.write_buffer(
            &self.inputs.paint,
            0,
            bytemuck::bytes_of(&PaintUniform {
                color,
                opacity: paint.opacity,
                erase: target.erases(paint) as u32,
                lock_alpha: target.lock_alpha as u32,
                cover,
                _pad: 0,
            }),
        );
    }

    #[expect(clippy::too_many_arguments)]
    pub fn begin(
        &mut self,
        gpu: &GpuContext,
        paint: &Paint,
        tips: &mut Tips,
        pool: &TilePool,
        size: CanvasSize,
        target: Target,
        selection: Option<Arc<Selection>>,
    ) {
        debug_assert!(self.active.is_none());
        self.set_paint(gpu, paint, target);
        let rich = self.begin_rich(gpu, paint, tips, pool, size, target);
        let (tip, paper) = tips.group(gpu, paint.tip.as_ref(), paint.grain.as_ref());
        let is_wet = rich.as_ref().is_some_and(Rich::is_wet);
        self.active = Some(Active {
            layer: target.id,
            most: if is_wet {
                rich::most_tiles(pool)
            } else {
                usize::MAX
            },
            tip,
            sheet: paint.sheet.map(|sheet| (sheet, paper)),
            existing_only: target.erases(paint) || target.lock_alpha,
            selection,
            tiles: HashMap::new(),
            queued: Vec::new(),
            tail: Vec::new(),
            tail_shown: Vec::new(),
            tail_changed: false,
            rich,
        });
    }

    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }

    pub fn add(&mut self, dabs: &[Dab]) {
        if let Some(active) = &mut self.active {
            let dabs: Vec<_> = dabs.iter().filter_map(|dab| active.usable(dab)).collect();
            active.queued.extend(dabs);
        }
    }

    pub fn set_tail(&mut self, dabs: Vec<Dab>) {
        if let Some(active) = &mut self.active {
            let dabs: Vec<_> = dabs.iter().filter_map(|dab| active.usable(dab)).collect();
            if active.tail != dabs {
                active.tail = dabs;
                active.tail_changed = true;
            }
        }
    }

    /// Upper bound on the pool slots the next flush will take.
    pub fn new_tiles_needed(&self, size: CanvasSize) -> usize {
        let Some(active) = &self.active else { return 0 };
        active
            .queued
            .iter()
            .chain(&active.tail)
            .filter(|dab| dab.kind == DabKind::Paint)
            .flat_map(|dab| touched_tiles(dab, size))
            .filter(|coord| !active.tiles.contains_key(coord) && active.can_paint(*coord))
            .collect::<HashSet<_>>()
            .len()
            .min(active.most.saturating_sub(active.tiles.len()))
    }

    pub fn flush(
        &mut self,
        gpu: &GpuContext,
        size: CanvasSize,
        masks: &mut Masks,
        pool: &mut TilePool,
        tiles: &mut LayerTiles,
    ) {
        let Some(active) = &mut self.active else {
            return;
        };
        if active.queued.is_empty() && !active.tail_changed {
            return;
        }
        if active.rich.is_some() {
            self.flush_rich(gpu, size, masks, pool, tiles);
            return;
        }
        let mut instances = Vec::new();
        if active.sheet.is_some() {
            // Not a second time.
            let dabs = active.queued.iter_mut().chain(&mut active.tail);
            dabs.for_each(|dab| dab.grain = 0.0);
        }
        let touched = |dab: &Dab| touched_tiles(dab, size);
        let dabs = bin(&active.queued, touched, &mut instances, DabInstance::new);
        let tail = bin(&active.tail, touched, &mut instances, DabInstance::new);
        active.queued.clear();
        active.tail_changed = false;

        // Ordered, so that running out of tiles is at least deterministic.
        let mut dirty: BTreeSet<TileCoord> = dabs.keys().chain(tail.keys()).copied().collect();
        dirty.extend(active.tail_shown.drain(..));
        active.tail_shown.extend(tail.keys());
        let is_used = |coord: &TileCoord| dabs.contains_key(coord) || tail.contains_key(coord);
        let closed = active.make_room(&mut dirty, is_used, pool, tiles);
        self.spare_masks.extend(closed);

        let needed = std::mem::size_of_val(instances.as_slice()) as u64;
        if self.instances.size() < needed {
            self.instances = instance_buffer::<DabInstance>(
                &gpu.device,
                instances.len().next_power_of_two() as u64,
            );
        }
        gpu.queue
            .write_buffer(&self.instances, 0, bytemuck::cast_slice(&instances));

        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        for coord in dirty {
            let id = TileId {
                layer: active.layer,
                coord,
            };
            let spare = &mut self.spare_masks;
            if !active.open(gpu, coord, masks, pool, tiles, || {
                take_mask(spare, &gpu.device)
            }) {
                continue;
            }
            let tile = active.tiles.get_mut(&coord).unwrap();
            let mut stamp = |view: &TextureView, clear: bool, range: Range<u32>| {
                let load = if clear {
                    LoadOp::Clear(Color::TRANSPARENT)
                } else {
                    LoadOp::Load
                };
                let mut pass = begin_pass(&mut encoder, "dabs", view, load);
                pass.set_pipeline(&self.dab_pipeline);
                pass.set_bind_group(0, &active.tip, &[]);
                pass.set_vertex_buffer(0, self.instances.slice(..));
                pass.draw(0..4, range);
            };
            if let Some(range) = dabs.get(&coord) {
                stamp(&tile.mask, !tile.mask_cleared, range.clone());
                tile.mask_cleared = true;
                tile.marked = true;
            } else if !tile.mask_cleared {
                // Recycled masks still hold an older stroke.
                stamp(&tile.mask, true, 0..0);
                tile.mask_cleared = true;
            }
            if tail.contains_key(&coord) != tile.tail_mask.is_some() {
                tile.composite = None;
            }
            if let Some(range) = tail.get(&coord) {
                let mask = tile
                    .tail_mask
                    .get_or_insert_with(|| take_mask(&mut self.spare_masks, &gpu.device));
                stamp(mask, true, range.clone());
            } else {
                self.spare_masks.extend(tile.tail_mask.take());
            }

            let bind_group = tile.composite.get_or_insert_with(|| {
                let sheet = sheet_on(gpu, active.sheet.as_ref(), coord);
                self.inputs.group(
                    &gpu.device,
                    sheet.as_ref(),
                    [
                        tile.base_view.as_ref().unwrap_or(&self.blank_base),
                        &tile.mask,
                        tile.tail_mask.as_ref().unwrap_or(&self.blank_mask),
                        &tile.selection,
                    ],
                )
            });
            composite(
                &mut encoder,
                &self.composite_pipeline,
                bind_group,
                &tile.live_view,
            );
            tiles.repainted(id, tile.live);
        }
        gpu.queue.submit([encoder.finish()]);
    }

    /// Paint evenly on a whole region. Returns what each changed tile held before, or changes
    /// nothing if there is no memory for it.
    #[expect(clippy::too_many_arguments)]
    pub fn fill(
        &self,
        gpu: &GpuContext,
        paint: &Paint,
        target: Target,
        region: &Arc<Selection>,
        masks: &mut Masks,
        pool: &mut TilePool,
        tiles: &mut LayerTiles,
        history: &mut History,
    ) -> Result<Vec<(TileId, Option<TileSlot>)>, PoolFull> {
        debug_assert!(self.active.is_none());
        self.set_paint(gpu, paint, target);
        let (erase, lock_alpha) = (target.erases(paint), target.lock_alpha);
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        let mut painted = Vec::new();
        for (coord, coverage) in region.tiles() {
            let id = TileId {
                layer: target.id,
                coord,
            };
            let base = tiles.get(id);
            if base.is_none() && (erase || lock_alpha) {
                continue;
            }
            if erase && paint.opacity >= 1.0 && !lock_alpha && *coverage == Coverage::Full {
                painted.push((id, None));
                continue;
            }
            let slot = match history.alloc(gpu, pool) {
                Ok(slot) => slot,
                Err(full) => {
                    let slots = painted.into_iter().filter_map(|(_, slot)| slot);
                    slots.for_each(|slot| pool.release(slot));
                    return Err(full);
                }
            };
            let base_view = base.map(|slot| pool.level_view(slot, 0));
            let selection = masks.view(gpu, region, coord).expect("it is in the region");
            let group = self.inputs.group(
                &gpu.device,
                None,
                [
                    base_view.as_ref().unwrap_or(&self.blank_base),
                    &masks.full,
                    &self.blank_mask,
                    &selection,
                ],
            );
            let target = pool.level_view(slot, 0);
            composite(&mut encoder, &self.composite_pipeline, &group, &target);
            painted.push((id, Some(slot)));
        }
        gpu.queue.submit([encoder.finish()]);
        let replaced = painted.into_iter().map(|(id, slot)| {
            let old = tiles.set(id, slot);
            if let Some(slot) = slot {
                tiles.repainted(id, slot);
            }
            (id, old)
        });
        Ok(replaced.collect())
    }

    /// End the stroke. When keeping it, returns what each changed tile held before.
    pub fn finish(
        &mut self,
        keep: bool,
        pool: &mut TilePool,
        tiles: &mut LayerTiles,
    ) -> Vec<(TileId, Option<TileSlot>)> {
        let Some(active) = self.active.take() else {
            return Vec::new();
        };
        let mut replaced = Vec::new();
        let is_wet = active.rich.as_ref().is_some_and(Rich::is_wet);
        for (coord, tile) in active.tiles {
            let id = TileId {
                layer: active.layer,
                coord,
            };
            let both = std::iter::once(tile.mask).chain(tile.tail_mask);
            match &mut self.rich {
                Some(rich) if is_wet => rich.keep_spare(both),
                _ => self.spare_masks.extend(both),
            }
            if keep && tile.marked {
                replaced.push((id, tile.base));
                continue;
            }
            tiles.set(id, tile.base);
            pool.release(tile.live);
        }
        if let Some(rich) = active.rich {
            self.spare_masks.extend(rich.into_masks());
            self.spare_masks.truncate(MAX_SPARE_MASKS);
        }
        replaced
    }
}

impl Active {
    /// `None` for dabs that do nothing here, like those that pick up paint on a mask.
    fn usable(&self, dab: &Dab) -> Option<Dab> {
        let rich = self.rich.as_ref();
        let is_wet = rich.is_some_and(Rich::is_wet);
        let used = match dab.kind {
            DabKind::Paint => true,
            DabKind::Second => rich.is_some_and(Rich::has_second),
            DabKind::Pickup => is_wet,
        };
        let mut dab = *dab;
        if !is_wet && dab.dry > 0.0 {
            dab.flow *= 1.0 - dab.dry;
        }
        used.then_some(dab)
    }

    /// If there are not enough tiles for this frame, give back those that only a tail was on that
    /// is somewhere else now. Shapes leave many while they are pulled out. Returns their masks.
    fn make_room(
        &mut self,
        dirty: &mut BTreeSet<TileCoord>,
        is_used: impl Fn(&TileCoord) -> bool,
        pool: &mut TilePool,
        tiles: &mut LayerTiles,
    ) -> Vec<TextureView> {
        let new = |coord: &&TileCoord| is_used(coord) && !self.tiles.contains_key(coord);
        let needed = dirty.iter().filter(new).count();
        let room = self.most.saturating_sub(self.tiles.len());
        if needed <= room.min(pool.available()) {
            return Vec::new();
        }
        let left = |coord: &TileCoord, tile: &mut StrokeTile| !tile.marked && !is_used(coord);
        let mut masks = Vec::new();
        for (coord, tile) in self.tiles.extract_if(left) {
            let id = TileId {
                layer: self.layer,
                coord,
            };
            tiles.set(id, tile.base);
            pool.release(tile.live);
            masks.push(tile.mask);
            masks.extend(tile.tail_mask);
            dirty.remove(&coord);
        }
        masks
    }

    /// Have a tile ready to be painted on. Returns false if that is not possible.
    fn open(
        &mut self,
        gpu: &GpuContext,
        coord: TileCoord,
        masks: &mut Masks,
        pool: &mut TilePool,
        tiles: &mut LayerTiles,
        mask: impl FnOnce() -> TextureView,
    ) -> bool {
        if self.tiles.contains_key(&coord) {
            return true;
        }
        let selection = match &self.selection {
            None => masks.full.clone(),
            Some(selection) => match masks.view(gpu, selection, coord) {
                Some(view) => view,
                None => return false,
            },
        };
        let id = TileId {
            layer: self.layer,
            coord,
        };
        let base = tiles.get(id);
        if self.existing_only && base.is_none() {
            return false;
        }
        if self.tiles.len() >= self.most {
            pool.stroke_cut = true;
            return false;
        }
        let Ok(live) = pool.alloc(&gpu.device) else {
            log::error!("out of tile memory, part of the stroke is missing");
            return false;
        };
        tiles.set(id, Some(live));
        self.tiles.insert(
            coord,
            StrokeTile {
                base,
                live,
                live_view: pool.level_view(live, 0),
                base_view: base.map(|slot| pool.level_view(slot, 0)),
                mask: mask(),
                mask_cleared: false,
                tail_mask: None,
                selection,
                composite: None,
                marked: false,
                has_second: false,
            },
        );
        true
    }

    fn can_paint(&self, coord: TileCoord) -> bool {
        let selection = self.selection.as_ref();
        selection.is_none_or(|s| s.coverage(coord).is_some())
    }
}

/// The paper over one tile.
fn sheet_on(
    gpu: &GpuContext,
    sheet: Option<&(Sheet, TextureView)>,
    coord: TileCoord,
) -> Option<(Buffer, TextureView)> {
    let (sheet, paper) = sheet?;
    let scale = sheet.scale.max(1.0);
    let uniform = SheetUniform {
        // Small numbers, for the sake of precision.
        from: coord.origin().map(|v| v as f32 % scale),
        scale,
        strength: sheet.strength,
    };
    Some((sheet_buffer(gpu, uniform), paper.clone()))
}

fn sheet_buffer(gpu: &GpuContext, sheet: SheetUniform) -> Buffer {
    let buffer = gpu.device.create_buffer(&BufferDescriptor {
        label: Some("sheet"),
        size: size_of::<SheetUniform>() as u64,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    gpu.queue
        .write_buffer(&buffer, 0, bytemuck::bytes_of(&sheet));
    buffer
}

fn composite(
    encoder: &mut CommandEncoder,
    pipeline: &RenderPipeline,
    group: &BindGroup,
    target: &TextureView,
) {
    let clear = LoadOp::Clear(Color::TRANSPARENT);
    let mut pass = begin_pass(encoder, "composite", target, clear);
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, group, &[]);
    pass.draw(0..3, 0..1);
}

/// Tiles whose pixels the dab can reach.
pub fn touched_tiles(dab: &Dab, size: CanvasSize) -> impl Iterator<Item = TileCoord> + use<> {
    let (cols, rows) = size.tile_counts();
    let reach = dab.reach();
    let range = |center: f32, count: u32| {
        let tile = TILE_SIZE as f32;
        // Negative floats saturate to 0 in `as u32`.
        let start = ((center - reach) / tile).floor() as u32;
        let end = ((center + reach) / tile).ceil() as u32;
        start.min(count)..end.min(count)
    };
    let xs = range(dab.pos.x, cols);
    range(dab.pos.y, rows).flat_map(move |y| xs.clone().map(move |x| TileCoord { x, y }))
}

/// Sort dabs by tile, in drawing order, and append what `make` makes of them to `out`.
fn bin<D, I, T: Iterator<Item = TileCoord>>(
    dabs: &[D],
    touched: impl Fn(&D) -> T,
    out: &mut Vec<I>,
    make: impl Fn(&D, TileCoord) -> I,
) -> HashMap<TileCoord, Range<u32>> {
    let mut per_tile: HashMap<TileCoord, Vec<I>> = HashMap::new();
    for dab in dabs {
        for coord in touched(dab) {
            per_tile.entry(coord).or_default().push(make(dab, coord));
        }
    }
    per_tile
        .into_iter()
        .map(|(coord, instances)| {
            let start = out.len() as u32;
            out.extend(instances);
            (coord, start..out.len() as u32)
        })
        .collect()
}

pub fn view_entry(binding: u32, view: &TextureView) -> BindGroupEntry<'_> {
    BindGroupEntry {
        binding,
        resource: BindingResource::TextureView(view),
    }
}

pub fn begin_pass<'a>(
    encoder: &'a mut CommandEncoder,
    label: &str,
    view: &TextureView,
    load: LoadOp<Color>,
) -> RenderPass<'a> {
    encoder.begin_render_pass(&RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: Operations {
                load,
                store: StoreOp::Store,
            },
        })],
        ..Default::default()
    })
}

fn take_mask(spare: &mut Vec<TextureView>, device: &Device) -> TextureView {
    take_mask_of(spare, device, MASK_FORMAT)
}

fn take_mask_of(
    spare: &mut Vec<TextureView>,
    device: &Device,
    format: TextureFormat,
) -> TextureView {
    spare.pop().unwrap_or_else(|| {
        texture(
            device,
            TILE_SIZE,
            format,
            TextureUsages::TEXTURE_BINDING | TextureUsages::RENDER_ATTACHMENT,
        )
        .create_view(&Default::default())
    })
}

/// Textures start out zeroed, and nothing ever writes to this one.
pub fn blank(device: &Device, format: TextureFormat) -> TextureView {
    texture(device, 1, format, TextureUsages::TEXTURE_BINDING).create_view(&Default::default())
}

fn texture(device: &Device, size: u32, format: TextureFormat, usage: TextureUsages) -> Texture {
    device.create_texture(&TextureDescriptor {
        label: Some("stroke"),
        size: Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
    })
}

fn instance_buffer<I>(device: &Device, count: u64) -> Buffer {
    device.create_buffer(&BufferDescriptor {
        label: Some("dabs"),
        size: count * size_of::<I>() as u64,
        usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

pub fn pipeline(
    device: &Device,
    layout: Option<&PipelineLayout>,
    module: &ShaderModule,
    buffers: &[Option<VertexBufferLayout<'_>>],
    topology: PrimitiveTopology,
    target: ColorTargetState,
) -> RenderPipeline {
    let entries = ["vs", "fs"];
    pipeline_with(device, layout, module, entries, buffers, topology, target)
}

/// The same with other names than usual for its two functions.
fn pipeline_with(
    device: &Device,
    layout: Option<&PipelineLayout>,
    module: &ShaderModule,
    [vertex, fragment]: [&str; 2],
    buffers: &[Option<VertexBufferLayout<'_>>],
    topology: PrimitiveTopology,
    target: ColorTargetState,
) -> RenderPipeline {
    device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some("stroke"),
        layout,
        vertex: VertexState {
            module,
            entry_point: Some(vertex),
            compilation_options: Default::default(),
            buffers,
        },
        primitive: PrimitiveState {
            topology,
            ..Default::default()
        },
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(FragmentState {
            module,
            entry_point: Some(fragment),
            compilation_options: Default::default(),
            targets: &[Some(target)],
        }),
        multiview_mask: None,
        cache: None,
    })
}
