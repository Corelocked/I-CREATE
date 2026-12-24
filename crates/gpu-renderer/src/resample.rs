use crate::GpuContext;
use crate::stroke::begin_pass;
use crate::tile_pool::{TILE_FORMAT, TilePool, TileSlot};
use bytemuck::{Pod, Zeroable};
use core_engine::{CanvasSize, TILE_SIZE, TileCoord};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::RangeInclusive;
use wgpu::*;

/// Uniform offsets have to be multiples of this everywhere.
const STRIDE: usize = 256;
/// Parts of a pixel can be negative or above one until all of them are there.
const WORK_FORMAT: TextureFormat = TextureFormat::Rgba16Float;

#[repr(C)]
#[derive(Clone, Copy, Default, Pod, Zeroable)]
struct Job {
    target_start: i32,
    source_start: i32,
    length: i32,
    index: i32,
    step: f32,
    _pad: [f32; 3],
}

/// A tile to make, and all tiles that it is made of.
pub struct Work {
    pub coord: TileCoord,
    pub sources: Vec<(TileCoord, TileSlot)>,
    pub slot: TileSlot,
}

/// Scales layers to another size.
pub struct ResamplePass {
    jobs_layout: BindGroupLayout,
    across: RenderPipeline,
    down: RenderPipeline,
    finish: RenderPipeline,
    /// One column of tiles, already as wide as it will be, but still as high as before.
    column: Texture,
    column_group: BindGroup,
    /// A tile that is being added up.
    sum: TextureView,
    sum_group: BindGroup,
    before: CanvasSize,
    after: CanvasSize,
}

