use crate::GpuContext;
use crate::layer_tiles::{LayerTiles, Target};
use crate::masks::Masks;
use crate::stroke::{begin_pass, pipeline, touched_tiles, view_entry};
use crate::tile_pool::{TILE_FORMAT, TilePool, TileSlot};
use crate::tips::{DabInstance, IMAGE, Tips};
use brush_engine::{Dab, Smear, SmearKind};
use bytemuck::{Pod, Zeroable};
use core_engine::{CanvasSize, LayerId, Selection, TILE_SIZE, TileCoord, TileId};
use glam::{IVec2, Vec2};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use wgpu::*;

/// Of the picture of what is under a dab.
const MAX_SIDE: u32 = 2048;
/// Dabs that reach farther are drawn smaller, to leave room around them in the picture.
const MAX_REACH: f32 = 900.0;
/// Paint is softened as much as asked for after this part of the diameter.
const BLUR_LENGTH: f32 = 0.25;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Instance {
    dab: DabInstance,
    shift: [f32; 2],
    amount: f32,
    radius: f32,
    offset: [f32; 2],
    lock_alpha: f32,
    _unused: f32,
    bounds: [f32; 4],
}

/// Smudges and blurs the paint on a layer while a stroke goes over it.
///
/// Every dab works on what the ones before it left behind, so each of them first copies its
/// surroundings and then draws on the tiles. These are copies, as in
/// [`StrokePass`](crate::stroke::StrokePass).
pub struct SmearPass {
    pipeline: RenderPipeline,
    layout: BindGroupLayout,
    before: Option<(Texture, TextureView)>,
    /// Stands in for tiles without paint.
    empty_tile: Texture,
    instances: Buffer,
    active: Option<Active>,
}

struct Active {
    layer: LayerId,
    lock_alpha: bool,
    kind: SmearKind,
    strength: f32,
    tip: BindGroup,
    selection: Option<Arc<Selection>>,
    tiles: HashMap<TileCoord, SmearTile>,
    queued: Vec<Dab>,
}

struct SmearTile {
    base: Option<TileSlot>,
    live: TileSlot,
    view: TextureView,
    selection: TextureView,
    /// Valid until `before` is replaced.
    group: Option<BindGroup>,
}

/// One dab, ready to draw.
struct Step {
    /// Part of the canvas to copy.
    from: IVec2,
    to: IVec2,
    /// With what to draw there.
    tiles: Vec<(TileCoord, u32)>,
}

