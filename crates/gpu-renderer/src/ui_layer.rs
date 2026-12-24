use crate::GpuContext;
use egui_wgpu::{RendererOptions, ScreenDescriptor};
use wgpu::*;

const UI_FORMAT: TextureFormat = TextureFormat::Rgba8Unorm;

/// Tessellated egui output, ready to rasterise.
pub struct UiFrame {
    pub primitives: Vec<egui::ClippedPrimitive>,
    pub textures: egui::TexturesDelta,
    pub pixels_per_point: f32,
}

/// Caches the UI in a texture, so frames where only the canvas moves never touch egui.
pub struct UiLayer {
    pub egui: egui_wgpu::Renderer,
    shader: ShaderModule,
    pipeline: Option<(TextureFormat, RenderPipeline)>,
    layout: BindGroupLayout,
    cache: Option<Cache>,
}

struct Cache {
    size: (u32, u32),
    view: TextureView,
    bind_group: BindGroup,
}

impl UiLayer {
    pub fn new(device: &Device) -> Self {
        Self {
            egui: egui_wgpu::Renderer::new(device, UI_FORMAT, RendererOptions::default()),
            shader: device.create_shader_module(include_wgsl!("ui.wgsl")),
            pipeline: None,
            layout: device.create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: Some("ui"),
                entries: &[BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: false },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                }],
            }),
            cache: None,
        }
    }

    /// Re-render the cached texture.
    pub fn update(&mut self, gpu: &GpuContext, size: (u32, u32), mut frame: UiFrame) {
        let (device, queue) = (&gpu.device, &gpu.queue);
        for (id, deltas) in &frame.textures.set {
            for delta in deltas {
                self.egui.update_texture(device, queue, *id, delta);
            }
        }
        if self.cache.as_ref().is_none_or(|c| c.size != size) {
            self.cache = Some(self.create_cache(device, size));
        }
        let cache = self.cache.as_ref().unwrap();

        let screen = ScreenDescriptor {
            size_in_pixels: [size.0, size.1],
            pixels_per_point: frame.pixels_per_point,
        };
        let mut encoder = device.create_command_encoder(&Default::default());
        let mut commands =
            self.egui
                .update_buffers(device, queue, &mut encoder, &frame.primitives, &screen);
        {
            let mut pass = encoder
                .begin_render_pass(&RenderPassDescriptor {
                    label: Some("ui"),
                    color_attachments: &[Some(RenderPassColorAttachment {
                        view: &cache.view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: Operations {
                            load: LoadOp::Clear(Color::TRANSPARENT),
                            store: StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                })
                .forget_lifetime();
            self.egui.render(&mut pass, &frame.primitives, &screen);
        }
        commands.push(encoder.finish());
        queue.submit(commands);
        for id in &frame.textures.free {
            self.egui.free_texture(id);
        }
        // egui treats dropping unacknowledged texture changes as a bug.
        frame.textures.clear();
    }

    fn create_cache(&self, device: &Device, size: (u32, u32)) -> Cache {
        let view = device
            .create_texture(&TextureDescriptor {
                label: Some("ui cache"),
                size: Extent3d {
                    width: size.0,
                    height: size.1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: UI_FORMAT,
                usage: TextureUsages::TEXTURE_BINDING | TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            })
            .create_view(&Default::default());
        let bind_group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("ui cache"),
            layout: &self.layout,
            entries: &[BindGroupEntry {
                binding: 0,
                resource: BindingResource::TextureView(&view),
            }],
        });
        Cache {
            size,
            view,
            bind_group,
        }
    }

    pub fn prepare(&mut self, device: &Device, format: TextureFormat) {
        if self.pipeline.as_ref().is_some_and(|(f, _)| *f == format) {
            return;
        }
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("ui blit"),
            bind_group_layouts: &[Some(&self.layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("ui blit"),
            layout: Some(&layout),
            vertex: VertexState {
                module: &self.shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(FragmentState {
                module: &self.shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(ColorTargetState {
                    format,
                    blend: Some(BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        self.pipeline = Some((format, pipeline));
    }

    /// Skipped while the cache does not match the target, i.e. until the next `update`.
    pub fn draw(&self, pass: &mut RenderPass<'_>, size: (u32, u32)) {
        if let (Some(cache), Some((_, pipeline))) = (&self.cache, &self.pipeline)
            && cache.size == size
        {
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &cache.bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
    }
}
