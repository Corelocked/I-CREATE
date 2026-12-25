use crate::GpuContext;
use crate::layer_tiles::{LayerTiles, Target};
use crate::masks::Masks;
use crate::stroke::{begin_pass, blank, pipeline, view_entry};
use crate::tile_pool::{TILE_FORMAT, TilePool, TileSlot};
use bytemuck::{Pod, Zeroable};
use core_engine::{Gradient, GradientKind, Selection, TILE_SIZE, TileCoord, TileId};
use glam::Vec2;
use std::collections::HashMap;
use std::sync::Arc;
use wgpu::*;

const STOPS: usize = Gradient::MOST_STOPS;

/// Laid out as the shader has it.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Fill {
    start: [f32; 2],
    way: [f32; 2],
    kind: u32,
    count: u32,
    strength: f32,
    how: u32,
    colors: [[f32; 4]; STOPS],
    places: [f32; STOPS],
}

/// Why there can be no gradient. Everything is as it was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GradientError {
    /// There is nothing that it could be put on.
    Nowhere,
    /// There is no memory for it.
    PoolFull,
}

/// Fills a layer with a gradient, over and over again until it is right.
///
/// Works like [`AdjustPass`](crate::adjust::AdjustPass): it always starts from the paint as it
/// was, only draws what is in view until it is kept, and has all of its memory from the start.
pub struct GradientPass {
    pipeline: RenderPipeline,
    tile_layout: BindGroupLayout,
    fill: Buffer,
    fill_group: BindGroup,
    /// Stands in for a tile without paint.
    blank: TextureView,
    active: Option<Active>,
}

struct Active {
    target: Target,
    /// `None` until there is one, which shows the paint as it was.
    gradient: Option<Gradient>,
    /// Goes up with every change of it.
    version: u64,
    tiles: HashMap<TileCoord, FilledTile>,
}

struct FilledTile {
    base: Option<TileSlot>,
    live: TileSlot,
    view: TextureView,
    group: BindGroup,
    /// The version that is in `live`.
    drawn: u64,
    /// The layer has `live` in place of `base`.
    shown: bool,
}

