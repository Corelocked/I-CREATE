use crate::GpuContext;
use crate::distort::{DistortPass, Mesh, Part, Work};
use crate::history::{BATCH, History, mapped_tiles, read_out};
use crate::layer_tiles::LayerTiles;
use crate::masks::Masks;
use crate::picture::LoadedPicture;
use crate::tile_pool::{TILE_FORMAT, TilePool, TileSlot};
use bytemuck::{Pod, Zeroable};
use core_engine::{CanvasSize, Change, LayerId, Selection, TILE_SIZE, TileCoord, TileId};
use glam::{Affine2, Mat2, Vec2};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use wgpu::*;

/// Uniform offsets have to be multiples of this everywhere.
const STRIDE: usize = 256;
const MAX_SAMPLES: f32 = 8.0;

#[repr(C)]
#[derive(Clone, Copy, Default, Pod, Zeroable)]
struct Job {
    row_x: [f32; 4],
    row_y: [f32; 4],
    origin: [f32; 2],
    size: [f32; 2],
    samples: u32,
    vertical: u32,
    index: u32,
    lod: f32,
    beyond: [f32; 4],
}

/// Why nothing can be moved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiftError {
    /// There is no paint.
    Empty,
    /// More than the GPU can handle in one piece.
    TooLarge,
}

/// Moves, scales and turns parts of a layer, and mirrors tiles.
pub struct TransformPass {
    jobs_layout: BindGroupLayout,
    tiles_layout: BindGroupLayout,
    lift: RenderPipeline,
    place: RenderPipeline,
    flip: RenderPipeline,
    distort: DistortPass,
    sampler: Sampler,
    blank: TextureView,
    moving: Option<Moving>,
}

/// Paint that was lifted off a layer and can still be put down anywhere.
struct Moving {
    layer: LayerId,
    region: Option<Arc<Selection>>,
    lifted: TextureView,
    /// How many versions of `lifted` there are, each half as large as the one before.
    levels: u32,
    /// This is a picture from outside, which is new to the canvas wherever it is.
    is_new: bool,
    /// There was no memory for some of it.
    incomplete: bool,
    /// The sides on which it goes on beyond the canvas: left, top, right and bottom.
    goes_on: [bool; 4],
    /// Of `lifted` on the canvas.
    origin: Vec2,
    size: Vec2,
    /// Of the paint in it, on the canvas.
    bounds: [Vec2; 2],
    /// Of everything that is moved together, which is what a distortion stretches.
    whole: [Vec2; 2],
    is_mask: bool,
    /// Tiles that lost paint, whatever happens to it.
    holes: Vec<TileCoord>,
    tiles: HashMap<TileCoord, MovingTile>,
    /// Tiles that show some of the moved paint.
    covered: HashSet<TileCoord>,
    change: Change,
    /// How it lies, if it is distorted.
    mesh: Option<Mesh>,
    shown: Option<Change>,
}

struct MovingTile {
    base: Option<TileSlot>,
    live: TileSlot,
    view: TextureView,
    group: BindGroup,
}

/// The tiles that a mirrored one is made of, with their places along the axis.
type Sources = Vec<(u32, TileSlot)>;

