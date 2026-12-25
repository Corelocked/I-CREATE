use super::{begin_pass, bin, instance_buffer, touched_tiles, view_entry};
use crate::GpuContext;
use crate::tile_pool::{TilePool, TileSlot};
use crate::tips::{DabInstance, IMAGE, Tips};
use brush_engine::{Dab, DabKind, STATIONS_KEPT};
use bytemuck::{Pod, Zeroable};
use core_engine::{CanvasSize, TileCoord};
use glam::Vec2;
use std::collections::HashMap;
use std::ops::Range;
use wgpu::*;

// All of these are the same in `wet.wgsl` and `dab_wet.wgsl`.
const LANES: u32 = 8;
const COLUMNS: u32 = 128;
const ROWS: u32 = 64;
const CELLS: u64 = (COLUMNS * ROWS) as u64;
/// Cells for each station, one for each copy with symmetry.
const COPIES: u64 = 24;
/// Stations that a colour is dragged along.
const DRAGGED: u32 = 24;
/// New cells that can be used before the dabs that need them are drawn. The older ones have to
/// stay for as long as they matter.
const CELLS_AT_ONCE: u64 = COPIES * STATIONS_KEPT as u64;
const _: () = assert!(CELLS_AT_ONCE + COPIES * (STATIONS_KEPT + DRAGGED) as u64 <= CELLS);

