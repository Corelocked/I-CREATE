use crate::GpuContext;
use core_engine::TILE_SIZE;
use std::collections::HashMap;
use std::fmt;
use wgpu::*;

pub const TILE_FORMAT: TextureFormat = TextureFormat::Rgba8Unorm;
/// Levels 0-3, which keeps the canvas crisp down to 12.5% zoom.
pub const MIP_LEVELS: u32 = 4;
const TILES_PER_SLAB: u32 = 64;
/// Bytes in level 0 of a tile.
pub const TILE_BYTES: usize = (TILE_SIZE * TILE_SIZE * 4) as usize;

const ONE_TILE: Extent3d = Extent3d {
    width: TILE_SIZE,
    height: TILE_SIZE,
    depth_or_array_layers: 1,
};
const PACKED: TexelCopyBufferLayout = TexelCopyBufferLayout {
    offset: 0,
    bytes_per_row: Some(TILE_SIZE * 4),
    rows_per_image: Some(TILE_SIZE),
};

/// Index of a tile's storage inside the pool.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TileSlot(u32);

impl TileSlot {
    pub fn slab(self) -> usize {
        (self.0 / TILES_PER_SLAB) as usize
    }

    pub fn layer(self) -> u32 {
        self.0 % TILES_PER_SLAB
    }
}

/// The tile memory budget is used up.
#[derive(Debug, PartialEq, Eq)]
pub struct PoolFull;

impl fmt::Display for PoolFull {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the tile memory budget is used up")
    }
}

impl std::error::Error for PoolFull {}

struct Slab {
    texture: Texture,
    bind_group: BindGroup,
}

/// Fixed-budget tile storage, grown one texture array at a time.
pub struct TilePool {
    slabs: Vec<Slab>,
    /// Slots handed out at least once.
    touched: u32,
    free: Vec<TileSlot>,
    /// How many owners each touched slot has.
    owners: Vec<u32>,
    max_tiles: u32,
    /// Set when a tile could not be handed out.
    pub ran_out: bool,
    /// Set when a stroke with colours could not cover more tiles, however many are free.
    pub stroke_cut: bool,
    pub layout: BindGroupLayout,
    sampler: Sampler,
    mip_pipeline: RenderPipeline,
    mip_layout: BindGroupLayout,
    /// Source and target of every mip pass, kept because strokes redo them each frame.
    mip_steps: HashMap<TileSlot, Vec<(BindGroup, TextureView)>>,
}

