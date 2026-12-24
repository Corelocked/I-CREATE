use crate::GpuContext;
use crate::stroke::view_entry;
use brush_engine::{Dab, TipImage, plain_grain};
use bytemuck::{Pod, Zeroable};
use core_engine::TileCoord;
use std::sync::Arc;
use wgpu::*;

/// Brushes kept on the GPU, with at most 1.4 MB for each of their two images.
const MAX_BRUSHES: usize = 16;

/// A dab on one tile, as in `tip.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct DabInstance {
    center: [f32; 2],
    radii: [f32; 2],
    axis: [f32; 2],
    hardness: f32,
    flow: f32,
    grain: f32,
    paper: [f32; 3],
    flip: [f32; 2],
}

impl DabInstance {
    pub const ATTRIBUTES: [VertexAttribute; 6] = vertex_attr_array![
        0 => Float32x2, 1 => Float32x2, 2 => Float32x2, 3 => Float32x3, 4 => Float32x3,
        5 => Float32x2
    ];

    pub fn new(dab: &Dab, coord: TileCoord) -> Self {
        let [x, y] = coord.origin().map(|v| v as f32);
        let scale = dab.grain_scale.max(1.0);
        let sign = |mirrored| if mirrored { -1.0 } else { 1.0 };
        Self {
            center: [dab.pos.x - x, dab.pos.y - y],
            radii: dab.radii.to_array(),
            axis: [dab.angle.cos(), dab.angle.sin()],
            hardness: if dab.image { -1.0 } else { dab.hardness },
            flow: dab.flow,
            grain: dab.grain,
            // Small numbers, for the sake of precision.
            paper: [
                (x - dab.grain_from.x).rem_euclid(scale),
                (y - dab.grain_from.y).rem_euclid(scale),
                scale,
            ],
            flip: dab.flip.map(sign),
        }
    }
}

/// The images brushes are made of.
pub struct Tips {
    pub layout: BindGroupLayout,
    clamped: Sampler,
    pub repeated: Sampler,
    /// For brushes without an image.
    no_tip: TextureView,
    plain_grain: TextureView,
    /// Most recently used last.
    known: Vec<(Images, Group)>,
}

/// For drawing dabs, and the paper on its own.
type Group = (BindGroup, TextureView);

/// Tip and paper.
type Images = [Option<Arc<TipImage>>; 2];

impl Tips {
    pub fn new(gpu: &GpuContext) -> Self {
        let device = &gpu.device;
        let sampler = |address_mode| {
            device.create_sampler(&SamplerDescriptor {
                label: Some("brush"),
                address_mode_u: address_mode,
                address_mode_v: address_mode,
                mag_filter: FilterMode::Linear,
                min_filter: FilterMode::Linear,
                mipmap_filter: MipmapFilterMode::Linear,
                ..Default::default()
            })
        };
        let entry = |binding, ty| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::FRAGMENT,
            ty,
            count: None,
        };
        let filtering = BindingType::Sampler(SamplerBindingType::Filtering);
        Self {
            layout: device.create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: Some("brush"),
                entries: &[
                    entry(0, IMAGE),
                    entry(1, IMAGE),
                    entry(2, filtering),
                    entry(3, filtering),
                ],
            }),
            clamped: sampler(AddressMode::ClampToEdge),
            repeated: sampler(AddressMode::Repeat),
            no_tip: crate::stroke::blank(device, TextureFormat::R8Unorm),
            plain_grain: upload(gpu, &plain_grain()),
            known: Vec::new(),
        }
    }

    pub fn group(
        &mut self,
        gpu: &GpuContext,
        tip: Option<&Arc<TipImage>>,
        grain: Option<&Arc<TipImage>>,
    ) -> Group {
        let same = |a: &Option<Arc<TipImage>>, b: Option<&Arc<TipImage>>| match (a, b) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        let known = self
            .known
            .iter()
            .position(|([t, g], _)| same(t, tip) && same(g, grain));
        let entry = match known {
            Some(index) => self.known.remove(index),
            None => {
                let tip_view = tip.map(|image| upload(gpu, image));
                let paper = grain.map(|image| upload(gpu, image));
                let paper = paper.unwrap_or_else(|| self.plain_grain.clone());
                let sampler = |binding, sampler| BindGroupEntry {
                    binding,
                    resource: BindingResource::Sampler(sampler),
                };
                let group = gpu.device.create_bind_group(&BindGroupDescriptor {
                    label: Some("brush"),
                    layout: &self.layout,
                    entries: &[
                        view_entry(0, &paper),
                        view_entry(1, tip_view.as_ref().unwrap_or(&self.no_tip)),
                        sampler(2, &self.clamped),
                        sampler(3, &self.repeated),
                    ],
                });
                ([tip.cloned(), grain.cloned()], (group, paper))
            }
        };
        if self.known.len() == MAX_BRUSHES {
            self.known.remove(0);
        }
        let group = entry.1.clone();
        self.known.push(entry);
        group
    }
}

pub const IMAGE: BindingType = BindingType::Texture {
    sample_type: TextureSampleType::Float { filterable: true },
    view_dimension: TextureViewDimension::D2,
    multisampled: false,
};

fn upload(gpu: &GpuContext, image: &TipImage) -> TextureView {
    let extent = |side| Extent3d {
        width: side,
        height: side,
        depth_or_array_layers: 1,
    };
    let texture = gpu.device.create_texture(&TextureDescriptor {
        label: Some("brush image"),
        size: extent(image.side()),
        mip_level_count: image.levels().len() as u32,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TextureFormat::R8Unorm,
        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
        view_formats: &[],
    });
    for (level, pixels) in image.levels().iter().enumerate() {
        let side = image.side() >> level;
        gpu.queue.write_texture(
            TexelCopyTextureInfo {
                mip_level: level as u32,
                ..texture.as_image_copy()
            },
            pixels,
            TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(side),
                rows_per_image: None,
            },
            extent(side),
        );
    }
    texture.create_view(&Default::default())
}