/// Coverage as alpha, and the colour it comes with.
pub const COLOR_FORMAT: TextureFormat = TextureFormat::Rgba16Float;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct WetUniform {
    pub color: [f32; 3],
    pub mixing: f32,
    pub canvas: [f32; 2],
    pub keep: f32,
    pub _pad: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Look {
    center: [f32; 2],
    across: [f32; 2],
    origin: [f32; 2],
    layer: f32,
    cell: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Station {
    cell: f32,
    count: f32,
    dry: f32,
    _unused: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct WetDab {
    dab: DabInstance,
    across: [f32; 2],
    stations: [f32; 3],
}

/// Which cells the stations of a stroke have.
#[derive(Clone, Copy, Default)]
pub struct Track {
    base: u64,
    end: u64,
}

impl Track {
    fn cell(&self, dab: &Dab, station: u32) -> u64 {
        self.base + station as u64 * COPIES + dab.copy as u64
    }
}

/// Dabs, and what has to be picked up before they are drawn.
#[derive(Default)]
pub struct Part {
    looks: Vec<(usize, Range<u32>)>,
    stations: Range<u32>,
    pub dabs: HashMap<TileCoord, Range<u32>>,
}

impl Part {
    /// Nothing is picked up.
    pub fn plain(dabs: HashMap<TileCoord, Range<u32>>) -> Self {
        Self {
            dabs,
            ..Self::default()
        }
    }
}

/// What is drawn in one go.
#[derive(Default)]
pub struct Plan {
    looks: Vec<Look>,
    stations: Vec<Station>,
    dabs: Vec<WetDab>,
}

/// Takes paint along with the brush.
///
/// A pen can be anywhere before the GPU is done with where it was, so nothing is ever read
/// back. The brush looks at the layer as it was before the stroke, at evenly spaced stations.
/// What a dab is painted with only depends on the last few of these. So the result is always
/// the same, no matter how many dabs come at once.
pub struct WetPass {
    look: RenderPipeline,
    wipe: RenderPipeline,
    load: RenderPipeline,
    dabs: RenderPipeline,
    uniform: Buffer,
    /// What was found at each station, and what the brush paints with because of it.
    cells: [Texture; 2],
    views: [TextureView; 2],
    groups: [BindGroup; 2],
    /// For when a long tail needs all of the cells.
    saved: Option<[Texture; 2]>,
    look_buffer: Buffer,
    station_buffer: Buffer,
    dab_buffer: Buffer,
}

impl WetPass {
    pub fn new(gpu: &GpuContext, tips: &Tips, pool: &BindGroupLayout) -> Self {
        let device = &gpu.device;
        let entry = |binding, ty| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::FRAGMENT,
            ty,
            count: None,
        };
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("wet"),
            entries: &[
                entry(0, IMAGE),
                entry(
                    1,
                    BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                ),
            ],
        });
        let shader = |label, source: &'static str| {
            device.create_shader_module(ShaderModuleDescriptor {
                label: Some(label),
                source: ShaderSource::Wgsl(source.into()),
            })
        };
        let wet = shader(
            "wet",
            concat!(include_str!("../pigment.wgsl"), include_str!("../wet.wgsl")),
        );
        let dab = shader(
            "wet dabs",
            concat!(include_str!("../tip.wgsl"), include_str!("../dab_wet.wgsl")),
        );
        let add = BlendComponent {
            src_factor: BlendFactor::One,
            dst_factor: BlendFactor::One,
            operation: BlendOperation::Add,
        };
        let pipeline = |module, first, entries: [&str; 2], buffer, blend| {
            let both = device.create_pipeline_layout(&PipelineLayoutDescriptor {
                label: Some("wet"),
                bind_group_layouts: &[first, Some(&layout)],
                immediate_size: 0,
            });
            let target = ColorTargetState {
                format: COLOR_FORMAT,
                blend,
                write_mask: ColorWrites::ALL,
            };
            super::pipeline_with(
                device,
                Some(&both),
                module,
                entries,
                &[Some(buffer)],
                PrimitiveTopology::TriangleStrip,
                target,
            )
        };
        let looks = VertexBufferLayout {
            array_stride: size_of::<Look>() as u64,
            step_mode: VertexStepMode::Instance,
            attributes: &vertex_attr_array![0 => Float32x2, 1 => Float32x2, 2 => Float32x4],
        };
        let stations = VertexBufferLayout {
            array_stride: size_of::<Station>() as u64,
            step_mode: VertexStepMode::Instance,
            attributes: &vertex_attr_array![0 => Float32x4],
        };
        let more = vertex_attr_array![6 => Float32x2, 7 => Float32x3].map(|a| VertexAttribute {
            offset: a.offset + size_of::<DabInstance>() as u64,
            ..a
        });
        let attributes = [DabInstance::ATTRIBUTES.as_slice(), &more].concat();
        let dabs = VertexBufferLayout {
            array_stride: size_of::<WetDab>() as u64,
            step_mode: VertexStepMode::Instance,
            attributes: &attributes,
        };
        let uniform = device.create_buffer(&BufferDescriptor {
            label: Some("wet"),
            size: size_of::<WetUniform>() as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let cells = [cells(device), cells(device)];
        let views = [0, 1].map(|i| cells[i].create_view(&Default::default()));
        let groups = [0, 1].map(|i| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("wet"),
                layout: &layout,
                entries: &[
                    view_entry(0, &views[i]),
                    BindGroupEntry {
                        binding: 1,
                        resource: uniform.as_entire_binding(),
                    },
                ],
            })
        });
        let over = Some(BlendState::PREMULTIPLIED_ALPHA_BLENDING);
        let sum = Some(BlendState {
            color: add,
            alpha: add,
        });
        Self {
            look: pipeline(&wet, Some(pool), ["vs_look", "fs_look"], looks, sum),
            wipe: pipeline(
                &wet,
                None,
                ["vs_station", "fs_wipe"],
                stations.clone(),
                None,
            ),
            load: pipeline(&wet, None, ["vs_station", "fs_load"], stations, None),
            dabs: pipeline(&dab, Some(&tips.layout), ["vs", "fs"], dabs, over),
            uniform,
            cells,
            views,
            groups,
            saved: None,
            look_buffer: instance_buffer::<Look>(device, 256),
            station_buffer: instance_buffer::<Station>(device, 256),
            dab_buffer: instance_buffer::<WetDab>(device, 1024),
        }
    }

    pub fn start(&self, gpu: &GpuContext, uniform: WetUniform) {
        gpu.queue
            .write_buffer(&self.uniform, 0, bytemuck::bytes_of(&uniform));
    }

    /// Have everything ready that is in the plan.
    pub fn upload(&mut self, gpu: &GpuContext, plan: &Plan) {
        fill(gpu, &mut self.look_buffer, &plan.looks);
        fill(gpu, &mut self.station_buffer, &plan.stations);
        fill(gpu, &mut self.dab_buffer, &plan.dabs);
    }

    /// Before the dabs of a part.
    pub fn pick_up(&self, encoder: &mut CommandEncoder, pool: &TilePool, part: &Part) {
        if part.stations.is_empty() {
            return;
        }
        let [found, loaded] = &self.views;
        let mut pass = begin_pass(encoder, "pick up", found, LoadOp::Load);
        // The one that is not drawn on.
        pass.set_bind_group(1, &self.groups[1], &[]);
        pass.set_pipeline(&self.wipe);
        pass.set_vertex_buffer(0, self.station_buffer.slice(..));
        pass.draw(0..4, part.stations.clone());
        if !part.looks.is_empty() {
            pass.set_pipeline(&self.look);
            pass.set_vertex_buffer(0, self.look_buffer.slice(..));
        }
        for (slab, range) in &part.looks {
            pass.set_bind_group(0, pool.bind_group(*slab), &[]);
            pass.draw(0..4, range.clone());
        }
        drop(pass);
        let mut pass = begin_pass(encoder, "load", loaded, LoadOp::Load);
        pass.set_bind_group(1, &self.groups[0], &[]);
        pass.set_pipeline(&self.load);
        pass.set_vertex_buffer(0, self.station_buffer.slice(..));
        pass.draw(0..4, part.stations.clone());
    }

    pub fn stamp(
        &self,
        encoder: &mut CommandEncoder,
        target: &TextureView,
        clear: bool,
        tip: &BindGroup,
        range: Range<u32>,
    ) {
        let load = if clear {
            LoadOp::Clear(Color::TRANSPARENT)
        } else {
            LoadOp::Load
        };
        let mut pass = begin_pass(encoder, "wet dabs", target, load);
        pass.set_pipeline(&self.dabs);
        pass.set_bind_group(0, tip, &[]);
        pass.set_bind_group(1, &self.groups[1], &[]);
        pass.set_vertex_buffer(0, self.dab_buffer.slice(..));
        pass.draw(0..4, range);
    }

    /// Keep all cells as they are now, or bring them back.
    pub fn save(&mut self, gpu: &GpuContext, encoder: &mut CommandEncoder, back: bool) {
        let saved = self
            .saved
            .get_or_insert_with(|| [cells(&gpu.device), cells(&gpu.device)]);
        for (cells, saved) in self.cells.iter().zip(saved) {
            let (from, to) = if back {
                (&*saved, cells)
            } else {
                (cells, &*saved)
            };
            encoder.copy_texture_to_texture(from.as_image_copy(), to.as_image_copy(), from.size());
        }
    }
}