impl TransformPass {
    pub fn new(gpu: &GpuContext) -> Self {
        let device = &gpu.device;
        let picture = |binding| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Float { filterable: true },
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let jobs_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("transform"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: BufferSize::new(size_of::<Job>() as u64),
                    },
                    count: None,
                },
                picture(1),
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let tiles_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("transformed tile"),
            entries: &[picture(0), picture(1)],
        });
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("transform"),
            bind_group_layouts: &[Some(&jobs_layout), Some(&tiles_layout)],
            immediate_size: 0,
        });
        let module = device.create_shader_module(include_wgsl!("transform.wgsl"));
        let pipeline = |entry| {
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(&layout),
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
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(TILE_FORMAT.into())],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        Self {
            lift: pipeline("fs_lift"),
            place: pipeline("fs_place"),
            flip: pipeline("fs_flip"),
            distort: DistortPass::new(device, &tiles_layout),
            jobs_layout,
            tiles_layout,
            sampler: device.create_sampler(&SamplerDescriptor {
                label: Some("transform"),
                mag_filter: FilterMode::Linear,
                min_filter: FilterMode::Linear,
                ..Default::default()
            }),
            blank: picture_texture(device, 1, 1),
            moving: None,
        }
    }

    /// One that can move another layer at the same time. It shares everything on the GPU.
    pub fn another(&self) -> Self {
        Self {
            jobs_layout: self.jobs_layout.clone(),
            tiles_layout: self.tiles_layout.clone(),
            lift: self.lift.clone(),
            place: self.place.clone(),
            flip: self.flip.clone(),
            distort: self.distort.clone(),
            sampler: self.sampler.clone(),
            blank: self.blank.clone(),
            moving: None,
        }
    }

    /// Where the paint is now, counted from where it was, unless it was pulled out of shape.
    pub fn even_change(&self) -> Option<Affine2> {
        match self.moving.as_ref()?.change {
            Change::Even(change) => Some(change),
            Change::Distorted(_) => None,
        }
    }

    pub fn is_moving(&self) -> bool {
        self.moving.is_some()
    }

    fn jobs_group(&self, gpu: &GpuContext, jobs: &[Job], lifted: &TextureView) -> BindGroup {
        let mut bytes = vec![0u8; jobs.len() * STRIDE];
        for (job, bytes) in jobs.iter().zip(bytes.chunks_mut(STRIDE)) {
            bytes[..size_of::<Job>()].copy_from_slice(bytemuck::bytes_of(job));
        }
        let buffer = gpu.device.create_buffer(&BufferDescriptor {
            label: Some("transform"),
            size: bytes.len() as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        gpu.queue.write_buffer(&buffer, 0, &bytes);
        gpu.device.create_bind_group(&BindGroupDescriptor {
            label: Some("transform"),
            layout: &self.jobs_layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::Buffer(BufferBinding {
                        buffer: &buffer,
                        offset: 0,
                        size: BufferSize::new(size_of::<Job>() as u64),
                    }),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(lifted),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::Sampler(&self.sampler),
                },
            ],
        })
    }

    fn tiles_group(&self, device: &Device, first: &TextureView, second: &TextureView) -> BindGroup {
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("transformed tile"),
            layout: &self.tiles_layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(first),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(second),
                },
            ],
        })
    }

    /// Pick up what is selected on a layer, or everything. Nothing changes until
    /// [`show`](Self::show). Returns where the paint is.
    #[expect(clippy::too_many_arguments)]
    pub fn lift(
        &mut self,
        gpu: &GpuContext,
        size: CanvasSize,
        layer: LayerId,
        region: Option<Arc<Selection>>,
        masks: &mut Masks,
        pool: &TilePool,
        tiles: &LayerTiles,
    ) -> Result<[Vec2; 2], LiftError> {
        debug_assert!(self.moving.is_none());
        let selected = |coord| region.as_ref().is_none_or(|r| r.coverage(coord).is_some());
        let mut sources: Vec<_> = tiles
            .iter()
            .filter(|(id, _)| id.layer == layer && selected(id.coord))
            .map(|(id, slot)| (id.coord, slot))
            .collect();
        sources.sort_unstable_by_key(|(coord, _)| *coord);
        let bounds = painted_bounds(gpu, size, pool, &sources, region.as_deref());
        let bounds = bounds.ok_or(LiftError::Empty)?;
        let tile = TILE_SIZE as f32;
        let origin = (bounds[0] / tile).floor() * tile;
        let end = (bounds[1] / tile).ceil() * tile;
        let extent = (end - origin).as_uvec2();
        if extent.max_element() > gpu.device.limits().max_texture_dimension_2d {
            return Err(LiftError::TooLarge);
        }
        let lifted = picture_texture(&gpu.device, extent.x, extent.y);
        // Not used by this shader, but it has to be something.
        let jobs = self.jobs_group(gpu, &[Job::default()], &self.blank);
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        {
            let mut pass = begin_pass(&mut encoder, "lift", &lifted);
            pass.set_pipeline(&self.lift);
            pass.set_bind_group(0, &jobs, &[0]);
            for &(coord, slot) in &sources {
                let [x, y] = coord.origin().map(|v| v as f32);
                let at = Vec2::new(x, y) - origin;
                if at.cmplt(Vec2::ZERO).any() || at.cmpge(end - origin).any() {
                    continue;
                }
                let mask = match &region {
                    Some(region) => masks.view(gpu, region, coord).expect("filtered above"),
                    None => masks.full.clone(),
                };
                let group = self.tiles_group(&gpu.device, &pool.level_view(slot, 0), &mask);
                pass.set_viewport(at.x, at.y, tile, tile, 0.0, 1.0);
                pass.set_bind_group(1, &group, &[]);
                pass.draw(0..3, 0..1);
            }
        }
        gpu.queue.submit([encoder.finish()]);
        let canvas = Vec2::new(size.width as f32, size.height as f32);
        self.moving = Some(Moving {
            layer,
            region,
            lifted,
            levels: 1,
            is_new: false,
            incomplete: false,
            goes_on: [false; 4],
            origin,
            size: end.min(canvas) - origin,
            bounds,
            whole: bounds,
            is_mask: false,
            holes: sources.into_iter().map(|(coord, _)| coord).collect(),
            tiles: HashMap::new(),
            covered: HashSet::new(),
            change: Affine2::IDENTITY.into(),
            mesh: None,
            shown: None,
        });
        Ok(bounds)
    }

    /// Hold a picture from outside over an empty layer, as if it was lifted off it. Its place is
    /// counted from the corner of the canvas.
    pub fn hold(&mut self, layer: LayerId, picture: &LoadedPicture, change: Affine2) {
        debug_assert!(self.moving.is_none());
        let (width, height) = picture.size();
        let size = Vec2::new(width as f32, height as f32);
        self.moving = Some(Moving {
            layer,
            region: None,
            lifted: picture.view.clone(),
            levels: picture.levels,
            is_new: true,
            incomplete: false,
            goes_on: [false; 4],
            origin: Vec2::ZERO,
            size,
            bounds: [Vec2::ZERO, size],
            whole: [Vec2::ZERO, size],
            is_mask: false,
            holes: Vec::new(),
            tiles: HashMap::new(),
            covered: HashSet::new(),
            change: change.into(),
            mesh: None,
            shown: None,
        });
    }

    /// What was lifted is a mask. Where it ends with the canvas, so does the paint, and both
    /// would get the same soft edge. What is hidden would shine through there, unless the mask
    /// goes on a little.
    pub fn go_on_beyond(&mut self, size: CanvasSize) {
        if let Some(moving) = &mut self.moving {
            let [min, max] = moving.bounds;
            let end = Vec2::new(size.width as f32, size.height as f32);
            moving.is_mask = true;
            moving.goes_on = [min.x <= 0.0, min.y <= 0.0, max.x >= end.x, max.y >= end.y];
        }
    }

    /// This is only a part of what is moved, which has these bounds. Call before changing it.
    pub fn belong_to(&mut self, whole: [Vec2; 2]) {
        if let Some(moving) = &mut self.moving {
            moving.whole = whole;
        }
    }

    /// How many more tiles the next [`show`](Self::show) takes.
    pub fn new_tiles_needed(&self, size: CanvasSize) -> usize {
        let Some(moving) = self.moving.as_ref().filter(|m| m.has_changed()) else {
            return 0;
        };
        let covered = moving.covers(size);
        let mut wanted: HashSet<_> = covered.iter().chain(&moving.holes).collect();
        wanted.retain(|coord| !moving.tiles.contains_key(coord));
        wanted.len()
    }

    /// Whether some of what is moved is not shown, for lack of memory.
    pub fn is_incomplete(&self) -> bool {
        self.moving.as_ref().is_some_and(|m| m.incomplete)
    }

    /// Put the lifted paint somewhere else, counted from where it was at first.
    pub fn set_change(&mut self, change: Change, size: CanvasSize) {
        if let Some(moving) = &mut self.moving
            && change != moving.change
            && change.is_possible()
        {
            moving.change = change;
            moving.mesh = match &change {
                Change::Even(_) => None,
                Change::Distorted(distortion) => {
                    let on_picture = |bounds: [Vec2; 2]| bounds.map(|p| p - moving.origin);
                    let part = Part {
                        used: on_picture(moving.bounds),
                        whole: on_picture(moving.whole),
                        is_mask: moving.is_mask,
                    };
                    Some(Mesh::new(distortion, &part, size))
                }
            };
        }
    }

    /// Bring the tiles up to date. Call once per frame.
    pub fn show(
        &mut self,
        gpu: &GpuContext,
        size: CanvasSize,
        masks: &mut Masks,
        pool: &mut TilePool,
        tiles: &mut LayerTiles,
        history: &mut History,
    ) {
        let Some(mut moving) = self.moving.take() else {
            return;
        };
        if !moving.has_changed() {
            self.moving = Some(moving);
            return;
        }
        moving.shown = Some(moving.change);
        moving.incomplete = false;
        let covered = moving.covers(size);
        let mut wanted: Vec<_> = covered.iter().chain(&moving.holes).copied().collect();
        wanted.sort_unstable();
        wanted.dedup();
        let layer = moving.layer;
        moving.tiles.retain(|coord, tile| {
            let keep = wanted.binary_search(coord).is_ok();
            if !keep {
                let coord = *coord;
                tiles.set(TileId { layer, coord }, tile.base);
                pool.release(tile.live);
            }
            keep
        });

        let mut dirty = Vec::new();
        for coord in wanted {
            let id = TileId { layer, coord };
            let known = moving.tiles.contains_key(&coord);
            if !known {
                let Ok(live) = history.alloc(gpu, pool) else {
                    log::error!("out of tile memory, part of what is moved is missing");
                    moving.incomplete = true;
                    continue;
                };
                let base = tiles.set(id, Some(live));
                let hole = match &moving.region {
                    None => Some(masks.full.clone()),
                    Some(region) => masks.view(gpu, region, coord),
                };
                let base_view = base.map(|slot| pool.level_view(slot, 0));
                let group = self.tiles_group(
                    &gpu.device,
                    base_view.as_ref().unwrap_or(&self.blank),
                    hole.as_ref().unwrap_or(&masks.empty),
                );
                let view = pool.level_view(live, 0);
                let tile = MovingTile {
                    base,
                    live,
                    view,
                    group,
                };
                moving.tiles.insert(coord, tile);
            } else if !covered.contains(&coord) && !moving.covered.contains(&coord) {
                // Just the hole, as before.
                continue;
            }
            dirty.push(coord);
        }
        moving.covered = covered;
        if !dirty.is_empty() {
            match (&moving.change, &moving.mesh) {
                (Change::Even(change), _) => self.draw_even(gpu, &moving, change, &dirty),
                (_, Some(mesh)) => {
                    let work = dirty.iter().map(|&coord| {
                        let tile = &moving.tiles[&coord];
                        Work {
                            coord,
                            base: &tile.group,
                            target: &tile.view,
                        }
                    });
                    let work: Vec<_> = work.collect();
                    let picture = (&moving.lifted, moving.levels);
                    (self.distort).draw(gpu, picture, &self.sampler, mesh, &work);
                }
                (Change::Distorted(_), None) => unreachable!("set together"),
            }
        }
        for coord in dirty {
            tiles.repainted(TileId { layer, coord }, moving.tiles[&coord].live);
        }
        self.moving = Some(moving);
    }

    /// Draw what is moved, scaled and turned onto these tiles.
    fn draw_even(&self, gpu: &GpuContext, moving: &Moving, change: &Affine2, dirty: &[TileCoord]) {
        let back = change.inverse();
        let (samples, lod) = sampling(back.matrix2, moving.levels);
        let beyond = moving.beyond(&back);
        let back = Affine2::from_translation(-moving.origin) * back;
        let (m, t) = (back.matrix2, back.translation);
        let jobs: Vec<_> = dirty
            .iter()
            .map(|coord| Job {
                row_x: [m.x_axis.x, m.y_axis.x, t.x, 0.0],
                row_y: [m.x_axis.y, m.y_axis.y, t.y, 0.0],
                origin: coord.origin().map(|v| v as f32),
                size: moving.size.to_array(),
                samples,
                lod,
                beyond,
                ..Default::default()
            })
            .collect();
        let group = self.jobs_group(gpu, &jobs, &moving.lifted);
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        for (i, coord) in dirty.iter().enumerate() {
            let tile = &moving.tiles[coord];
            let mut pass = begin_pass(&mut encoder, "place", &tile.view);
            pass.set_pipeline(&self.place);
            pass.set_bind_group(0, &group, &[(i * STRIDE) as u32]);
            pass.set_bind_group(1, &tile.group, &[]);
            pass.draw(0..3, 0..1);
        }
        gpu.queue.submit([encoder.finish()]);
    }

    /// Stop moving. When keeping it, returns what each changed tile held before.
    pub fn finish(
        &mut self,
        keep: bool,
        pool: &mut TilePool,
        tiles: &mut LayerTiles,
    ) -> Vec<(TileId, Option<TileSlot>)> {
        let Some(moving) = self.moving.take() else {
            return Vec::new();
        };
        self.distort.rest();
        let keep = keep && (moving.is_new || moving.change != Affine2::IDENTITY.into());
        let layer = moving.layer;
        let mut replaced = Vec::new();
        for (coord, tile) in moving.tiles {
            let id = TileId { layer, coord };
            if keep {
                replaced.push((id, tile.base));
            } else {
                tiles.set(id, tile.base);
                pool.release(tile.live);
            }
        }
        replaced
    }

    /// Draw mirrored tiles into slots of their own.
    pub fn flip(
        &self,
        gpu: &GpuContext,
        size: CanvasSize,
        vertical: bool,
        pool: &TilePool,
        work: &[(TileCoord, Sources, TileSlot)],
    ) {
        if work.is_empty() {
            return;
        }
        let jobs: Vec<_> = work
            .iter()
            .map(|(coord, sources, _)| Job {
                origin: coord.origin().map(|v| v as f32),
                size: [size.width as f32, size.height as f32],
                vertical: vertical as u32,
                index: sources[0].0,
                ..Default::default()
            })
            .collect();
        let group = self.jobs_group(gpu, &jobs, &self.blank);
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        for (i, (_, sources, slot)) in work.iter().enumerate() {
            let views: Vec<_> = sources
                .iter()
                .map(|(_, slot)| pool.level_view(*slot, 0))
                .collect();
            let second = views.get(1).unwrap_or(&self.blank);
            let tiles = self.tiles_group(&gpu.device, &views[0], second);
            let target = pool.level_view(*slot, 0);
            let mut pass = begin_pass(&mut encoder, "flip", &target);
            pass.set_pipeline(&self.flip);
            pass.set_bind_group(0, &group, &[(i * STRIDE) as u32]);
            pass.set_bind_group(1, &tiles, &[]);
            pass.draw(0..3, 0..1);
        }
        gpu.queue.submit([encoder.finish()]);
    }
}

