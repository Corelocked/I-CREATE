//! Paint in perspective, or pulled like cloth, drawn as a mesh of triangles.

use crate::GpuContext;
use crate::tile_pool::TILE_FORMAT;
use bytemuck::{Pod, Zeroable};
use core_engine::{CanvasSize, Distortion, TILE_SIZE, TileCoord};
use glam::{Vec2, vec2};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use wgpu::util::{BufferInitDescriptor, DeviceExt};
use wgpu::*;

/// Uniform offsets have to be multiples of this everywhere.
const STRIDE: usize = 256;
/// All GPUs can do this many, and twice the size makes it four times as many.
const SAMPLES: u32 = 4;
/// How far straight pieces may be from the curve they stand for, in pixels.
const TOLERANCE: f32 = 0.2;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Vertex {
    /// On the canvas.
    pos: [f32; 2],
    near: f32,
    /// In the picture.
    at: [f32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Job {
    origin: [f32; 2],
    levels: f32,
    padding: f32,
    low: [f32; 2],
    high: [f32; 2],
}

/// What to draw, in pixels of the picture.
pub struct Part {
    /// Everything else in the picture is empty.
    pub used: [Vec2; 2],
    /// What the distortion stretches. Others can be moved together with this picture.
    pub whole: [Vec2; 2],
    pub is_mask: bool,
}

/// A picture cut into triangles, sorted by the tiles that they show on. Where it is folded, later
/// parts are in front of earlier ones.
pub struct Mesh {
    /// The part of the picture that is used.
    used: [Vec2; 2],
    is_mask: bool,
    vertices: Vec<Vertex>,
    pub tiles: HashMap<TileCoord, Vec<[u32; 3]>>,
}

impl Mesh {
    pub fn new(distortion: &Distortion, part: &Part, size: CanvasSize) -> Self {
        let cells = cells(distortion);
        let [start, end] = part.whole;
        let whole = end - start;
        let [mut lo, mut hi] = part.used;
        if part.is_mask {
            // Where it is empty it shows what is there, which counts as well where it is folded.
            [lo, hi] = part.whole;
        }
        let mut used = part.used;
        if part.is_mask {
            // Only ends where there is more paint beside it.
            let far = Vec2::splat(1e6);
            used[0] = Vec2::select(used[0].cmple(start + 0.01), used[0] - far, used[0]);
            used[1] = Vec2::select(used[1].cmpge(end - 0.01), used[1] + far, used[1]);
        }
        let mut mesh = Self {
            used,
            is_mask: part.is_mask,
            vertices: Vec::new(),
            tiles: HashMap::new(),
        };
        if lo.cmpge(hi).any() {
            return mesh;
        }
        let [lo, hi] = [lo, hi].map(|p| (p - start) / whole);
        // All that is moved together is cut along the same lines, to stay together.
        let (xs, ys) = (cuts(lo.x, hi.x, cells), cuts(lo.y, hi.y, cells));
        for &y in &ys {
            for &x in &xs {
                let place = vec2(x, y);
                mesh.vertices.push(Vertex {
                    pos: distortion.at(place).to_array(),
                    near: distortion.nearness(place),
                    at: (start + whole * place).to_array(),
                });
            }
        }
        for y in 0..ys.len() - 1 {
            for x in 0..xs.len() - 1 {
                mesh.add_cell(y * xs.len() + x, xs.len(), size);
            }
        }
        mesh
    }

    fn add_cell(&mut self, first: usize, row: usize, size: CanvasSize) {
        let (first, below) = (first as u32, (first + row) as u32);
        for corners in [[first, first + 1, below + 1], [first, below + 1, below]] {
            let points = corners.map(|i| self.vertices[i as usize].pos.into());
            for coord in touched(points, size) {
                self.tiles.entry(coord).or_default().push(corners);
            }
        }
    }
}

/// Where to cut one side between two places, if all of it is cut into so many cells.
fn cuts(lo: f32, hi: f32, cells: usize) -> Vec<f32> {
    let lines = (0..=cells).map(|i| i as f32 / cells as f32);
    let mut cuts = vec![lo];
    // Without slivers, which come from rounding.
    cuts.extend(lines.filter(|line| *line > lo + 1e-5 && *line < hi - 1e-5));
    cuts.push(hi);
    cuts
}

/// Into how many pieces to cut each side.
fn cells(distortion: &Distortion) -> usize {
    if !distortion.is_pulled() {
        // Triangles are exact in perspective.
        return 1;
    }
    let pulls = distortion.pulls();
    let side = Distortion::SIDE;
    let at = |x: usize, y: usize| pulls[y * side + x];
    let (mut bent, mut twisted) = (0f32, 0f32);
    for a in 0..side {
        for b in 1..side - 1 {
            for [p, q, r] in [
                [at(b - 1, a), at(b, a), at(b + 1, a)],
                [at(a, b - 1), at(a, b), at(a, b + 1)],
            ] {
                bent = bent.max((p - 2.0 * q + r).length());
            }
        }
    }
    for y in 1..side {
        for x in 1..side {
            let twist = at(x, y) - at(x - 1, y) - at(x, y - 1) + at(x - 1, y - 1);
            twisted = twisted.max(twist.length());
        }
    }
    // Between two points, the second derivative is at most three times the largest difference of
    // differences, and a straight piece is off by an eighth of it.
    let curve = 6.0 * bent + 4.0 * twisted;
    let pieces = (curve / (8.0 * TOLERANCE)).sqrt().ceil();
    // Pieces far away are larger than they look.
    let depth = Distortion::CORNERS
        .map(|c| 1.0 / distortion.nearness(c))
        .into_iter()
        .fold(1.0, f32::max);
    let least = if depth > 1.05 { 8.0 + depth * 0.7 } else { 4.0 };
    // Bends that long hide the corners between the pieces.
    pieces.clamp(least, 24.0) as usize * (side - 1)
}

/// The tiles of the canvas that a triangle touches.
fn touched(points: [Vec2; 3], size: CanvasSize) -> impl Iterator<Item = TileCoord> {
    let tile = TILE_SIZE as f32;
    let lo = points.into_iter().reduce(Vec2::min).unwrap();
    let hi = points.into_iter().reduce(Vec2::max).unwrap();
    let (cols, rows) = size.tile_counts();
    let range = |lo: f32, hi: f32, count: u32| {
        // Negative floats saturate to 0 in `as u32`.
        ((lo / tile).floor() as u32).min(count)..((hi / tile).ceil() as u32).min(count)
    };
    let sides = [0, 1, 2].map(|i| {
        let (a, b) = (points[i], points[(i + 1) % 3]);
        let across = (b - a).perp();
        (across, across.dot(a), across.dot(points[(i + 2) % 3]))
    });
    let (xs, ys) = (range(lo.x, hi.x, cols), range(lo.y, hi.y, rows));
    ys.flat_map(move |y| xs.clone().map(move |x| TileCoord { x, y }))
        .filter(move |coord| {
            // GPUs round positions a little.
            let half = Vec2::splat(tile * 0.5 + 0.1);
            let middle = vec2(coord.x as f32 + 0.5, coord.y as f32 + 0.5) * tile;
            // Not if all of the tile is on the other side of one of the lines.
            sides.iter().all(|&(across, line, inside)| {
                let (at, reach) = (across.dot(middle), across.abs().dot(half));
                if inside >= line {
                    at + reach >= line
                } else {
                    at - reach <= line
                }
            })
        })
}

/// Draws meshes onto tiles. Clones share everything.
#[derive(Clone)]
pub struct DistortPass {
    picture_layout: BindGroupLayout,
    drawn_layout: BindGroupLayout,
    draw: RenderPipeline,
    /// Where it is folded, only the part in front counts.
    draw_mask: RenderPipeline,
    put: RenderPipeline,
    put_mask: RenderPipeline,
    target: Arc<Mutex<Option<Target>>>,
}

/// One tile at twice the size.
struct Target {
    /// With several samples for each pixel.
    rough: TextureView,
    drawn: TextureView,
    group: BindGroup,
}

/// A tile to draw: what to put it on, and where.
pub struct Work<'a> {
    pub coord: TileCoord,
    pub base: &'a BindGroup,
    pub target: &'a TextureView,
}

impl DistortPass {
    /// `tiles` is for what is left of a tile, and what was lifted off it.
    pub fn new(device: &Device, tiles: &BindGroupLayout) -> Self {
        let texture = |binding, filterable| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Float { filterable },
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let picture_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("distort"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::VERTEX_FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: BufferSize::new(size_of::<Job>() as u64),
                    },
                    count: None,
                },
                texture(1, true),
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let drawn_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("distorted"),
            entries: &[texture(0, false)],
        });
        let pipeline = |label, module, entry, layouts: &[_], buffers: &[_], blend, count| {
            let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts: layouts,
                immediate_size: 0,
            });
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&layout),
                vertex: VertexState {
                    module: &module,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers,
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: MultisampleState {
                    count,
                    ..Default::default()
                },
                fragment: Some(FragmentState {
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(ColorTargetState {
                        format: TILE_FORMAT,
                        blend,
                        write_mask: ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let vertices = VertexBufferLayout {
            array_stride: size_of::<Vertex>() as u64,
            step_mode: VertexStepMode::Vertex,
            attributes: &vertex_attr_array![0 => Float32x2, 1 => Float32, 2 => Float32x2],
        };
        let draw = |entry, blend| {
            pipeline(
                "distort",
                device.create_shader_module(include_wgsl!("distort.wgsl")),
                entry,
                &[Some(&picture_layout)],
                &[Some(vertices.clone())],
                blend,
                SAMPLES,
            )
        };
        let put = |entry| {
            pipeline(
                "put distorted",
                device.create_shader_module(include_wgsl!("distort_put.wgsl")),
                entry,
                &[Some(&drawn_layout), Some(tiles)],
                &[],
                None,
                1,
            )
        };
        Self {
            draw: draw("fs", Some(BlendState::PREMULTIPLIED_ALPHA_BLENDING)),
            draw_mask: draw("fs_mask", None),
            put: put("fs"),
            put_mask: put("fs_mask"),
            picture_layout,
            drawn_layout,
            target: Default::default(),
        }
    }

    /// Free the memory that is only needed while something is distorted.
    pub fn rest(&self) {
        *self.target.lock().unwrap() = None;
    }

    /// `picture` has this many levels, each half as large as the one before.
    pub fn draw(
        &self,
        gpu: &GpuContext,
        picture: (&TextureView, u32),
        sampler: &Sampler,
        mesh: &Mesh,
        work: &[Work<'_>],
    ) {
        let device = &gpu.device;
        let mut bytes = vec![0u8; work.len() * STRIDE];
        let mut indices: Vec<u32> = Vec::new();
        let mut ranges = Vec::with_capacity(work.len());
        for (work, bytes) in work.iter().zip(bytes.chunks_mut(STRIDE)) {
            let job = Job {
                origin: work.coord.origin().map(|v| v as f32),
                levels: picture.1 as f32,
                padding: 0.0,
                low: mesh.used[0].to_array(),
                high: mesh.used[1].to_array(),
            };
            bytes[..size_of::<Job>()].copy_from_slice(bytemuck::bytes_of(&job));
            let first = indices.len() as u32;
            let triangles = mesh.tiles.get(&work.coord);
            indices.extend(triangles.into_iter().flatten().flatten());
            ranges.push(first..indices.len() as u32);
        }
        // Buffers cannot be empty, though there may only be holes to draw.
        indices.resize(indices.len().max(1), 0);
        let buffer = |contents, usage| {
            device.create_buffer_init(&BufferInitDescriptor {
                label: Some("distort"),
                contents,
                usage,
            })
        };
        let jobs = buffer(&bytes, BufferUsages::UNIFORM);
        let vertices = buffer(bytemuck::cast_slice(&mesh.vertices), BufferUsages::VERTEX);
        let indices = buffer(bytemuck::cast_slice(&indices), BufferUsages::INDEX);
        let group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("distort"),
            layout: &self.picture_layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::Buffer(BufferBinding {
                        buffer: &jobs,
                        offset: 0,
                        size: BufferSize::new(size_of::<Job>() as u64),
                    }),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(picture.0),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::Sampler(sampler),
                },
            ],
        });
        let mut target = self.target.lock().unwrap();
        let target = target.get_or_insert_with(|| Target::new(device, &self.drawn_layout));
        let mut encoder = device.create_command_encoder(&Default::default());
        for (i, (work, range)) in work.iter().zip(ranges).enumerate() {
            let mut pass = begin_pass(&mut encoder, &target.rough, Some(&target.drawn));
            if !range.is_empty() {
                pass.set_pipeline(if mesh.is_mask {
                    &self.draw_mask
                } else {
                    &self.draw
                });
                pass.set_bind_group(0, &group, &[(i * STRIDE) as u32]);
                pass.set_vertex_buffer(0, vertices.slice(..));
                pass.set_index_buffer(indices.slice(..), IndexFormat::Uint32);
                pass.draw_indexed(range, 0, 0..1);
            }
            drop(pass);
            let mut pass = begin_pass(&mut encoder, work.target, None);
            pass.set_pipeline(if mesh.is_mask {
                &self.put_mask
            } else {
                &self.put
            });
            pass.set_bind_group(0, &target.group, &[]);
            pass.set_bind_group(1, work.base, &[]);
            pass.draw(0..3, 0..1);
        }
        gpu.queue.submit([encoder.finish()]);
    }
}

