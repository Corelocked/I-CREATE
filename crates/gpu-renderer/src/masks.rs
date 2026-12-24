use crate::GpuContext;
use core_engine::{Coverage, Selection, TILE_SIZE, TileCoord};
use std::collections::HashMap;
use std::sync::Arc;
use wgpu::*;

/// Selections as textures, one for each tile that is partly selected.
pub struct Masks {
    /// A single pixel, which shaders stretch over the whole tile.
    pub full: TextureView,
    pub empty: TextureView,
    of: Option<Arc<Selection>>,
    views: HashMap<TileCoord, TextureView>,
}

impl Masks {
    pub fn new(gpu: &GpuContext) -> Self {
        Self {
            full: upload(gpu, 1, &[255]),
            empty: upload(gpu, 1, &[0]),
            of: None,
            views: HashMap::new(),
        }
    }

    /// `None` where nothing is selected.
    pub fn view(
        &mut self,
        gpu: &GpuContext,
        selection: &Arc<Selection>,
        coord: TileCoord,
    ) -> Option<TextureView> {
        let pixels = match selection.coverage(coord)? {
            Coverage::Full => return Some(self.full.clone()),
            Coverage::Part(pixels) => pixels,
        };
        if !self
            .of
            .as_ref()
            .is_some_and(|of| Arc::ptr_eq(of, selection))
        {
            self.of = Some(selection.clone());
            self.views.clear();
        }
        let view = self.views.entry(coord);
        Some(
            view.or_insert_with(|| upload(gpu, TILE_SIZE, pixels))
                .clone(),
        )
    }
}

fn upload(gpu: &GpuContext, side: u32, pixels: &[u8]) -> TextureView {
    let texture = gpu.device.create_texture(&TextureDescriptor {
        label: Some("selection"),
        size: Extent3d {
            width: side,
            height: side,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TextureFormat::R8Unorm,
        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
        view_formats: &[],
    });
    gpu.queue.write_texture(
        texture.as_image_copy(),
        pixels,
        TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(side),
            rows_per_image: None,
        },
        texture.size(),
    );
    texture.create_view(&Default::default())
}