impl TilePool {
    pub fn new(device: &Device, max_tiles: u32) -> Self {
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("tiles"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("tiles"),
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            mipmap_filter: MipmapFilterMode::Linear,
            ..Default::default()
        });
        let module = device.create_shader_module(include_wgsl!("mip.wgsl"));
        let mip_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("tile mips"),
            layout: None,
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
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(TILE_FORMAT.into())],
            }),
            multiview_mask: None,
            cache: None,
        });
        Self {
            slabs: Vec::new(),
            touched: 0,
            free: Vec::new(),
            owners: Vec::new(),
            max_tiles,
            ran_out: false,
            stroke_cut: false,
            layout,
            sampler,
            mip_layout: mip_pipeline.get_bind_group_layout(0),
            mip_steps: HashMap::new(),
            mip_pipeline,
        }
    }

    pub fn alloc(&mut self, device: &Device) -> Result<TileSlot, PoolFull> {
        if let Some(slot) = self.free.pop() {
            self.owners[slot.0 as usize] = 1;
            return Ok(slot);
        }
        if self.touched == self.max_tiles {
            self.ran_out = true;
            return Err(PoolFull);
        }
        let slot = TileSlot(self.touched);
        if slot.slab() == self.slabs.len() {
            self.add_slab(device);
        }
        self.touched += 1;
        self.owners.push(1);
        Ok(slot)
    }

    /// Add an owner, who has to release the slot as well. Shared tiles must not be modified.
    pub fn share(&mut self, slot: TileSlot) -> TileSlot {
        self.owners[slot.0 as usize] += 1;
        slot
    }

    pub fn owners(&self, slot: TileSlot) -> u32 {
        self.owners[slot.0 as usize]
    }

    pub fn is_shared(&self, slot: TileSlot) -> bool {
        self.owners[slot.0 as usize] > 1
    }

    /// Once its last owner is gone, the slot may be handed out again at once. GPU work already submitted still sees the
    /// old contents, because the queue runs in order.
    pub fn release(&mut self, slot: TileSlot) {
        let owners = &mut self.owners[slot.0 as usize];
        debug_assert!(*owners > 0, "{slot:?} released twice");
        *owners -= 1;
        if *owners == 0 {
            self.free.push(slot);
        }
    }

    pub fn available(&self) -> usize {
        (self.max_tiles - self.touched) as usize + self.free.len()
    }

    pub fn in_use(&self) -> usize {
        self.touched as usize - self.free.len()
    }

    fn add_slab(&mut self, device: &Device) {
        let texture = device.create_texture(&TextureDescriptor {
            label: Some("tile slab"),
            size: Extent3d {
                width: TILE_SIZE,
                height: TILE_SIZE,
                depth_or_array_layers: TILES_PER_SLAB,
            },
            mip_level_count: MIP_LEVELS,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TILE_FORMAT,
            usage: TextureUsages::TEXTURE_BINDING
                | TextureUsages::COPY_DST
                | TextureUsages::COPY_SRC
                | TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let bind_group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("tile slab"),
            layout: &self.layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(
                        &texture.create_view(&Default::default()),
                    ),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Sampler(&self.sampler),
                },
            ],
        });
        self.slabs.push(Slab {
            texture,
            bind_group,
        });
    }

    pub fn bind_group(&self, slab: usize) -> &BindGroup {
        &self.slabs[slab].bind_group
    }

    /// Replace level 0. `rgba` is tightly packed and premultiplied. Mips become stale.
    pub fn write(&self, queue: &Queue, slot: TileSlot, rgba: &[u8]) {
        queue.write_texture(self.level_0(slot), rgba, PACKED, ONE_TILE);
    }

    /// Copy level 0 into `buffer`, tightly packed.
    pub fn copy_out(&self, encoder: &mut CommandEncoder, slot: TileSlot, buffer: &Buffer, at: u64) {
        encoder.copy_texture_to_buffer(
            self.level_0(slot),
            TexelCopyBufferInfo {
                buffer,
                layout: TexelCopyBufferLayout {
                    offset: at,
                    ..PACKED
                },
            },
            ONE_TILE,
        );
    }

    /// Read one pixel, waiting for the GPU.
    pub fn read_pixel(&self, gpu: &GpuContext, slot: TileSlot, x: u32, y: u32) -> [u8; 4] {
        let buffer = gpu.device.create_buffer(&BufferDescriptor {
            label: Some("picked colour"),
            size: 4,
            usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut source = self.level_0(slot);
        (source.origin.x, source.origin.y) = (x, y);
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            source,
            TexelCopyBufferInfo {
                buffer: &buffer,
                layout: Default::default(),
            },
            Extent3d::default(),
        );
        gpu.queue.submit([encoder.finish()]);
        buffer
            .slice(..)
            .map_async(MapMode::Read, |r| r.expect("reading a pixel failed"));
        gpu.wait_idle();
        let mapped = buffer.slice(..).get_mapped_range();
        let mapped = mapped.expect("buffer is mapped");
        [mapped[0], mapped[1], mapped[2], mapped[3]]
    }

    pub fn level_0(&self, slot: TileSlot) -> TexelCopyTextureInfo<'_> {
        TexelCopyTextureInfo {
            texture: &self.slabs[slot.slab()].texture,
            mip_level: 0,
            origin: Origin3d {
                x: 0,
                y: 0,
                z: slot.layer(),
            },
            aspect: TextureAspect::All,
        }
    }

    pub fn level_view(&self, slot: TileSlot, level: u32) -> TextureView {
        self.slabs[slot.slab()]
            .texture
            .create_view(&TextureViewDescriptor {
                dimension: Some(TextureViewDimension::D2),
                base_mip_level: level,
                mip_level_count: Some(1),
                base_array_layer: slot.layer(),
                array_layer_count: Some(1),
                ..Default::default()
            })
    }

    pub fn generate_mips(&mut self, device: &Device, encoder: &mut CommandEncoder, slot: TileSlot) {
        if !self.mip_steps.contains_key(&slot) {
            let steps = self.create_mip_steps(device, slot);
            self.mip_steps.insert(slot, steps);
        }
        for (source, target) in &self.mip_steps[&slot] {
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("tile mips"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: Operations {
                        load: LoadOp::Clear(Color::TRANSPARENT),
                        store: StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&self.mip_pipeline);
            pass.set_bind_group(0, source, &[]);
            pass.draw(0..3, 0..1);
        }
    }

    fn create_mip_steps(&self, device: &Device, slot: TileSlot) -> Vec<(BindGroup, TextureView)> {
        (1..MIP_LEVELS)
            .map(|level| {
                let source = device.create_bind_group(&BindGroupDescriptor {
                    label: Some("tile mips"),
                    layout: &self.mip_layout,
                    entries: &[
                        BindGroupEntry {
                            binding: 0,
                            resource: BindingResource::TextureView(
                                &self.level_view(slot, level - 1),
                            ),
                        },
                        BindGroupEntry {
                            binding: 1,
                            resource: BindingResource::Sampler(&self.sampler),
                        },
                    ],
                });
                (source, self.level_view(slot, level))
            })
            .collect()
    }
}