impl SmearPass {
    pub fn new(gpu: &GpuContext, tips: &Tips) -> Self {
        let device = &gpu.device;
        let shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("smear"),
            source: ShaderSource::Wgsl(
                concat!(include_str!("tip.wgsl"), include_str!("smear.wgsl")).into(),
            ),
        });
        let image = |binding| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::FRAGMENT,
            ty: IMAGE,
            count: None,
        };
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("smear"),
            entries: &[image(0), image(1)],
        });
        let both = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("smear"),
            bind_group_layouts: &[Some(&tips.layout), Some(&layout)],
            immediate_size: 0,
        });
        let more = vertex_attr_array![6 => Float32x4, 7 => Float32x4, 8 => Float32x4].map(|a| {
            VertexAttribute {
                offset: a.offset + size_of::<DabInstance>() as u64,
                ..a
            }
        });
        let attributes = [DabInstance::ATTRIBUTES.as_slice(), &more].concat();
        let pipeline = pipeline(
            device,
            Some(&both),
            &shader,
            &[Some(VertexBufferLayout {
                array_stride: size_of::<Instance>() as u64,
                step_mode: VertexStepMode::Instance,
                attributes: &attributes,
            })],
            PrimitiveTopology::TriangleStrip,
            TILE_FORMAT.into(),
        );
        Self {
            pipeline,
            layout,
            before: None,
            empty_tile: picture(device, TILE_SIZE, TextureUsages::COPY_SRC),
            instances: instance_buffer(device, 256),
            active: None,
        }
    }

    pub fn begin(
        &mut self,
        gpu: &GpuContext,
        smear: &Smear,
        tips: &mut Tips,
        target: Target,
        selection: Option<Arc<Selection>>,
    ) {
        debug_assert!(self.active.is_none());
        self.active = Some(Active {
            layer: target.id,
            lock_alpha: target.lock_alpha,
            kind: smear.kind,
            strength: smear.strength.clamp(0.0, 1.0),
            tip: tips.group(gpu, smear.tip.as_ref(), smear.grain.as_ref()).0,
            selection,
            tiles: HashMap::new(),
            queued: Vec::new(),
        });
    }

    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }

    pub fn add(&mut self, dabs: &[Dab]) {
        if let Some(active) = &mut self.active {
            active.queued.extend_from_slice(dabs);
        }
    }

    /// Upper bound on the pool slots the next flush will take.
    pub fn new_tiles_needed(&self, size: CanvasSize) -> usize {
        let Some(active) = &self.active else { return 0 };
        active
            .queued
            .iter()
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
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        let mut instances = Vec::new();
        let mut steps = Vec::new();
        for dab in std::mem::take(&mut active.queued) {
            let Some(plan) = active.plan(&dab, size) else {
                continue;
            };
            let mut step = Step {
                from: plan.from,
                to: plan.to,
                tiles: Vec::new(),
            };
            let layer = active.layer;
            let is_painted = |coord| tiles.get(TileId { layer, coord }).is_some();
            if !step.sources().any(is_painted) {
                continue;
            }
            for coord in touched_tiles(&plan.dab, size) {
                if !active.tiles.contains_key(&coord) {
                    let id = TileId { layer, coord };
                    let base = tiles.get(id);
                    if active.lock_alpha && base.is_none() {
                        continue;
                    }
                    let selection = match &active.selection {
                        None => masks.full.clone(),
                        Some(selection) => match masks.view(gpu, selection, coord) {
                            Some(view) => view,
                            None => continue,
                        },
                    };
                    let Ok(live) = pool.alloc(&gpu.device) else {
                        log::error!("out of tile memory, part of the stroke is missing");
                        continue;
                    };
                    let source = base.map(|slot| pool.level_0(slot));
                    encoder.copy_texture_to_texture(
                        source.unwrap_or(self.empty_tile.as_image_copy()),
                        pool.level_0(live),
                        square(TILE_SIZE),
                    );
                    tiles.set(id, Some(live));
                    let tile = SmearTile {
                        base,
                        live,
                        view: pool.level_view(live, 0),
                        selection,
                        group: None,
                    };
                    active.tiles.insert(coord, tile);
                }
                step.tiles.push((coord, instances.len() as u32));
                instances.push(plan.instance(coord, active.lock_alpha));
            }
            steps.push(step);
        }
        if steps.is_empty() {
            return;
        }

        let needed = std::mem::size_of_val(instances.as_slice()) as u64;
        if self.instances.size() < needed {
            let count = instances.len().next_power_of_two();
            self.instances = instance_buffer(&gpu.device, count as u64);
        }
        gpu.queue
            .write_buffer(&self.instances, 0, bytemuck::cast_slice(&instances));
        let largest = steps.iter().map(|s| (s.to - s.from).max_element()).max();
        let side = (largest.unwrap_or(1) as u32).next_power_of_two().max(256);
        if self.before.as_ref().is_none_or(|(t, _)| t.width() < side) {
            let usage = TextureUsages::COPY_DST | TextureUsages::TEXTURE_BINDING;
            let texture = picture(&gpu.device, side, usage);
            let view = texture.create_view(&Default::default());
            self.before = Some((texture, view));
            active.tiles.values_mut().for_each(|t| t.group = None);
        }
        let (before, before_view) = self.before.as_ref().expect("just made");

        for step in &steps {
            let tile = TILE_SIZE as i32;
            for coord in step.sources() {
                let origin = IVec2::new(coord.x as i32, coord.y as i32) * tile;
                let from = step.from.max(origin);
                let extent = (step.to.min(origin + tile) - from).as_uvec2();
                let place = |at: IVec2| Origin3d {
                    x: at.x as u32,
                    y: at.y as u32,
                    z: 0,
                };
                let id = TileId {
                    layer: active.layer,
                    coord,
                };
                let mut source = match tiles.get(id) {
                    Some(slot) => pool.level_0(slot),
                    None => self.empty_tile.as_image_copy(),
                };
                source.origin.x = (from - origin).x as u32;
                source.origin.y = (from - origin).y as u32;
                encoder.copy_texture_to_texture(
                    source,
                    TexelCopyTextureInfo {
                        origin: place(from - step.from),
                        ..before.as_image_copy()
                    },
                    Extent3d {
                        width: extent.x,
                        height: extent.y,
                        depth_or_array_layers: 1,
                    },
                );
            }
            for &(coord, instance) in &step.tiles {
                let tile = active.tiles.get_mut(&coord).expect("made for this step");
                let group = tile.group.get_or_insert_with(|| {
                    gpu.device.create_bind_group(&BindGroupDescriptor {
                        label: Some("smear"),
                        layout: &self.layout,
                        entries: &[view_entry(0, before_view), view_entry(1, &tile.selection)],
                    })
                });
                let mut pass = begin_pass(&mut encoder, "smear", &tile.view, LoadOp::Load);
                pass.set_pipeline(&self.pipeline);
                pass.set_bind_group(0, &active.tip, &[]);
                pass.set_bind_group(1, &*group, &[]);
                pass.set_vertex_buffer(0, self.instances.slice(..));
                pass.draw(0..4, instance..instance + 1);
            }
        }
        for coord in steps.iter().flat_map(|s| &s.tiles).map(|(coord, _)| *coord) {
            let layer = active.layer;
            tiles.repainted(TileId { layer, coord }, active.tiles[&coord].live);
        }
        gpu.queue.submit([encoder.finish()]);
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
            if keep {
                replaced.push((id, tile.base));
            } else {
                tiles.set(id, tile.base);
                pool.release(tile.live);
            }
        }
        replaced
    }
}