impl Moving {
    /// Since it was shown.
    fn has_changed(&self) -> bool {
        match self.shown {
            Some(shown) => shown != self.change,
            None => self.is_new || self.change != Affine2::IDENTITY.into(),
        }
    }

    /// How far it goes on at each side, in its own pixels: enough for one of its own and one of
    /// the canvas.
    fn beyond(&self, back: &Affine2) -> [f32; 4] {
        let back = back.matrix2;
        let most = 1.0 + back.x_axis.length().max(back.y_axis.length());
        self.goes_on.map(|on| if on { most } else { 0.0 })
    }

    /// Whether a tile gets some of the picture. The box around a turned one is much larger.
    fn reaches(&self, back: &Affine2, coord: TileCoord) -> bool {
        let [x, y] = coord.origin().map(|v| v as f32);
        let (lo, hi) = (
            Vec2::new(x, y) - 1.0,
            Vec2::new(x, y) + TILE_SIZE as f32 + 1.0,
        );
        let corners = [lo, Vec2::new(hi.x, lo.y), hi, Vec2::new(lo.x, hi.y)]
            .map(|p| back.transform_point2(p));
        let lo = corners.into_iter().reduce(Vec2::min).unwrap();
        let hi = corners.into_iter().reduce(Vec2::max).unwrap();
        // The soft edge is half a pixel of the picture wide.
        hi.cmpgt(self.bounds[0] - 0.5).all() && lo.cmplt(self.bounds[1] + 0.5).all()
    }

