use crate::GpuContext;
use crate::history::History;
use crate::stroke::StrokePass;
use crate::tile_pool::{MIP_LEVELS, PoolFull, TILE_BYTES, TilePool, TileSlot};
use brush_engine::{Dab, Paint};
use bytemuck::{Pod, Zeroable};
use core_engine::{CanvasSize, TILE_SIZE, TileCoord, ViewTransform};
use glam::Vec2;
use std::collections::{HashMap, HashSet};
use wgpu::*;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ViewUniform {
    row_x: [f32; 4],
    row_y: [f32; 4],
    canvas_size: [f32; 2],
    zoom: f32,
    max_lod: f32,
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
    /// Everything on the GPU: canvas, undo, and the stroke being drawn. Should be at least
    /// three times the canvas, or strokes covering all of it stall on undo eviction.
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
    pub undo_gpu_tiles: usize,
    pub undo_ram_bytes: usize,
}

/// The sparse tiled canvas. Tiles that were never written show the paper colour.
pub struct GpuCanvas {
    size: CanvasSize,
    pool: TilePool,
    tiles: HashMap<TileCoord, TileSlot>,
    /// Refreshed when next seen from a distance.
    stale_mips: HashSet<TileSlot>,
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
            tiles: HashMap::new(),
            stale_mips: HashSet::new(),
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

    pub fn tile_count(&self) -> usize {
        self.tiles.len()
    }

    /// Set a whole tile, bypassing undo, from tightly packed premultiplied RGBA8.
    pub fn write_tile(
        &mut self,
        gpu: &GpuContext,
        coord: TileCoord,
        rgba: &[u8],
    ) -> Result<(), PoolFull> {
        assert_eq!(rgba.len(), TILE_BYTES);
        let (cols, rows) = self.size.tile_counts();
        assert!(coord.x < cols && coord.y < rows, "{coord:?} is off canvas");
        let slot = match self.tiles.get(&coord) {
            Some(&slot) => slot,
            None => {
                let slot = self.pool.alloc(&gpu.device)?;
                self.tiles.insert(coord, slot);
                slot
            }
        };
        self.pool.write(&gpu.queue, slot, rgba);
        self.stale_mips.insert(slot);
        Ok(())
    }

    /// Any stroke still in progress is committed first.
    pub fn begin_stroke(&mut self, gpu: &GpuContext, paint: Paint) {
        self.end_stroke(gpu);
        self.stroke.begin(gpu, paint);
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
        while self.pool.available() < needed && self.history.evict_one(gpu, &mut self.pool) {}
        self.stroke.flush(
            gpu,
            self.size,
            &mut self.pool,
            &mut self.tiles,
            &mut self.stale_mips,
        );
    }

    /// Make the stroke permanent and undoable.
    pub fn end_stroke(&mut self, gpu: &GpuContext) {
        self.stroke.set_tail(Vec::new());
        self.flush_stroke(gpu);
        let replaced = self.stroke.finish(true, &mut self.pool, &mut self.tiles);
        if !replaced.is_empty() {
            self.history.push(replaced, &mut self.pool);
        }
    }

    pub fn cancel_stroke(&mut self) {
        self.stroke.finish(false, &mut self.pool, &mut self.tiles);
    }

    /// Returns whether there was anything to undo.
    pub fn undo(&mut self, gpu: &GpuContext) -> bool {
        self.end_stroke(gpu);
        self.history
            .undo(gpu, &mut self.pool, &mut self.tiles, &mut self.stale_mips)
    }

    pub fn redo(&mut self, gpu: &GpuContext) -> bool {
        self.end_stroke(gpu);
        self.history
            .redo(gpu, &mut self.pool, &mut self.tiles, &mut self.stale_mips)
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

    /// Upload this frame's view and tile list, and refresh stale mips.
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
        };
        gpu.queue
            .write_buffer(&self.view_buffer, 0, bytemuck::bytes_of(&uniform));

        let mut visible: Vec<_> = view
            .visible_tiles(self.size, viewport)
            .filter_map(|coord| Some((*self.tiles.get(&coord)?, coord)))
            .collect();
        visible.sort_unstable_by_key(|(slot, _)| slot.slab());
        if view.zoom < 1.0 {
            for (slot, _) in &visible {
                if self.stale_mips.remove(slot) {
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