impl Plan {
    /// Split a stroke into parts that need few enough cells. `base` tells what the layer had
    /// on a tile before the stroke.
    pub fn add(
        &mut self,
        dabs: &[Dab],
        track: &mut Track,
        size: CanvasSize,
        base: impl Fn(TileCoord) -> Option<TileSlot>,
    ) -> Vec<Part> {
        let mut parts = Vec::new();
        let (mut part, mut first) = (Part::default(), track.end);
        part.stations.start = self.stations.len() as u32;
        let mut painted: Vec<(Dab, [u64; 2])> = Vec::new();
        for dab in dabs.iter().filter(|d| (d.copy as u64) < COPIES) {
            match dab.kind {
                DabKind::Second => {}
                DabKind::Paint => {
                    let before = dab.station.saturating_sub(1);
                    let cells = [before, dab.station].map(|s| track.cell(dab, s) % CELLS);
                    painted.push((*dab, cells));
                }
                DabKind::Pickup => {
                    if dab.station == 0 && dab.copy == 0 {
                        // Shapes are several strokes in one.
                        track.base = track.end;
                    }
                    let cell = track.cell(dab, dab.station);
                    if cell + 1 > first + CELLS_AT_ONCE {
                        self.finish(&mut part, &mut painted, size);
                        parts.push(std::mem::take(&mut part));
                        part.stations.start = self.stations.len() as u32;
                        first = track.end;
                    }
                    track.end = track.end.max(cell + 1);
                    let cell = (cell % CELLS) as f32;
                    self.look(dab, cell, size, &base, &mut part.looks);
                    self.stations.push(Station {
                        cell,
                        count: (dab.station + 1).min(DRAGGED) as f32,
                        dry: dab.dry,
                        _unused: 0.0,
                    });
                }
            }
        }
        self.finish(&mut part, &mut painted, size);
        parts.push(part);
        parts
    }

