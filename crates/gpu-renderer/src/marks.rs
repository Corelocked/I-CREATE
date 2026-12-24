use crate::GpuContext;
use bytemuck::{Pod, Zeroable};
use glam::Vec2;
use wgpu::*;

/// A straight line on top of the canvas, which is not part of the picture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mark {
    /// On the canvas.
    pub from: Vec2,
    pub to: Vec2,
    /// In pixels of the screen.
    pub width: f32,
    /// `None` for black and white stripes.
    pub color: Option<[f32; 4]>,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Instance {
    from_to: [f32; 4],
    color: [f32; 4],
    width: f32,
    dashed: u32,
}

/// Draws the edge of the selection, and whatever the tools show.
pub struct MarkPass {
    shader: ShaderModule,
    pipeline: Option<(TextureFormat, RenderPipeline)>,
    outline: Lines,
    marks: Lines,
    show_outline: bool,
}

struct Lines {
    buffer: Buffer,
    count: u32,
}

impl Lines {
    fn new(device: &Device, count: usize) -> Self {
        Self {
            buffer: device.create_buffer(&BufferDescriptor {
                label: Some("marks"),
                size: (count.max(16) * size_of::<Instance>()) as u64,
                usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            count: 0,
        }
    }

    fn set(&mut self, gpu: &GpuContext, instances: &[Instance]) {
        if self.buffer.size() < size_of_val(instances) as u64 {
            *self = Self::new(&gpu.device, instances.len().next_power_of_two());
        }
        self.count = instances.len() as u32;
        if !instances.is_empty() {
            gpu.queue
                .write_buffer(&self.buffer, 0, bytemuck::cast_slice(instances));
        }
    }
}

fn instance(mark: &Mark) -> Instance {
    Instance {
        from_to: [mark.from.x, mark.from.y, mark.to.x, mark.to.y],
        color: mark.color.unwrap_or_default(),
        width: mark.width,
        dashed: mark.color.is_none() as u32,
    }
}

impl MarkPass {
    pub fn new(device: &Device) -> Self {
        Self {
            shader: device.create_shader_module(include_wgsl!("marks.wgsl")),
            pipeline: None,
            outline: Lines::new(device, 0),
            marks: Lines::new(device, 0),
            show_outline: true,
        }
    }

    pub fn set_outline(&mut self, gpu: &GpuContext, lines: &[[Vec2; 2]], width: f32) {
        let lines = lines.iter().map(|&[from, to]| {
            instance(&Mark {
                from,
                to,
                width,
                color: None,
            })
        });
        self.outline.set(gpu, &lines.collect::<Vec<_>>());
    }

    pub fn set_marks(&mut self, gpu: &GpuContext, marks: &[Mark]) {
        if !(marks.is_empty() && self.marks.count == 0) {
            let marks: Vec<_> = marks.iter().map(instance).collect();
            self.marks.set(gpu, &marks);
        }
    }

    pub fn show_outline(&mut self, show: bool) {
        self.show_outline = show;
    }

    pub fn prepare(&mut self, device: &Device, format: TextureFormat, view: &BindGroupLayout) {
        if self.pipeline.as_ref().is_some_and(|(f, _)| *f == format) {
            return;
        }
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("marks"),
            bind_group_layouts: &[Some(view)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("marks"),
            layout: Some(&layout),
            vertex: VertexState {
                module: &self.shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[Some(VertexBufferLayout {
                    array_stride: size_of::<Instance>() as u64,
                    step_mode: VertexStepMode::Instance,
                    attributes: &vertex_attr_array![
                        0 => Float32x4, 1 => Float32x4, 2 => Float32, 3 => Uint32
                    ],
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

    /// The view has to be bound already.
    pub fn draw(&self, pass: &mut RenderPass<'_>) {
        let (_, pipeline) = self.pipeline.as_ref().expect("prepare() comes first");
        for (lines, shown) in [(&self.outline, self.show_outline), (&self.marks, true)] {
            if shown && lines.count > 0 {
                pass.set_pipeline(pipeline);
                pass.set_vertex_buffer(0, lines.buffer.slice(..));
                pass.draw(0..4, 0..lines.count);
            }
        }
    }
}
