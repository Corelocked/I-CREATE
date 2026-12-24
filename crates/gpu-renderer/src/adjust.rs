use crate::GpuContext;
use crate::layer_tiles::LayerTiles;
use crate::masks::Masks;
use crate::stroke::{begin_pass, pipeline, view_entry};
use crate::tile_pool::{TILE_FORMAT, TilePool, TileSlot};
use bytemuck::{Pod, Zeroable};
use core_engine::{Adjustment, LayerId, Selection, TileCoord, TileId};
use std::collections::HashMap;
use std::sync::Arc;
use wgpu::*;

/// Laid out as the shader has it.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Factors {
    turn: [f32; 2],
    saturation: f32,
    brightness: f32,
    tint: [f32; 3],
    contrast: f32,
    invert: u32,
    _pad: [u32; 3],
}

/// Why no colours can be changed. Everything is as it was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdjustError {
    /// There is no paint.
    Empty,
    /// There is no memory for the new version of it.
    PoolFull,
}

/// Changes the colours of a layer, over and over again until they are right.
///
/// It always starts from the paint as it was, so nothing gets lost on the way. Only what is in
/// view is drawn, and the rest when it is kept. The memory for all of it is taken at the start,
/// so that keeping it cannot fail.
pub struct AdjustPass {
    pipeline: RenderPipeline,
    tile_layout: BindGroupLayout,
    factors: Buffer,
    factors_group: BindGroup,
    active: Option<Active>,
}

struct Active {
    layer: LayerId,
    adjustment: Adjustment,
    /// Show the paint as it was for now.
    original: bool,
    tiles: HashMap<TileCoord, AdjustTile>,
}

struct AdjustTile {
    base: TileSlot,
    live: TileSlot,
    view: TextureView,
    group: BindGroup,
    /// What was done to `live`.
    drawn: Option<Adjustment>,
    /// The layer has `live` in place of `base`.
    shown: bool,
}

impl AdjustPass {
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
        let tile_layout = layout("adjusted tile", &[picture, picture]);
        let factors_layout = layout(
            "adjustment",
            &[BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(size_of::<Factors>() as u64),
            }],
        );
        let factors = device.create_buffer(&BufferDescriptor {
            label: Some("adjustment"),
            size: size_of::<Factors>() as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("adjustment"),
            bind_group_layouts: &[Some(&factors_layout), Some(&tile_layout)],
            immediate_size: 0,
        });
        let module = device.create_shader_module(include_wgsl!("adjust.wgsl"));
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
            factors_group: device.create_bind_group(&BindGroupDescriptor {
                label: Some("adjustment"),
                layout: &factors_layout,
                entries: &[BindGroupEntry {
                    binding: 0,
                    resource: factors.as_entire_binding(),
                }],
            }),
            factors,
            tile_layout,
            active: None,
        }
    }

    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }

    /// Start with these tiles of a layer, all of which have to be selected at least in part.
    /// There has to be room for as many again. Nothing changes until [`set`](Self::set).
    pub fn begin(
        &mut self,
        gpu: &GpuContext,
        layer: LayerId,
        selection: Option<&Arc<Selection>>,
        sources: Vec<(TileCoord, TileSlot)>,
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
            let group = gpu.device.create_bind_group(&BindGroupDescriptor {
                label: Some("adjusted tile"),
                layout: &self.tile_layout,
                entries: &[
                    view_entry(0, &pool.level_view(base, 0)),
                    view_entry(1, &selected),
                ],
            });
            let tile = AdjustTile {
                base,
                live,
                view: pool.level_view(live, 0),
                group,
                drawn: None,
                shown: false,
            };
            tiles.insert(coord, tile);
        }
        self.active = Some(Active {
            layer,
            adjustment: Adjustment::default(),
            original: false,
            tiles,
        });
    }

    pub fn set(&mut self, adjustment: Adjustment, original: bool) {
        if let Some(active) = &mut self.active {
            (active.adjustment, active.original) = (adjustment, original);
        }
    }

    /// Bring those of the tiles that are in view up to date.
    pub fn show(&mut self, gpu: &GpuContext, tiles: &mut LayerTiles, visible: &[TileCoord]) {
        let Some(mut active) = self.active.take() else {
            return;
        };
        if active.original || active.adjustment.is_neutral() {
            for (&coord, tile) in &mut active.tiles {
                if std::mem::take(&mut tile.shown) {
                    let layer = active.layer;
                    tiles.set(TileId { layer, coord }, Some(tile.base));
                }
            }
        } else {
            self.draw(gpu, &mut active, tiles, visible.iter().copied());
        }
        self.active = Some(active);
    }

    fn draw(
        &self,
        gpu: &GpuContext,
        active: &mut Active,
        tiles: &mut LayerTiles,
        coords: impl Iterator<Item = TileCoord>,
    ) {
        let mut encoder = None;
        for coord in coords {
            let Some(tile) = active.tiles.get_mut(&coord) else {
                continue;
            };
            let id = TileId {
                layer: active.layer,
                coord,
            };
            if tile.drawn != Some(active.adjustment) {
                let encoder = encoder.get_or_insert_with(|| {
                    let factors = Factors::from(&active.adjustment);
                    let bytes = bytemuck::bytes_of(&factors);
                    gpu.queue.write_buffer(&self.factors, 0, bytes);
                    gpu.device.create_command_encoder(&Default::default())
                });
                let clear = LoadOp::Clear(Color::TRANSPARENT);
                let mut pass = begin_pass(encoder, "adjust", &tile.view, clear);
                pass.set_pipeline(&self.pipeline);
                pass.set_bind_group(0, &self.factors_group, &[]);
                pass.set_bind_group(1, &tile.group, &[]);
                pass.draw(0..3, 0..1);
                tile.drawn = Some(active.adjustment);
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
        let keep = keep && !active.adjustment.is_neutral();
        if keep {
            let all: Vec<_> = active.tiles.keys().copied().collect();
            self.draw(gpu, &mut active, tiles, all.into_iter());
        }
        let layer = active.layer;
        let mut replaced = Vec::new();
        for (coord, tile) in active.tiles {
            let id = TileId { layer, coord };
            if keep {
                replaced.push((id, Some(tile.base)));
                continue;
            }
            if tile.shown {
                tiles.set(id, Some(tile.base));
            }
            pool.release(tile.live);
        }
        replaced
    }
}

impl From<&Adjustment> for Factors {
    fn from(adjustment: &Adjustment) -> Self {
        let f = adjustment.factors();
        Self {
            turn: f.turn,
            saturation: f.saturation,
            brightness: f.brightness,
            tint: f.tint,
            contrast: f.contrast,
            invert: f.invert as u32,
            _pad: [0; 3],
        }
    }
}