    fn finish(&mut self, part: &mut Part, painted: &mut Vec<(Dab, [u64; 2])>, size: CanvasSize) {
        part.stations.end = self.stations.len() as u32;
        let tiles = |(dab, _): &(Dab, [u64; 2])| touched_tiles(dab, size);
        part.dabs = bin(painted, tiles, &mut self.dabs, |(dab, cells), coord| {
            let radius = dab.radii.max_element().max(0.25);
            WetDab {
                dab: DabInstance::new(dab, coord),
                across: (dab.way.perp() / radius).to_array(),
                stations: [cells[0] as f32, cells[1] as f32, dab.beyond],
            }
        });
        painted.clear();
    }

    /// On all tiles that have paint under the brush.
    fn look(
        &mut self,
        dab: &Dab,
        cell: f32,
        size: CanvasSize,
        base: &impl Fn(TileCoord) -> Option<TileSlot>,
        looks: &mut Vec<(usize, Range<u32>)>,
    ) {
        let radius = dab.radii.x;
        // Beyond the edge of the canvas, what is there counts.
        let edge = Vec2::new(size.width as f32, size.height as f32) - 0.5;
        let near = |at: Vec2| at.clamp(Vec2::splat(0.5), edge.max(Vec2::splat(0.5)));
        let tile = core_engine::TILE_SIZE as f32;
        let from = (near(dab.pos - radius) / tile).as_uvec2();
        let to = (near(dab.pos + radius) / tile).as_uvec2();
        for (y, x) in (from.y..=to.y).flat_map(|y| (from.x..=to.x).map(move |x| (y, x))) {
            let coord = TileCoord { x, y };
            let Some(slot) = base(coord) else { continue };
            let index = self.looks.len() as u32;
            match looks.last_mut() {
                Some((slab, range)) if *slab == slot.slab() => range.end = index + 1,
                _ => looks.push((slot.slab(), index..index + 1)),
            }
            self.looks.push(Look {
                center: dab.pos.to_array(),
                across: (dab.way.perp() * radius).to_array(),
                origin: coord.origin().map(|v| v as f32),
                layer: slot.layer() as f32,
                cell,
            });
        }
    }
}

fn fill<T: Pod>(gpu: &GpuContext, buffer: &mut Buffer, content: &[T]) {
    if content.is_empty() {
        return;
    }
    if buffer.size() < std::mem::size_of_val(content) as u64 {
        *buffer = instance_buffer::<T>(&gpu.device, content.len().next_power_of_two() as u64);
    }
    gpu.queue
        .write_buffer(buffer, 0, bytemuck::cast_slice(content));
}

fn cells(device: &Device) -> Texture {
    device.create_texture(&TextureDescriptor {
        label: Some("wet"),
        size: Extent3d {
            width: COLUMNS * LANES,
            height: ROWS,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: COLOR_FORMAT,
        usage: TextureUsages::TEXTURE_BINDING
            | TextureUsages::RENDER_ATTACHMENT
            | TextureUsages::COPY_SRC
            | TextureUsages::COPY_DST,
        view_formats: &[],
    })
}