    /// The tiles that the paint may reach where it is now.
    fn covers(&self, size: CanvasSize) -> HashSet<TileCoord> {
        let change = match (&self.change, &self.mesh) {
            (Change::Even(change), _) => change,
            (_, mesh) => return mesh.iter().flat_map(|m| m.tiles.keys().copied()).collect(),
        };
        let [mut lo, mut hi] = self.bounds;
        if self.is_new {
            (lo, hi) = (lo - 0.5, hi + 0.5);
        }
        let back = change.inverse();
        let [left, top, right, bottom] = self.beyond(&back);
        (lo, hi) = (lo - Vec2::new(left, top), hi + Vec2::new(right, bottom));
        let corners = [lo, Vec2::new(hi.x, lo.y), hi, Vec2::new(lo.x, hi.y)]
            .map(|p| change.transform_point2(p));
        // Soft edges reach half a pixel further.
        let lo = corners.into_iter().reduce(Vec2::min).unwrap() - 0.5;
        let hi = corners.into_iter().reduce(Vec2::max).unwrap() + 0.5;
        let (cols, rows) = size.tile_counts();
        let range = |lo: f32, hi: f32, count: u32| {
            let tile = TILE_SIZE as f32;
            // Negative floats saturate to 0 in `as u32`.
            ((lo / tile).floor() as u32).min(count)..((hi / tile).ceil() as u32).min(count)
        };
        let xs = range(lo.x, hi.x, cols);
        range(lo.y, hi.y, rows)
            .flat_map(|y| xs.clone().map(move |x| TileCoord { x, y }))
            .filter(|coord| !self.is_new || self.reaches(&back, *coord))
            .collect()
    }
}

