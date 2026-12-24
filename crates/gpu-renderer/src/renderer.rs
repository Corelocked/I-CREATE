use crate::canvas::Look;
use crate::layer_previews::{LayerPreviews, PreviewProgress};
use crate::ui_layer::UiLayer;
use crate::{GpuCanvas, GpuContext, TileBudget, UiFrame};
use core_engine::{CanvasSize, LayerId, ViewTransform};
use glam::Vec2;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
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
    previews: LayerPreviews,
}

impl Renderer {
    pub fn new(gpu: GpuContext, size: CanvasSize, budget: TileBudget) -> Self {
        Self {
            canvas: GpuCanvas::new(&gpu, size, budget),
            inset: None,
            ui: UiLayer::new(&gpu.device),
            previews: LayerPreviews::default(),
            gpu,
        }
    }

    pub fn update_ui(&mut self, size: (u32, u32), frame: UiFrame) {
        self.ui.update(&self.gpu, size, frame);
    }

    /// Bring small pictures of the paint on `layers` up to date, a few at a time and the first
    /// ones first. Neither changes the document nor ends anything that is in progress.
    pub fn update_previews(&mut self, size: (u32, u32), layers: &[LayerId]) -> PreviewProgress {
        let (egui, canvas) = (&mut self.ui.egui, &mut self.canvas);
        self.previews.update(&self.gpu, egui, canvas, size, layers)
    }

    /// What the interface can show them as. Layers without paint have none.
    pub fn previews(&self) -> impl Iterator<Item = (LayerId, egui::TextureId)> + '_ {
        self.previews.textures()
    }

    /// Free their memory.
    pub fn forget_previews(&mut self) {
        self.previews.clear(&mut self.ui.egui);
    }

    /// The width of a preview and its premultiplied RGBA8, waiting for the GPU. For tests.
    pub fn preview_pixels(&self, layer: LayerId) -> Option<(u32, Vec<u8>)> {
        let texture = self.previews.texture(layer)?;
        Some((
            texture.width(),
            read_back(&self.gpu, texture).wait(&self.gpu),
        ))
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
        let pending = self.start_reading(size, view, show_ui);
        pending.wait(&self.gpu)
    }

    /// The whole canvas, stretched to `size`, without anything the tools show on top. Where
    /// there is no paper it is white, or else a checkerboard.
    pub fn picture(&mut self, size: (u32, u32), white: bool) -> PendingPixels {
        self.canvas.look = if white { Look::White } else { Look::Checkered };
        let canvas = self.canvas.size();
        let sides = Vec2::new(size.0 as f32, size.1 as f32);
        let zoom = sides / Vec2::new(canvas.width as f32, canvas.height as f32);
        let view = ViewTransform {
            pan: Vec2::ZERO,
            zoom: zoom.max_element(),
            rotation: 0.0,
            mirrored: false,
        };
        let pending = self.start_reading(size, &view, false);
        self.canvas.look = Look::Screen;
        pending
    }

    fn start_reading(
        &mut self,
        size: (u32, u32),
        view: &ViewTransform,
        show_ui: bool,
    ) -> PendingPixels {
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
        read_back(&self.gpu, &texture)
    }
}

/// Start reading a texture with 4 bytes per pixel.
fn read_back(gpu: &GpuContext, texture: &Texture) -> PendingPixels {
    let row = texture.width() * 4;
    let padded = row.next_multiple_of(COPY_BYTES_PER_ROW_ALIGNMENT);
    let buffer = gpu.device.create_buffer(&BufferDescriptor {
        label: Some("readback"),
        size: padded as u64 * texture.height() as u64,
        usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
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
        texture.size(),
    );
    gpu.queue.submit([encoder.finish()]);
    let (sender, mapped) = channel();
    buffer.slice(..).map_async(MapMode::Read, move |result| {
        // Nobody may be waiting any more.
        let _ = sender.send(result.is_ok());
    });
    PendingPixels {
        buffer,
        row,
        padded,
        mapped,
    }
}

/// A picture on its way from the GPU.
pub struct PendingPixels {
    buffer: Buffer,
    row: u32,
    padded: u32,
    mapped: Receiver<bool>,
}

impl PendingPixels {
    /// Tightly packed RGBA8, or this again if it is not there yet. `Ok(None)` if it was lost.
    pub fn try_take(self, gpu: &GpuContext) -> Result<Option<Vec<u8>>, Self> {
        if let Err(e) = gpu.device.poll(PollType::Poll) {
            log::warn!("asking the GPU failed: {e}");
        }
        match self.mapped.try_recv() {
            Ok(true) => Ok(Some(self.read())),
            Ok(false) | Err(TryRecvError::Disconnected) => Ok(None),
            Err(TryRecvError::Empty) => Err(self),
        }
    }

    pub fn wait(self, gpu: &GpuContext) -> Vec<u8> {
        gpu.wait_idle();
        assert_eq!(self.mapped.recv(), Ok(true), "readback failed");
        self.read()
    }

    fn read(&self) -> Vec<u8> {
        let mapped = self.buffer.slice(..).get_mapped_range();
        mapped
            .expect("buffer is mapped")
            .chunks(self.padded as usize)
            .flat_map(|r| &r[..self.row as usize])
            .copied()
            .collect()
    }
}
