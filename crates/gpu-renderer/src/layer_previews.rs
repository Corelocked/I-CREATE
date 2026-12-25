use crate::tile_pool::{MIP_LEVELS, TILE_FORMAT, TileSlot};
use crate::{GpuCanvas, GpuContext};
use bytemuck::{Pod, Zeroable};
use core_engine::{CanvasSize, LayerId, TILE_SIZE, TileCoord};
use std::collections::HashMap;
use wgpu::*;

/// Drawn at most at once, so that a panel full of them opens smoothly.
const PER_FRAME: usize = 4;
/// Tiles prepared for it at once. Large layers take several frames.
const MIPS_PER_FRAME: usize = 64;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Item {
    origin: [f32; 2],
    size: [f32; 2],
    scale: [f32; 2],
    picture: [f32; 2],
    lod: f32,
    layer: u32,
}

/// What came of an update of the previews.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PreviewProgress {
    /// Some look different now.
    pub changed: bool,
    /// Not all are done, so ask again in the next frame.
    pub more: bool,
}

/// What a preview was made from, and how large it is.
#[derive(Clone, Copy, PartialEq)]
struct Origin {
    version: u64,
    canvas: CanvasSize,
    size: (u32, u32),
}

struct Preview {
    origin: Origin,
    /// `None` if there is no paint.
    picture: Option<Picture>,
}

struct Picture {
    texture: Texture,
    view: TextureView,
    /// What the interface knows it as.
    id: egui::TextureId,
}

/// Small pictures of single layers and of their masks, for the interface. They only read tiles,
/// and take none.
#[derive(Default)]
pub struct LayerPreviews {
    pipeline: Option<RenderPipeline>,
    previews: HashMap<LayerId, Preview>,
}