/// How often to look at the picture for each pixel, and at which of its smaller versions, given
/// the way from the canvas to the picture.
fn sampling(back: Mat2, levels: u32) -> (u32, f32) {
    let shrunk = back.x_axis.length().max(back.y_axis.length());
    // If only one side is shrunk, the other one should stay sharp.
    let least = back.row(0).length().min(back.row(1).length());
    let level = least
        .log2()
        .floor()
        .max((shrunk / MAX_SAMPLES).log2().ceil())
        .clamp(0.0, (levels - 1) as f32);
    let left = shrunk / level.exp2();
    let samples = (left - 0.01).ceil().clamp(1.0, MAX_SAMPLES);
    (samples as u32, level)
}

/// For each tile that has something on it once the canvas is mirrored, where that comes from.
pub fn flip_sources(
    size: CanvasSize,
    vertical: bool,
    tiles: impl Iterator<Item = (TileCoord, TileSlot)>,
) -> HashMap<TileCoord, Sources> {
    let length = if vertical { size.height } else { size.width };
    let mut wanted: HashMap<TileCoord, Sources> = HashMap::new();
    for (coord, slot) in tiles {
        let index = if vertical { coord.y } else { coord.x };
        let start = index * TILE_SIZE;
        let end = (start + TILE_SIZE).min(length);
        for to in (length - end) / TILE_SIZE..=(length - 1 - start) / TILE_SIZE {
            let coord = if vertical {
                TileCoord { y: to, ..coord }
            } else {
                TileCoord { x: to, ..coord }
            };
            wanted.entry(coord).or_default().push((index, slot));
        }
    }
    wanted
}