impl Target {
    fn new(device: &Device, layout: &BindGroupLayout) -> Self {
        let texture = |sample_count, usage| {
            let texture = device.create_texture(&TextureDescriptor {
                label: Some("distorted tile"),
                size: Extent3d {
                    width: TILE_SIZE * 2,
                    height: TILE_SIZE * 2,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count,
                dimension: TextureDimension::D2,
                format: TILE_FORMAT,
                usage: TextureUsages::RENDER_ATTACHMENT | usage,
                view_formats: &[],
            });
            texture.create_view(&Default::default())
        };
        let drawn = texture(1, TextureUsages::TEXTURE_BINDING);
        Self {
            rough: texture(SAMPLES, TextureUsages::empty()),
            group: device.create_bind_group(&BindGroupDescriptor {
                label: Some("distorted"),
                layout,
                entries: &[BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(&drawn),
                }],
            }),
            drawn,
        }
    }
}

fn begin_pass<'a>(
    encoder: &'a mut CommandEncoder,
    view: &TextureView,
    resolved: Option<&TextureView>,
) -> RenderPass<'a> {
    encoder.begin_render_pass(&RenderPassDescriptor {
        label: Some("distort"),
        color_attachments: &[Some(RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: resolved,
            ops: Operations {
                load: LoadOp::Clear(Color::TRANSPARENT),
                // Tablets never have to write the single samples to memory.
                store: if resolved.is_some() {
                    StoreOp::Discard
                } else {
                    StoreOp::Store
                },
            },
        })],
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: CanvasSize = CanvasSize {
        width: 1100,
        height: 700,
    };

    fn tiles(points: [Vec2; 3]) -> Vec<(u32, u32)> {
        touched(points, SIZE).map(|c| (c.x, c.y)).collect()
    }

    #[test]
    fn triangles_touch_no_more_tiles_than_they_have_to() {
        let small = [vec2(10.0, 10.0), vec2(250.0, 10.0), vec2(10.0, 250.0)];
        assert_eq!(tiles(small), [(0, 0)]);
        // Along the diagonal, two corners of the box around it stay empty.
        let long = [vec2(5.0, 0.0), vec2(0.0, 5.0), vec2(700.0, 705.0)];
        let found = tiles(long);
        assert!(found.contains(&(1, 1)) && !found.contains(&(2, 0)) && !found.contains(&(0, 2)));
        // One that covers all, turned both ways, and some that are nowhere near.
        let all = [vec2(-1e6, -1e6), vec2(1e6, -1e6), vec2(0.0, 1e6)];
        assert_eq!(tiles(all).len(), SIZE.tiles().count());
        assert_eq!(tiles([all[1], all[0], all[2]]).len(), SIZE.tiles().count());
        for by in [vec2(-2000.0, 0.0), vec2(0.0, 9000.0)] {
            assert_eq!(tiles(small.map(|p| p + by)), []);
        }
    }

    #[test]
    fn meshes_are_as_fine_as_they_have_to_be() {
        let corners = Distortion::CORNERS.map(|c| c * 1000.0);
        let mut d = Distortion::new(corners).unwrap();
        assert_eq!(cells(&d), 1);
        d.pull(5, vec2(1.0, 0.0));
        let fine = cells(&d);
        d.pull(5, vec2(90.0, 0.0));
        assert!(fine < cells(&d));
        d.pull(5, vec2(1e7, 0.0));
        assert_eq!(cells(&d), 72);
        // Straight pieces stay near the curve.
        let mut d = Distortion::new(corners).unwrap();
        d.pull(5, vec2(120.0, 80.0));
        d.pull(15, vec2(-200.0, 60.0));
        let n = cells(&d) as f32;
        for i in 0..400 {
            let place = vec2((i % 20) as f32 / 20.0, (i / 20) as f32 / 20.0);
            let cell = (place * n).floor();
            let part = place * n - cell;
            let at = |x: f32, y: f32| d.at((cell + vec2(x, y)) / n);
            // On the triangle that it is on.
            let straight = if part.x > part.y {
                at(0.0, 0.0) * (1.0 - part.x)
                    + at(1.0, 0.0) * (part.x - part.y)
                    + at(1.0, 1.0) * part.y
            } else {
                at(0.0, 0.0) * (1.0 - part.y)
                    + at(0.0, 1.0) * (part.y - part.x)
                    + at(1.0, 1.0) * part.x
            };
            let off = straight.distance(d.at(place));
            assert!(off <= TOLERANCE + 0.01, "{off} at {place}");
        }
    }
}