/// Where and how one dab changes the paint.
struct Plan {
    dab: Dab,
    shift: Vec2,
    amount: f32,
    /// Of the blur. 0 to move the paint instead.
    radius: f32,
    from: IVec2,
    to: IVec2,
}

impl Active {
    fn can_paint(&self, coord: TileCoord) -> bool {
        let selection = self.selection.as_ref();
        selection.is_none_or(|s| s.coverage(coord).is_some())
    }

    /// `None` if nothing would change.
    fn plan(&self, dab: &Dab, size: CanvasSize) -> Option<Plan> {
        let mut dab = *dab;
        dab.radii *= (MAX_REACH / dab.reach()).min(1.0);
        let length = dab.radii.max_element() * 2.0 * BLUR_LENGTH;
        let travelled = dab.shift.length() / length;
        // Whole pixels, because anything in between would blur the paint.
        let shift = dab.pos.round() - (dab.pos - dab.shift).round();
        let (amount, radius) = match self.kind {
            SmearKind::Smudge if shift == Vec2::ZERO => return None,
            // The paint follows at this share of the speed, until the brush leaves it behind.
            SmearKind::Smudge => (self.strength, 0.0),
            SmearKind::Blur => {
                // The first dab does not come from anywhere.
                let share = if dab.shift == Vec2::ZERO {
                    1.0
                } else {
                    travelled
                };
                let radius = dab.radii.min_element() * 0.16;
                (
                    1.0 - (1.0 - self.strength).powf(share),
                    radius.clamp(1.0, 9.0),
                )
            }
        };
        let around = Vec2::splat(dab.reach() + radius + 2.0);
        let (a, b) = (dab.pos - around, dab.pos + around);
        let end = Vec2::new(size.width as f32, size.height as f32);
        let from = a.min(a - shift).clamp(Vec2::ZERO, end).floor().as_ivec2();
        let to = b.max(b - shift).clamp(Vec2::ZERO, end).ceil().as_ivec2();
        let side = to - from;
        let fits = side.cmpgt(IVec2::ZERO).all() && side.max_element() <= MAX_SIDE as i32;
        (fits && amount > 0.0).then_some(Plan {
            dab,
            shift,
            amount,
            radius,
            from,
            to,
        })
    }
}

impl Plan {
    fn instance(&self, coord: TileCoord, lock_alpha: bool) -> Instance {
        let origin = coord.origin().map(|v| v as f32);
        let side = (self.to - self.from).as_vec2();
        Instance {
            dab: DabInstance::new(&self.dab, coord),
            shift: self.shift.to_array(),
            amount: self.amount,
            radius: self.radius,
            offset: (Vec2::from(origin) - self.from.as_vec2()).to_array(),
            lock_alpha: lock_alpha as u32 as f32,
            _unused: 0.0,
            bounds: [0.0, 0.0, side.x, side.y],
        }
    }
}

impl Step {
    /// Tiles that are copied from.
    fn sources(&self) -> impl Iterator<Item = TileCoord> + use<> {
        let first = self.from / TILE_SIZE as i32;
        let last = (self.to - 1) / TILE_SIZE as i32;
        (first.y..=last.y).flat_map(move |y| {
            (first.x..=last.x).map(move |x| TileCoord {
                x: x as u32,
                y: y as u32,
            })
        })
    }
}

fn square(side: u32) -> Extent3d {
    Extent3d {
        width: side,
        height: side,
        depth_or_array_layers: 1,
    }
}

/// Starts out transparent.
fn picture(device: &Device, side: u32, usage: TextureUsages) -> Texture {
    device.create_texture(&TextureDescriptor {
        label: Some("smear"),
        size: square(side),
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TILE_FORMAT,
        usage,
        view_formats: &[],
    })
}

fn instance_buffer(device: &Device, count: u64) -> Buffer {
    device.create_buffer(&BufferDescriptor {
        label: Some("smear"),
        size: count * size_of::<Instance>() as u64,
        usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}