/// The smallest box around all paint that is selected, reading it back from the GPU.
pub fn painted_bounds(
    gpu: &GpuContext,
    size: CanvasSize,
    pool: &TilePool,
    tiles: &[(TileCoord, TileSlot)],
    region: Option<&Selection>,
) -> Option<[Vec2; 2]> {
    let (mut lo, mut hi) = ([u32::MAX; 2], [0u32; 2]);
    for batch in tiles.chunks(BATCH) {
        let buffer = read_out(batch.iter().map(|(_, slot)| *slot), gpu, pool);
        buffer
            .slice(..)
            .map_async(MapMode::Read, |r| r.expect("reading the layer failed"));
        gpu.wait_idle();
        for ((coord, _), pixels) in batch.iter().zip(mapped_tiles(&buffer)) {
            let [left, top] = coord.origin();
            let coverage = region.and_then(|r| r.coverage(*coord));
            let columns = TILE_SIZE.min(size.width - left) as usize;
            let rows = TILE_SIZE.min(size.height - top) as usize;
            for y in 0..rows {
                let row = &pixels[y * TILE_SIZE as usize * 4..][..columns * 4];
                let painted =
                    |x: usize| row[x * 4 + 3] > 0 && coverage.is_none_or(|c| c.at(x, y) > 0);
                let Some(first) = (0..columns).find(|&x| painted(x)) else {
                    continue;
                };
                let last = (first..columns).rfind(|&x| painted(x)).unwrap_or(first);
                let y = top + y as u32;
                lo = [lo[0].min(left + first as u32), lo[1].min(y)];
                hi = [hi[0].max(left + last as u32 + 1), hi[1].max(y + 1)];
            }
        }
    }
    (hi[0] > 0).then(|| [lo, hi].map(|[x, y]| Vec2::new(x as f32, y as f32)))
}

fn picture_texture(device: &Device, width: u32, height: u32) -> TextureView {
    let texture = device.create_texture(&TextureDescriptor {
        label: Some("lifted paint"),
        size: Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TILE_FORMAT,
        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    texture.create_view(&Default::default())
}

fn begin_pass<'a>(
    encoder: &'a mut CommandEncoder,
    label: &str,
    view: &TextureView,
) -> RenderPass<'a> {
    encoder.begin_render_pass(&RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: Operations {
                load: LoadOp::Clear(Color::TRANSPARENT),
                store: StoreOp::Store,
            },
        })],
        ..Default::default()
    })
}
