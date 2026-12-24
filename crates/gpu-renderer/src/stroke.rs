use crate::GpuContext;
use crate::history::History;
use crate::layer_tiles::LayerTiles;
use crate::masks::Masks;
use crate::tile_pool::{PoolFull, TILE_FORMAT, TilePool, TileSlot};
use brush_engine::{Dab, Paint, TipImage};
use bytemuck::{Pod, Zeroable};
use core_engine::{CanvasSize, Coverage, Layer, LayerId, Selection, TILE_SIZE, TileCoord, TileId};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;
use wgpu::*;

/// Low-flow brushes build up in steps far finer than 8 bits can hold.
const MASK_FORMAT: TextureFormat = TextureFormat::R16Float;
/// Tip images kept on the GPU, at most 1.4 MB each.
const MAX_TIPS: usize = 16;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct DabInstance {
    center: [f32; 2],
    radii: [f32; 2],
    axis: [f32; 2],
    hardness: f32,
    flow: f32,
    grain: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct PaintUniform {
    color: [f32; 3],
    opacity: f32,
    erase: u32,
    lock_alpha: u32,
    _pad: [u32; 2],
}

/// Draws the stroke in progress.
///
/// Dabs accumulate in per-tile coverage masks. Each touched tile gets a fresh "live" copy,
/// rebuilt from the untouched original plus the mask, and the canvas shows that copy. So
/// committing is just keeping the live tiles, and the originals are the undo step.
pub struct StrokePass {
    dab_pipeline: RenderPipeline,
    grain: TextureView,
    tip_sampler: Sampler,
    /// For brushes without an image.
    no_tip: BindGroup,
    /// Most recently used last.
    tips: Vec<(Arc<TipImage>, BindGroup)>,
    composite_pipeline: RenderPipeline,
    composite_layout: BindGroupLayout,
    paint_buffer: Buffer,
    /// Stands in for a missing base. Needs an alpha channel: formats without one read as
    /// opaque.
    blank_base: TextureView,
    /// Stands in for a missing tail.
    blank_mask: TextureView,
    instances: Buffer,
    spare_masks: Vec<TextureView>,
    active: Option<Active>,
}

struct Active {
    layer: LayerId,
    /// What the dabs are drawn with.
    tip: BindGroup,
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
}

impl StrokePass {
    pub fn new(gpu: &GpuContext) -> Self {
        let device = &gpu.device;
        let dab_shader = device.create_shader_module(include_wgsl!("dab.wgsl"));
        let keep_most = BlendComponent {
            src_factor: BlendFactor::One,
            dst_factor: BlendFactor::OneMinusSrc,
            operation: BlendOperation::Add,
        };
        let dab_pipeline = pipeline(
            device,
            &dab_shader,
            &[Some(VertexBufferLayout {
                array_stride: size_of::<DabInstance>() as u64,
                step_mode: VertexStepMode::Instance,
                attributes: &vertex_attr_array![
                    0 => Float32x2, 1 => Float32x2, 2 => Float32x2, 3 => Float32x3
                ],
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
            &composite_shader,
            &[],
            PrimitiveTopology::TriangleList,
            TILE_FORMAT.into(),
        );
        let grain = grain_texture(gpu);
        let tip_sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("brush tip"),
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            mipmap_filter: MipmapFilterMode::Linear,
            ..Default::default()
        });
        let blank_tip = blank(device, TextureFormat::R8Unorm);
        let no_tip = tip_group(device, &dab_pipeline, &grain, &blank_tip, &tip_sampler);
        Self {
            dab_pipeline,
            grain,
            tip_sampler,
            no_tip,
            tips: Vec::new(),
            composite_layout: composite_pipeline.get_bind_group_layout(0),
            composite_pipeline,
            paint_buffer: device.create_buffer(&BufferDescriptor {
                label: Some("paint"),
                size: size_of::<PaintUniform>() as u64,
                usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            blank_base: blank(device, TILE_FORMAT),
            blank_mask: blank(device, MASK_FORMAT),
            instances: instance_buffer(device, 1024),
            spare_masks: Vec::new(),
            active: None,
        }
    }

    fn set_paint(&self, gpu: &GpuContext, paint: &Paint, lock_alpha: bool) {
        gpu.queue.write_buffer(
            &self.paint_buffer,
            0,
            bytemuck::bytes_of(&PaintUniform {
                color: paint.color,
                opacity: paint.opacity,
                erase: paint.erase as u32,
                lock_alpha: lock_alpha as u32,
                _pad: [0; 2],
            }),
        );
    }

    pub fn begin(
        &mut self,
        gpu: &GpuContext,
        paint: Paint,
        layer: &Layer,
        selection: Option<Arc<Selection>>,
    ) {
        debug_assert!(self.active.is_none());
        self.set_paint(gpu, &paint, layer.lock_alpha);
        let tip = match &paint.tip {
            Some(image) => self.tip(gpu, image),
            None => self.no_tip.clone(),
        };
        self.active = Some(Active {
            layer: layer.id,
            tip,
            existing_only: paint.erase || layer.lock_alpha,
            selection,
            tiles: HashMap::new(),
            queued: Vec::new(),
            tail: Vec::new(),
            tail_shown: Vec::new(),
            tail_changed: false,
        });
    }

    fn tip(&mut self, gpu: &GpuContext, image: &Arc<TipImage>) -> BindGroup {
        let known = self
            .tips
            .iter()
            .position(|(tip, _)| Arc::ptr_eq(tip, image));
        let entry = match known {
            Some(index) => self.tips.remove(index),
            None => {
                let view = tip_texture(gpu, image);
                let device = &gpu.device;
                let sampler = &self.tip_sampler;
                let group = tip_group(device, &self.dab_pipeline, &self.grain, &view, sampler);
                (image.clone(), group)
            }
        };
        if self.tips.len() == MAX_TIPS {
            self.tips.remove(0);
        }
        let group = entry.1.clone();
        self.tips.push(entry);
        group
    }

    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }

    pub fn add(&mut self, dabs: &[Dab]) {
        if let Some(active) = &mut self.active {
            active.queued.extend_from_slice(dabs);
        }
    }

    pub fn set_tail(&mut self, dabs: Vec<Dab>) {
        if let Some(active) = &mut self.active
            && active.tail != dabs
        {
            active.tail = dabs;
            active.tail_changed = true;
        }
    }

    /// Upper bound on the pool slots the next flush will take.
    pub fn new_tiles_needed(&self, size: CanvasSize) -> usize {
        let Some(active) = &self.active else { return 0 };
        active
            .queued
            .iter()
            .chain(&active.tail)
            .flat_map(|dab| touched_tiles(dab, size))
            .filter(|coord| !active.tiles.contains_key(coord) && active.can_paint(*coord))
            .collect::<HashSet<_>>()
            .len()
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
        let mut instances = Vec::new();
        let dabs = bin(&active.queued, size, &mut instances);
        let tail = bin(&active.tail, size, &mut instances);
        active.queued.clear();
        active.tail_changed = false;

        // Ordered, so that running out of tiles is at least deterministic.
        let mut dirty: BTreeSet<TileCoord> = dabs.keys().chain(tail.keys()).copied().collect();
        dirty.extend(active.tail_shown.drain(..));
        active.tail_shown.extend(tail.keys());

        let needed = std::mem::size_of_val(instances.as_slice()) as u64;
        if self.instances.size() < needed {
            self.instances =
                instance_buffer(&gpu.device, instances.len().next_power_of_two() as u64);
        }
        gpu.queue
            .write_buffer(&self.instances, 0, bytemuck::cast_slice(&instances));

        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        for coord in dirty {
            let id = TileId {
                layer: active.layer,
                coord,
            };
            if !active.tiles.contains_key(&coord) {
                let selection = match &active.selection {
                    None => masks.full.clone(),
                    Some(selection) => match masks.view(gpu, selection, coord) {
                        Some(view) => view,
                        None => continue,
                    },
                };
                let base = tiles.get(id);
                if active.existing_only && base.is_none() {
                    continue;
                }
                let Ok(live) = pool.alloc(&gpu.device) else {
                    log::error!("out of tile memory, part of the stroke is missing");
                    continue;
                };
                tiles.set(id, Some(live));
                active.tiles.insert(
                    coord,
                    StrokeTile {
                        base,
                        live,
                        live_view: pool.level_view(live, 0),
                        base_view: base.map(|slot| pool.level_view(slot, 0)),
                        mask: take_mask(&mut self.spare_masks, &gpu.device),
                        mask_cleared: false,
                        tail_mask: None,
                        selection,
                        composite: None,
                        marked: false,
                    },
                );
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
                composite_group(
                    &gpu.device,
                    &self.composite_layout,
                    &self.paint_buffer,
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
        lock_alpha: bool,
        layer: LayerId,
        region: &Arc<Selection>,
        masks: &mut Masks,
        pool: &mut TilePool,
        tiles: &mut LayerTiles,
        history: &mut History,
    ) -> Result<Vec<(TileId, Option<TileSlot>)>, PoolFull> {
        debug_assert!(self.active.is_none());
        self.set_paint(gpu, paint, lock_alpha);
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        let mut painted = Vec::new();
        for (coord, coverage) in region.tiles() {
            let id = TileId { layer, coord };
            let base = tiles.get(id);
            if base.is_none() && (paint.erase || lock_alpha) {
                continue;
            }
            if paint.erase && paint.opacity >= 1.0 && !lock_alpha && *coverage == Coverage::Full {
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
            let group = composite_group(
                &gpu.device,
                &self.composite_layout,
                &self.paint_buffer,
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
        for (coord, tile) in active.tiles {
            let id = TileId {
                layer: active.layer,
                coord,
            };
            self.spare_masks.push(tile.mask);
            self.spare_masks.extend(tile.tail_mask);
            if keep && tile.marked {
                replaced.push((id, tile.base));
                continue;
            }
            tiles.set(id, tile.base);
            pool.release(tile.live);
        }
        replaced
    }
}

impl Active {
    fn can_paint(&self, coord: TileCoord) -> bool {
        let selection = self.selection.as_ref();
        selection.is_none_or(|s| s.coverage(coord).is_some())
    }
}

/// `views` are the base, the mask, the tail and the selection.
fn composite_group(
    device: &Device,
    layout: &BindGroupLayout,
    paint: &Buffer,
    views: [&TextureView; 4],
) -> BindGroup {
    let [base, mask, tail, selection] = views;
    device.create_bind_group(&BindGroupDescriptor {
        label: Some("composite"),
        layout,
        entries: &[
            BindGroupEntry {
                binding: 0,
                resource: paint.as_entire_binding(),
            },
            view_entry(1, base),
            view_entry(2, mask),
            view_entry(3, tail),
            view_entry(4, selection),
        ],
    })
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
fn touched_tiles(dab: &Dab, size: CanvasSize) -> impl Iterator<Item = TileCoord> + use<> {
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

/// Sort dabs by tile, in drawing order, and append them to `out` in tile-local coordinates.
fn bin(
    dabs: &[Dab],
    size: CanvasSize,
    out: &mut Vec<DabInstance>,
) -> HashMap<TileCoord, Range<u32>> {
    let mut per_tile: HashMap<TileCoord, Vec<DabInstance>> = HashMap::new();
    for dab in dabs {
        for coord in touched_tiles(dab, size) {
            let [x, y] = coord.origin();
            per_tile.entry(coord).or_default().push(DabInstance {
                center: [dab.pos.x - x as f32, dab.pos.y - y as f32],
                radii: dab.radii.to_array(),
                axis: [dab.angle.cos(), dab.angle.sin()],
                hardness: if dab.image { -1.0 } else { dab.hardness },
                flow: dab.flow,
                grain: dab.grain,
            });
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

fn tip_group(
    device: &Device,
    pipeline: &RenderPipeline,
    grain: &TextureView,
    tip: &TextureView,
    sampler: &Sampler,
) -> BindGroup {
    device.create_bind_group(&BindGroupDescriptor {
        label: Some("brush tip"),
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[
            view_entry(0, grain),
            view_entry(1, tip),
            BindGroupEntry {
                binding: 2,
                resource: BindingResource::Sampler(sampler),
            },
        ],
    })
}

fn tip_texture(gpu: &GpuContext, image: &TipImage) -> TextureView {
    let extent = |side| Extent3d {
        width: side,
        height: side,
        depth_or_array_layers: 1,
    };
    let texture = gpu.device.create_texture(&TextureDescriptor {
        label: Some("brush tip"),
        size: extent(image.side()),
        mip_level_count: image.levels().len() as u32,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TextureFormat::R8Unorm,
        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
        view_formats: &[],
    });
    for (level, pixels) in image.levels().iter().enumerate() {
        let side = image.side() >> level;
        gpu.queue.write_texture(
            TexelCopyTextureInfo {
                mip_level: level as u32,
                ..texture.as_image_copy()
            },
            pixels,
            TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(side),
                rows_per_image: None,
            },
            extent(side),
        );
    }
    texture.create_view(&Default::default())
}

fn view_entry(binding: u32, view: &TextureView) -> BindGroupEntry<'_> {
    BindGroupEntry {
        binding,
        resource: BindingResource::TextureView(view),
    }
}

fn begin_pass<'a>(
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
    spare.pop().unwrap_or_else(|| {
        texture(
            device,
            TILE_SIZE,
            MASK_FORMAT,
            TextureUsages::TEXTURE_BINDING | TextureUsages::RENDER_ATTACHMENT,
        )
        .create_view(&Default::default())
    })
}

/// Textures start out zeroed, and nothing ever writes to this one.
fn blank(device: &Device, format: TextureFormat) -> TextureView {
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

fn instance_buffer(device: &Device, count: u64) -> Buffer {
    device.create_buffer(&BufferDescriptor {
        label: Some("dabs"),
        size: count * size_of::<DabInstance>() as u64,
        usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn pipeline(
    device: &Device,
    module: &ShaderModule,
    buffers: &[Option<VertexBufferLayout<'_>>],
    topology: PrimitiveTopology,
    target: ColorTargetState,
) -> RenderPipeline {
    device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some("stroke"),
        layout: None,
        vertex: VertexState {
            module,
            entry_point: Some("vs"),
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
            entry_point: Some("fs"),
            compilation_options: Default::default(),
            targets: &[Some(target)],
        }),
        multiview_mask: None,
        cache: None,
    })
}

/// Paper texture: three octaves of noise that repeat every 256 pixels.
fn grain_texture(gpu: &GpuContext) -> TextureView {
    let hash = |x: u32, y: u32, octave: u32| {
        let mut h = x.wrapping_mul(0x9E37_79B1) ^ y.wrapping_mul(0x85EB_CA77) ^ (octave << 13);
        h = (h ^ (h >> 15)).wrapping_mul(0x2C1B_3C6D);
        h = (h ^ (h >> 12)).wrapping_mul(0x297A_2D39);
        ((h ^ (h >> 15)) & 0xFFFF) as f32 / 65535.0
    };
    let noise = |x: u32, y: u32, cell: u32| {
        let (cx, cy) = (x / cell, y / cell);
        let (fx, fy) = (
            (x % cell) as f32 / cell as f32,
            (y % cell) as f32 / cell as f32,
        );
        let at = |dx, dy| {
            let cells = TILE_SIZE / cell;
            hash((cx + dx) % cells, (cy + dy) % cells, cell)
        };
        let top = at(0, 0) * (1.0 - fx) + at(1, 0) * fx;
        let bottom = at(0, 1) * (1.0 - fx) + at(1, 1) * fx;
        top * (1.0 - fy) + bottom * fy
    };
    let pixels: Vec<u8> = (0..TILE_SIZE * TILE_SIZE)
        .map(|i| {
            let (x, y) = (i % TILE_SIZE, i / TILE_SIZE);
            let v = 0.35 * noise(x, y, 1) + 0.4 * noise(x, y, 2) + 0.25 * noise(x, y, 4);
            (v * 255.0) as u8
        })
        .collect();
    let texture = texture(
        &gpu.device,
        TILE_SIZE,
        TextureFormat::R8Unorm,
        TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
    );
    gpu.queue.write_texture(
        texture.as_image_copy(),
        &pixels,
        TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(TILE_SIZE),
            rows_per_image: None,
        },
        texture.size(),
    );
    texture.create_view(&Default::default())
}