impl GradientPass {
    pub fn new(gpu: &GpuContext) -> Self {
        let device = &gpu.device;
        let layout = |label, entries: &[BindingType]| {
            let entries: Vec<_> = (0..)
                .zip(entries)
                .map(|(binding, &ty)| BindGroupLayoutEntry {
                    binding,
                    visibility: ShaderStages::FRAGMENT,
                    ty,
                    count: None,
                })
                .collect();
            device.create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: Some(label),
                entries: &entries,
            })
        };
        let picture = BindingType::Texture {
            sample_type: TextureSampleType::Float { filterable: false },
            view_dimension: TextureViewDimension::D2,
            multisampled: false,
        };
        let uniform = |size: usize| BindingType::Buffer {
            ty: BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: BufferSize::new(size as u64),
        };
        let place = uniform(size_of::<[f32; 2]>());
        let tile_layout = layout("filled tile", &[picture, picture, place]);
        let fill_layout = layout("gradient", &[uniform(size_of::<Fill>())]);
        let fill = device.create_buffer(&BufferDescriptor {
            label: Some("gradient"),
            size: size_of::<Fill>() as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("gradient"),
            bind_group_layouts: &[Some(&fill_layout), Some(&tile_layout)],
            immediate_size: 0,
        });
        let module = device.create_shader_module(include_wgsl!("gradient.wgsl"));
        let triangles = PrimitiveTopology::TriangleList;
        Self {
            pipeline: pipeline(
                device,
                Some(&layout),
                &module,
                &[],
                triangles,
                TILE_FORMAT.into(),
            ),
            fill_group: device.create_bind_group(&BindGroupDescriptor {
                label: Some("gradient"),
                layout: &fill_layout,
                entries: &[BindGroupEntry {
                    binding: 0,
                    resource: fill.as_entire_binding(),
                }],
            }),
            fill,
            tile_layout,
            blank: blank(device, TILE_FORMAT),
            active: None,
        }
    }

    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }

    /// Start with these tiles, all of which have to be selected at least in part. There has to
    /// be room for as many again. Nothing changes until [`set`](Self::set).
    pub fn begin(
        &mut self,
        gpu: &GpuContext,
        target: Target,
        selection: Option<&Arc<Selection>>,
        sources: Vec<(TileCoord, Option<TileSlot>)>,
        masks: &mut Masks,
        pool: &mut TilePool,
    ) {
        debug_assert!(!self.is_active());
        let mut tiles = HashMap::with_capacity(sources.len());
        for (coord, base) in sources {
            let selected = match selection {
                None => Some(masks.full.clone()),
                Some(selection) => masks.view(gpu, selection, coord),
            };
            let Some(selected) = selected else { continue };
            let live = pool.alloc(&gpu.device).expect("there is room for all");
            let base_view = base.map(|slot| pool.level_view(slot, 0));
            let place = gpu.device.create_buffer(&BufferDescriptor {
                label: Some("filled tile"),
                size: size_of::<[f32; 2]>() as u64,
                usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let origin = coord.origin().map(|v| v as f32);
            gpu.queue
                .write_buffer(&place, 0, bytemuck::cast_slice(&origin));
            let group = gpu.device.create_bind_group(&BindGroupDescriptor {
                label: Some("filled tile"),
                layout: &self.tile_layout,
                entries: &[
                    view_entry(0, base_view.as_ref().unwrap_or(&self.blank)),
                    view_entry(1, &selected),
                    BindGroupEntry {
                        binding: 2,
                        resource: place.as_entire_binding(),
                    },
                ],
            });
            let tile = FilledTile {
                base,
                live,
                view: pool.level_view(live, 0),
                group,
                drawn: 0,
                shown: false,
            };
            tiles.insert(coord, tile);
        }
        self.active = Some(Active {
            target,
            gradient: None,
            version: 0,
            tiles,
        });
    }

    /// The tiles as they are once all of them are filled, to see what showing them takes.
    pub fn filled(&self, tiles: &LayerTiles) -> LayerTiles {
        let mut all = LayerTiles::default();
        for (id, slot) in tiles.iter() {
            all.set(id, Some(slot));
        }
        if let Some(active) = &self.active {
            let layer = active.target.id;
            for (&coord, tile) in &active.tiles {
                all.set(TileId { layer, coord }, Some(tile.live));
            }
        }
        all
    }

    pub fn set(&mut self, gradient: Gradient) {
        debug_assert!(gradient.stops.len() <= STOPS);
        if let Some(active) = &mut self.active
            && active.gradient.as_ref() != Some(&gradient)
        {
            active.gradient = Some(gradient);
            active.version += 1;
        }
    }

    /// Bring those of the tiles that are in view up to date.
    pub fn show(&mut self, gpu: &GpuContext, tiles: &mut LayerTiles, visible: &[TileCoord]) {
        if let Some(mut active) = self.active.take() {
            self.draw(gpu, &mut active, tiles, visible.iter().copied());
            self.active = Some(active);
        }
    }

    fn draw(
        &self,
        gpu: &GpuContext,
        active: &mut Active,
        tiles: &mut LayerTiles,
        coords: impl Iterator<Item = TileCoord>,
    ) {
        let Some(gradient) = &active.gradient else {
            return;
        };
        let mut encoder = None;
        for coord in coords {
            let Some(tile) = active.tiles.get_mut(&coord) else {
                continue;
            };
            let id = TileId {
                layer: active.target.id,
                coord,
            };
            if !reaches(gradient, coord) {
                if std::mem::take(&mut tile.shown) {
                    tiles.set(id, tile.base);
                }
                continue;
            }
            if tile.drawn != active.version {
                let encoder = encoder.get_or_insert_with(|| {
                    let fill = Fill::new(gradient, active.target);
                    let bytes = bytemuck::bytes_of(&fill);
                    gpu.queue.write_buffer(&self.fill, 0, bytes);
                    gpu.device.create_command_encoder(&Default::default())
                });
                let clear = LoadOp::Clear(Color::TRANSPARENT);
                let mut pass = begin_pass(encoder, "gradient", &tile.view, clear);
                pass.set_pipeline(&self.pipeline);
                pass.set_bind_group(0, &self.fill_group, &[]);
                pass.set_bind_group(1, &tile.group, &[]);
                pass.draw(0..3, 0..1);
                tile.drawn = active.version;
                tiles.repainted(id, tile.live);
            }
            if !std::mem::replace(&mut tile.shown, true) {
                tiles.set(id, Some(tile.live));
            }
        }
        if let Some(encoder) = encoder {
            gpu.queue.submit([encoder.finish()]);
        }
    }

    /// Stop. When keeping it, returns what each changed tile held before.
    pub fn finish(
        &mut self,
        gpu: &GpuContext,
        keep: bool,
        pool: &mut TilePool,
        tiles: &mut LayerTiles,
    ) -> Vec<(TileId, Option<TileSlot>)> {
        let Some(mut active) = self.active.take() else {
            return Vec::new();
        };
        if keep {
            let all: Vec<_> = active.tiles.keys().copied().collect();
            self.draw(gpu, &mut active, tiles, all.into_iter());
        }
        let layer = active.target.id;
        let mut replaced = Vec::new();
        for (coord, tile) in active.tiles {
            let id = TileId { layer, coord };
            // Only those that it reaches are shown now.
            if keep && tile.shown {
                replaced.push((id, tile.base));
                continue;
            }
            if tile.shown {
                tiles.set(id, tile.base);
            }
            pool.release(tile.live);
        }
        replaced
    }
}

fn reaches(gradient: &Gradient, coord: TileCoord) -> bool {
    let lo = Vec2::from(coord.origin().map(|v| v as f32));
    gradient.touches(lo, lo + TILE_SIZE as f32)
}

impl Fill {
    fn new(gradient: &Gradient, target: Target) -> Self {
        let mut fill = Self {
            start: gradient.from.to_array(),
            way: (gradient.to - gradient.from).to_array(),
            kind: match gradient.kind {
                GradientKind::Straight => 0,
                GradientKind::Round => 1,
                GradientKind::Mirrored => 2,
                GradientKind::Around => 3,
            },
            count: gradient.stops.len().min(STOPS) as u32,
            strength: gradient.strength,
            how: match target {
                Target { is_mask: true, .. } => 2,
                Target {
                    lock_alpha: true, ..
                } => 1,
                _ => 0,
            },
            colors: [[0.0; 4]; STOPS],
            places: [0.0; STOPS],
        };
        for (i, stop) in gradient.stops.iter().take(STOPS).enumerate() {
            let [r, g, b] = stop.color;
            fill.colors[i] = [r, g, b, stop.strength];
            fill.places[i] = stop.at;
        }
        fill
    }
}