impl ResamplePass {
    pub fn new(gpu: &GpuContext, pool: &TilePool, before: CanvasSize, after: CanvasSize) -> Self {
        let device = &gpu.device;
        let jobs_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("resample"),
            entries: &[BindGroupLayoutEntry {
                binding: 0,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: BufferSize::new(size_of::<Job>() as u64),
                },
                count: None,
            }],
        });
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("resample"),
            bind_group_layouts: &[Some(&jobs_layout), Some(&pool.layout)],
            immediate_size: 0,
        });
        let module = device.create_shader_module(include_wgsl!("resample.wgsl"));
        let add = BlendComponent {
            src_factor: BlendFactor::One,
            dst_factor: BlendFactor::One,
            operation: BlendOperation::Add,
        };
        let pipeline = |entry, format, blend| {
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(&layout),
                vertex: VertexState {
                    module: &module,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(FragmentState {
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(ColorTargetState {
                        format,
                        blend,
                        write_mask: ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let adding = Some(BlendState {
            color: add,
            alpha: add,
        });
        let sampler = device.create_sampler(&Default::default());
        let work = |layers| {
            let texture = device.create_texture(&TextureDescriptor {
                label: Some("resample work"),
                size: Extent3d {
                    width: TILE_SIZE,
                    height: TILE_SIZE,
                    depth_or_array_layers: layers,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: WORK_FORMAT,
                usage: TextureUsages::TEXTURE_BINDING | TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
            let view = texture.create_view(&TextureViewDescriptor {
                dimension: Some(TextureViewDimension::D2Array),
                ..Default::default()
            });
            let group = device.create_bind_group(&BindGroupDescriptor {
                label: Some("resample work"),
                layout: &pool.layout,
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: BindingResource::TextureView(&view),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: BindingResource::Sampler(&sampler),
                    },
                ],
            });
            (texture, group)
        };
        let (column, column_group) = work(before.tile_counts().1);
        let (sum, sum_group) = work(1);
        Self {
            across: pipeline("fs_across", WORK_FORMAT, adding),
            down: pipeline("fs_down", WORK_FORMAT, adding),
            finish: pipeline("fs_finish", TILE_FORMAT, None),
            jobs_layout,
            column,
            column_group,
            sum: sum.create_view(&Default::default()),
            sum_group,
            before,
            after,
        }
    }

    pub fn run(&self, gpu: &GpuContext, pool: &TilePool, work: &[Work]) {
        let mut columns: BTreeMap<u32, Vec<&Work>> = BTreeMap::new();
        for work in work {
            columns.entry(work.coord.x).or_default().push(work);
        }
        for (x, column) in columns {
            self.run_column(gpu, pool, x, &column);
        }
    }

    fn run_column(&self, gpu: &GpuContext, pool: &TilePool, x: u32, work: &[&Work]) {
        let (before, after) = (self.before, self.after);
        let step = |before: u32, after: u32| (before as f64 / after as f64) as f32;
        let mut jobs = Vec::new();
        let mut add = |job: Job| {
            jobs.push(job);
            ((jobs.len() - 1) * STRIDE) as u32
        };
        let mut rows: BTreeMap<u32, BTreeSet<(u32, usize, u32)>> = BTreeMap::new();
        for (coord, slot) in work.iter().flat_map(|work| &work.sources) {
            let row = rows.entry(coord.y).or_default();
            row.insert((coord.x, slot.slab(), slot.layer()));
        }
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        // What to draw comes before the buffer that all of it needs.
        let across: Vec<_> = rows
            .into_iter()
            .map(|(y, row)| {
                let draws = row.into_iter().map(|(from, slab, layer)| {
                    let job = add(Job {
                        target_start: (x * TILE_SIZE) as i32,
                        source_start: (from * TILE_SIZE) as i32,
                        length: before.width as i32,
                        index: layer as i32,
                        step: step(before.width, after.width),
                        ..Default::default()
                    });
                    (slab, job)
                });
                (y, draws.collect::<Vec<_>>())
            })
            .collect();
        let down: Vec<_> = work
            .iter()
            .map(|work| {
                let rows: BTreeSet<_> = work.sources.iter().map(|(coord, _)| coord.y).collect();
                let [_, top] = work.coord.origin();
                let mut draws = rows.into_iter().map(|from| Job {
                    target_start: top as i32,
                    source_start: (from * TILE_SIZE) as i32,
                    length: before.height as i32,
                    index: from as i32,
                    step: step(before.height, after.height),
                    ..Default::default()
                });
                let draws: Vec<_> = draws.by_ref().map(&mut add).collect();
                (draws, after.height - top, work.slot)
            })
            .collect();
        let group = self.jobs_group(gpu, &jobs);
        let clear = LoadOp::Clear(Color::TRANSPARENT);
        // Nothing is outside of the canvas. A small picture made of a large one also takes too
        // long otherwise, as each of its pixels is made of so many.
        let width = TILE_SIZE.min(after.width - x * TILE_SIZE);
        for (y, draws) in across {
            let view = self.column.create_view(&TextureViewDescriptor {
                dimension: Some(TextureViewDimension::D2),
                base_array_layer: y,
                array_layer_count: Some(1),
                ..Default::default()
            });
            let mut pass = begin_pass(&mut encoder, "scale across", &view, clear);
            let height = TILE_SIZE.min(before.height - y * TILE_SIZE);
            pass.set_scissor_rect(0, 0, width, height);
            pass.set_pipeline(&self.across);
            for (slab, job) in draws {
                pass.set_bind_group(0, &group, &[job]);
                pass.set_bind_group(1, pool.bind_group(slab), &[]);
                pass.draw(0..3, 0..1);
            }
        }
        for (draws, height, slot) in down {
            let height = TILE_SIZE.min(height);
            let mut pass = begin_pass(&mut encoder, "scale down", &self.sum, clear);
            pass.set_scissor_rect(0, 0, width, height);
            pass.set_pipeline(&self.down);
            pass.set_bind_group(1, &self.column_group, &[]);
            for job in draws {
                pass.set_bind_group(0, &group, &[job]);
                pass.draw(0..3, 0..1);
            }
            drop(pass);
            let target = pool.level_view(slot, 0);
            let mut pass = begin_pass(&mut encoder, "scaled tile", &target, clear);
            pass.set_scissor_rect(0, 0, width, height);
            pass.set_pipeline(&self.finish);
            // It has to be there, though it is not used.
            pass.set_bind_group(0, &group, &[0]);
            pass.set_bind_group(1, &self.sum_group, &[]);
            pass.draw(0..3, 0..1);
        }
        gpu.queue.submit([encoder.finish()]);
    }

    fn jobs_group(&self, gpu: &GpuContext, jobs: &[Job]) -> BindGroup {
        let mut bytes = vec![0u8; jobs.len() * STRIDE];
        for (job, bytes) in jobs.iter().zip(bytes.chunks_mut(STRIDE)) {
            bytes[..size_of::<Job>()].copy_from_slice(bytemuck::bytes_of(job));
        }
        let buffer = gpu.device.create_buffer(&BufferDescriptor {
            label: Some("resample"),
            size: bytes.len() as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        gpu.queue.write_buffer(&buffer, 0, &bytes);
        gpu.device.create_bind_group(&BindGroupDescriptor {
            label: Some("resample"),
            layout: &self.jobs_layout,
            entries: &[BindGroupEntry {
                binding: 0,
                resource: BindingResource::Buffer(BufferBinding {
                    buffer: &buffer,
                    offset: 0,
                    size: BufferSize::new(size_of::<Job>() as u64),
                }),
            }],
        })
    }
}

/// The columns or rows of tiles that one of them is made of after scaling from `before` to
/// `after` pixels.
pub fn sources(tile: u32, before: u32, after: u32) -> RangeInclusive<u32> {
    let step = before as f64 / after as f64;
    let reach = 2.0 * step.max(1.0) + 1.0;
    let first = (tile * TILE_SIZE) as f64;
    let last = ((tile + 1) * TILE_SIZE).min(after) as f64;
    // Negative floats saturate to 0 in `as u32`.
    let low = (first * step - reach) as u32;
    let high = ((last * step + reach) as u32).min(before - 1);
    low / TILE_SIZE..=high / TILE_SIZE
}
