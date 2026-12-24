use crate::ui_layer::UiLayer;
use crate::{GpuCanvas, GpuContext, TileBudget, UiFrame};
use core_engine::{CanvasSize, ViewTransform};
use glam::Vec2;
use wgpu::*;

const BACKDROP: Color = Color {
    r: 0.11,
    g: 0.11,
    b: 0.12,
    a: 1.0,
};

/// A small canvas in front of the interface, at its actual size.
pub struct Inset {
    pub canvas: GpuCanvas,
    /// Left, top, width and height in pixels.
    pub rect: [u32; 4],
}

/// Draws the canvas and the UI into any texture view; knows nothing about windows.
pub struct Renderer {
    pub gpu: GpuContext,
    pub canvas: GpuCanvas,
    /// Only shown together with the interface.
    pub inset: Option<Inset>,
    ui: UiLayer,
}

impl Renderer {
    pub fn new(gpu: GpuContext, size: CanvasSize, budget: TileBudget) -> Self {
        Self {
            canvas: GpuCanvas::new(&gpu, size, budget),
            inset: None,
            ui: UiLayer::new(&gpu.device),
            gpu,
        }
    }

    pub fn update_ui(&mut self, size: (u32, u32), frame: UiFrame) {
        self.ui.update(&self.gpu, size, frame);
    }

    /// Record and submit one frame.
    pub fn render(
        &mut self,
        target: &TextureView,
        format: TextureFormat,
        size: (u32, u32),
        view: &ViewTransform,
        show_ui: bool,
    ) {
        let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
        let viewport = Vec2::new(size.0 as f32, size.1 as f32);
        self.canvas
            .prepare(&self.gpu, &mut encoder, format, view, viewport);
        self.ui.prepare(&self.gpu.device, format);
        let inset = self.inset.as_mut().filter(|_| show_ui);
        let inset = inset.and_then(|Inset { canvas, rect }| {
            let [left, top, width, height] = *rect;
            let mut view = ViewTransform::fit(canvas.size(), viewport);
            view.zoom = 1.0;
            view.pan = Vec2::new(left as f32, top as f32);
            canvas.prepare(&self.gpu, &mut encoder, format, &view, viewport);
            // Windows can shrink before the interface has noticed.
            let width = width.min(size.0.saturating_sub(left));
            let height = height.min(size.1.saturating_sub(top));
            (width > 0 && height > 0).then_some((&*canvas, [left, top, width, height]))
        });
        {
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("frame"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: Operations {
                        load: LoadOp::Clear(BACKDROP),
                        store: StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            self.canvas.draw(&mut pass);
            if show_ui {
                self.ui.draw(&mut pass, size);
            }
            if let Some((canvas, [left, top, width, height])) = inset {
                pass.set_scissor_rect(left, top, width, height);
                canvas.draw(&mut pass);
            }
        }
        self.gpu.queue.submit([encoder.finish()]);
    }

    /// Render to an offscreen texture and read back tightly packed RGBA8. For tests and tools.
    pub fn render_to_pixels(
        &mut self,
        size: (u32, u32),
        view: &ViewTransform,
        show_ui: bool,
    ) -> Vec<u8> {
        let extent = Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: 1,
        };
        let format = TextureFormat::Rgba8Unorm;
        let texture = self.gpu.device.create_texture(&TextureDescriptor {
            label: Some("offscreen"),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let target = texture.create_view(&Default::default());
        self.render(&target, format, size, view, show_ui);

        let row = size.0 * 4;
        let padded = row.next_multiple_of(COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = self.gpu.device.create_buffer(&BufferDescriptor {
            label: Some("readback"),
            size: padded as u64 * size.1 as u64,
            usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            TexelCopyBufferInfo {
                buffer: &buffer,
                layout: TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded),
                    rows_per_image: None,
                },
            },
            extent,
        );
        self.gpu.queue.submit([encoder.finish()]);
        buffer
            .slice(..)
            .map_async(MapMode::Read, |r| r.expect("readback failed"));
        self.gpu.wait_idle();
        let mapped = buffer
            .slice(..)
            .get_mapped_range()
            .expect("buffer is mapped");
        mapped
            .chunks(padded as usize)
            .flat_map(|r| &r[..row as usize])
            .copied()
            .collect()
    }
}
