use crate::GpuContext;
use crate::tile_pool::{PoolFull, TILE_FORMAT};
use wgpu::*;

/// Uploads are handed over in pieces of about this size, so that they do not pile up in memory.
const PIECE: usize = 8 << 20;

/// A picture from outside on the GPU, with smaller versions of itself so that it can be shown at
/// any size. Made on any thread, as uploading a photo takes longer than a frame.
pub struct LoadedPicture {
    pub(crate) view: TextureView,
    pub(crate) levels: u32,
    width: u32,
    height: u32,
}

impl LoadedPicture {
    /// `rgba` is tightly packed and premultiplied. Fails if there is no memory for it. Neither
    /// side may be zero, or larger than the GPU allows.
    pub fn new(gpu: &GpuContext, width: u32, height: u32, rgba: &[u8]) -> Result<Self, PoolFull> {
        let row = width as usize * 4;
        assert_eq!(rgba.len(), row * height as usize);
        let levels = width.max(height).ilog2() + 1;
        let scope = gpu.device.push_error_scope(ErrorFilter::OutOfMemory);
        let texture = gpu.device.create_texture(&TextureDescriptor {
            label: Some("picture"),
            size: Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: levels,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TILE_FORMAT,
            usage: TextureUsages::TEXTURE_BINDING
                | TextureUsages::COPY_DST
                | TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        if let Some(e) = pollster::block_on(scope.pop()) {
            log::error!("no memory for a picture: {e}");
            return Err(PoolFull);
        }
        let rows = (PIECE / row).max(1);
        for (i, piece) in rgba.chunks(rows * row).enumerate() {
            let mut target = texture.as_image_copy();
            target.origin.y = (i * rows) as u32;
            let layout = TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row as u32),
                rows_per_image: None,
            };
            let size = Extent3d {
                width,
                height: (piece.len() / row) as u32,
                depth_or_array_layers: 1,
            };
            gpu.queue.write_texture(target, piece, layout, size);
            gpu.queue.submit([]);
        }
        shrink(gpu, &texture);
        Ok(Self {
            view: texture.create_view(&Default::default()),
            levels,
            width,
            height,
        })
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }
}

/// Fill each level of a texture from the one before.
fn shrink(gpu: &GpuContext, texture: &Texture) {
    let device = &gpu.device;
    let module = device.create_shader_module(include_wgsl!("mip.wgsl"));
    let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some("picture mips"),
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
    let sampler = device.create_sampler(&SamplerDescriptor {
        label: Some("picture mips"),
        mag_filter: FilterMode::Linear,
        min_filter: FilterMode::Linear,
        ..Default::default()
    });
    let level = |level| {
        texture.create_view(&TextureViewDescriptor {
            base_mip_level: level,
            mip_level_count: Some(1),
            ..Default::default()
        })
    };
    let mut encoder = device.create_command_encoder(&Default::default());
    for target in 1..texture.mip_level_count() {
        let source = device.create_bind_group(&BindGroupDescriptor {
            label: Some("picture mips"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(&level(target - 1)),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Sampler(&sampler),
                },
            ],
        });
        let view = level(target);
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("picture mips"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(Color::TRANSPARENT),
                    store: StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &source, &[]);
        pass.draw(0..3, 0..1);
    }
    gpu.queue.submit([encoder.finish()]);
}