impl LayerPreviews {
    /// Those of layers that have paint.
    pub fn textures(&self) -> impl Iterator<Item = (LayerId, egui::TextureId)> + '_ {
        let previews = self.previews.iter();
        previews.filter_map(|(&layer, p)| Some((layer, p.picture.as_ref()?.id)))
    }

    pub fn texture(&self, layer: LayerId) -> Option<&Texture> {
        Some(&self.previews.get(&layer)?.picture.as_ref()?.texture)
    }

    pub fn clear(&mut self, egui: &mut egui_wgpu::Renderer) {
        for (_, preview) in self.previews.drain() {
            free(preview.picture, egui);
        }
    }

    /// Bring those of `layers` up to date, the first ones first, and forget those of layers that
    /// are gone. All others stay as they are.
    pub fn update(
        &mut self,
        gpu: &GpuContext,
        egui: &mut egui_wgpu::Renderer,
        canvas: &mut GpuCanvas,
        size: (u32, u32),
        layers: &[LayerId],
    ) -> PreviewProgress {
        let mut progress = PreviewProgress::default();
        let exists = |id| canvas.layers().owns_tiles(id);
        for (_, gone) in self.previews.extract_if(|&id, _| !exists(id)) {
            free(gone.picture, egui);
            progress.changed = true;
        }
        let mut encoder = None;
        let (mut drawn, mut mips) = (0, 0);
        for &layer in layers {
            let origin = Origin {
                version: canvas.layer_version(layer),
                canvas: canvas.size(),
                size,
            };
            let old = self.previews.get(&layer);
            if !canvas.layers().owns_tiles(layer) || old.is_some_and(|p| p.origin == origin) {
                continue;
            }
            if drawn == PER_FRAME {
                progress.more = true;
                break;
            }
            let (pool, tiles) = canvas.pixels();
            let own = tiles.iter().filter(|(tile, _)| tile.layer == layer);
            let mut own: Vec<_> = own.map(|(tile, slot)| (tile.coord, slot)).collect();
            let sides = [origin.canvas.width as f32, origin.canvas.height as f32];
            let scale = [sides[0] / size.0 as f32, sides[1] / size.1 as f32];
            let lod = scale[0].max(scale[1]).log2().floor();
            let lod = lod.clamp(0.0, (MIP_LEVELS - 1) as f32);
            if lod > 0.0 {
                let stale = own.iter().map(|(_, slot)| *slot);
                let stale: Vec<_> = stale.filter(|s| tiles.stale_mips.contains(s)).collect();
                let room = MIPS_PER_FRAME - mips;
                for &slot in stale.iter().take(room) {
                    let encoder = encoder.get_or_insert_with(|| new_encoder(gpu));
                    tiles.stale_mips.remove(&slot);
                    pool.generate_mips(&gpu.device, encoder, slot);
                    mips += 1;
                }
                if stale.len() > room {
                    progress.more = true;
                    break;
                }
            }
            let old = self.previews.remove(&layer);
            progress.changed |=
                !own.is_empty() || old.as_ref().is_some_and(|p| p.picture.is_some());
            let mut picture = old.and_then(|old| {
                let fits = old.origin.size == size && !own.is_empty();
                if !fits {
                    free(old.picture, egui);
                    return None;
                }
                old.picture
            });
            if !own.is_empty() {
                drawn += 1;
                let picture = picture.get_or_insert_with(|| new_picture(gpu, egui, size));
                own.sort_unstable_by_key(|(_, slot)| slot.slab());
                let items = items(&own, origin, scale, lod);
                let buffer = gpu.device.create_buffer(&BufferDescriptor {
                    label: Some("layer preview"),
                    size: size_of_val(items.as_slice()) as u64,
                    usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                gpu.queue
                    .write_buffer(&buffer, 0, bytemuck::cast_slice(&items));
                let pipeline = &*(self.pipeline)
                    .get_or_insert_with(|| create_pipeline(&gpu.device, &pool.layout));
                let encoder = encoder.get_or_insert_with(|| new_encoder(gpu));
                let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                    label: Some("layer preview"),
                    color_attachments: &[Some(RenderPassColorAttachment {
                        view: &picture.view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: Operations {
                            load: LoadOp::Clear(Color::TRANSPARENT),
                            store: StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                });
                pass.set_pipeline(pipeline);
                pass.set_vertex_buffer(0, buffer.slice(..));
                let mut first = 0;
                for part in own.chunk_by(|(_, a), (_, b)| a.slab() == b.slab()) {
                    let end = first + part.len() as u32;
                    pass.set_bind_group(0, pool.bind_group(part[0].1.slab()), &[]);
                    pass.draw(0..4, first..end);
                    first = end;
                }
            }
            self.previews.insert(layer, Preview { origin, picture });
        }
        if let Some(encoder) = encoder {
            gpu.queue.submit([encoder.finish()]);
        }
        progress
    }
}

fn free(picture: Option<Picture>, egui: &mut egui_wgpu::Renderer) {
    if let Some(picture) = picture {
        egui.free_texture(&picture.id);
    }
}

fn new_encoder(gpu: &GpuContext) -> CommandEncoder {
    gpu.device.create_command_encoder(&Default::default())
}

fn new_picture(gpu: &GpuContext, egui: &mut egui_wgpu::Renderer, size: (u32, u32)) -> Picture {
    let texture = gpu.device.create_texture(&TextureDescriptor {
        label: Some("layer preview"),
        size: Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TILE_FORMAT,
        usage: TextureUsages::RENDER_ATTACHMENT
            | TextureUsages::TEXTURE_BINDING
            | TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = texture.create_view(&Default::default());
    let id = egui.register_native_texture(&gpu.device, &view, FilterMode::Linear);
    Picture { texture, view, id }
}

fn items(tiles: &[(TileCoord, TileSlot)], origin: Origin, scale: [f32; 2], lod: f32) -> Vec<Item> {
    let Origin { canvas, size, .. } = origin;
    let item = |&(coord, slot): &(TileCoord, TileSlot)| {
        let [x, y] = coord.origin();
        Item {
            origin: [x as f32, y as f32],
            // Paint past the edge of the canvas is not part of the picture.
            size: [
                TILE_SIZE.min(canvas.width - x) as f32,
                TILE_SIZE.min(canvas.height - y) as f32,
            ],
            scale,
            picture: [size.0 as f32, size.1 as f32],
            lod,
            layer: slot.layer(),
        }
    };
    tiles.iter().map(item).collect()
}

fn create_pipeline(device: &Device, tiles: &BindGroupLayout) -> RenderPipeline {
    let module = device.create_shader_module(include_wgsl!("preview.wgsl"));
    let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
        label: Some("layer preview"),
        bind_group_layouts: &[Some(tiles)],
        immediate_size: 0,
    });
    // The parts of a pixel that lie in different tiles add up to the whole.
    let add = BlendComponent {
        src_factor: BlendFactor::One,
        dst_factor: BlendFactor::One,
        operation: BlendOperation::Add,
    };
    device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some("layer preview"),
        layout: Some(&layout),
        vertex: VertexState {
            module: &module,
            entry_point: Some("vs"),
            compilation_options: Default::default(),
            buffers: &[Some(VertexBufferLayout {
                array_stride: size_of::<Item>() as u64,
                step_mode: VertexStepMode::Instance,
                attributes: &vertex_attr_array![
                    0 => Float32x2, 1 => Float32x2, 2 => Float32x2, 3 => Float32x2,
                    4 => Float32, 5 => Uint32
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
            module: &module,
            entry_point: Some("fs"),
            compilation_options: Default::default(),
            targets: &[Some(ColorTargetState {
                format: TILE_FORMAT,
                blend: Some(BlendState {
                    color: add,
                    alpha: add,
                }),
                write_mask: ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}
