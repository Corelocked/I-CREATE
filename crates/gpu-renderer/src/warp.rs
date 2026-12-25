use crate::GpuContext;
use crate::layer_tiles::{LayerTiles, Target};
use crate::masks::Masks;
use crate::stroke::{begin_pass, pipeline, touched_tiles, view_entry};
use crate::tile_pool::{TILE_FORMAT, TilePool, TileSlot};
use brush_engine::{Dab, Warp, WarpKind};
use bytemuck::{Pod, Zeroable};
use core_engine::{CanvasSize, LayerId, Selection, TILE_SIZE, TileCoord, TileId};
use glam::{UVec2, Vec2};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use wgpu::*;

const MAP_FORMAT: TextureFormat = TextureFormat::Rg32Float;
const TABLE_FORMAT: TextureFormat = TextureFormat::Rg32Uint;
/// Larger canvases get a coarser map.
const MAX_MAP_SIDE: u32 = 1024;
/// Finer details than this many entries of the map would come out jagged.
const LEAST_RADIUS: f32 = 3.0;
/// What earlier versions of the map may take together, in bytes.
const MAX_REMEMBERED: u64 = 48 << 20;
/// At full strength: radians, and doublings of size, for each second in one place.
const TWIRL_SPEED: f32 = 3.0;
const GROW_SPEED: f32 = 1.2;
const PUT_BACK_SPEED: f32 = 5.0;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Item {
    a: [f32; 4],
    b: [f32; 4],
}

/// Moves paint around as if it were liquid.
///
/// Dabs do not touch the paint. They change a map of where it comes from, and what they reach
/// is then drawn anew from the paint as it was at the start. So it stays sharp however often
/// it is moved, and can go back to where it was. All this lasts until something else changes
/// the paint, over many strokes.
pub struct WarpPass {
    push: RenderPipeline,
    show: RenderPipeline,
    mix: RenderPipeline,
    push_layout: BindGroupLayout,
    show_layout: BindGroupLayout,
    mix_layout: BindGroupLayout,
    items: Buffer,
    /// The paint of one tile while it is put together.
    moved: TextureView,
    empty: TextureView,
    session: Option<Session>,
}

struct Session {
    layer: LayerId,
    lock_alpha: bool,
    size: CanvasSize,
    cell: f32,
    map: Texture,
    map_view: TextureView,
    /// Around the current dab.
    copy: Texture,
    /// At the start of the last stroke.
    before: Texture,
    push_group: BindGroup,
    show_group: BindGroup,
    /// The paint at the start, which this owns a share of.
    originals: HashMap<TileCoord, TileSlot>,
    /// Arrays that have some of it.
    slabs: Vec<usize>,
    /// Tiles paint may have been moved to. No others have to be drawn.
    painted: HashSet<TileCoord>,
    undo: Vec<Piece>,
    redo: Vec<Piece>,
    stroke: Option<Stroke>,
    /// The last stroke was cancelled, so the map is not what it should be.
    outdated: bool,
}

struct Stroke {
    warp: Warp,
    selection: Option<Arc<Selection>>,
    tiles: HashMap<TileCoord, WarpTile>,
    queued: Vec<Dab>,
    changed: Option<Area>,
}

struct WarpTile {
    /// Before this stroke.
    base: Option<TileSlot>,
    live: TileSlot,
    view: TextureView,
    group: BindGroup,
}

/// Part of the map, in entries.
#[derive(Clone, Copy)]
struct Area {
    from: UVec2,
    to: UVec2,
}

/// Another version of part of the map.
struct Piece {
    area: Area,
    texture: Texture,
}

impl Area {
    fn extent(self) -> Extent3d {
        let side = self.to - self.from;
        Extent3d {
            width: side.x,
            height: side.y,
            depth_or_array_layers: 1,
        }
    }

    fn with(self, other: Self) -> Self {
        Self {
            from: self.from.min(other.from),
            to: self.to.max(other.to),
        }
    }

    fn bytes(self) -> u64 {
        let side = self.to - self.from;
        side.x as u64 * side.y as u64 * 8
    }

    fn of(self, texture: &Texture) -> TexelCopyTextureInfo<'_> {
        TexelCopyTextureInfo {
            origin: Origin3d {
                x: self.from.x,
                y: self.from.y,
                z: 0,
            },
            ..texture.as_image_copy()
        }
    }
}

impl WarpPass {
    pub fn new(gpu: &GpuContext, pool: &TilePool) -> Self {
        let device = &gpu.device;
        let shader = |label, source: &str| {
            let source = [include_str!("warp_common.wgsl"), source].concat();
            device.create_shader_module(ShaderModuleDescriptor {
                label: Some(label),
                source: ShaderSource::Wgsl(source.into()),
            })
        };
        let group = |entries: &[BindingType]| {
            let entries: Vec<_> = (0..)
                .zip(entries)
                .map(|(binding, &ty)| BindGroupLayoutEntry {
                    binding,
                    visibility: ShaderStages::VERTEX_FRAGMENT,
                    ty,
                    count: None,
                })
                .collect();
            device.create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: Some("warp"),
                entries: &entries,
            })
        };
        let image = |sample_type| BindingType::Texture {
            sample_type,
            view_dimension: TextureViewDimension::D2,
            multisampled: false,
        };
        let common = BindingType::Buffer {
            ty: BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        };
        let map = image(TextureSampleType::Float { filterable: false });
        let push_layout = group(&[common, map]);
        let show_layout = group(&[common, map, image(TextureSampleType::Uint)]);
        let mix_layout = group(&[map, map, map]);
        let attributes = vertex_attr_array![0 => Float32x4, 1 => Float32x4];
        let create = |module: &ShaderModule, layouts: &[&BindGroupLayout], target| {
            let layouts: Vec<_> = layouts.iter().map(|l| Some(*l)).collect();
            let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
                label: Some("warp"),
                bind_group_layouts: &layouts,
                immediate_size: 0,
            });
            let items = VertexBufferLayout {
                array_stride: size_of::<Item>() as u64,
                step_mode: VertexStepMode::Instance,
                attributes: &attributes,
            };
            let strip = PrimitiveTopology::TriangleStrip;
            pipeline(device, Some(&layout), module, &[Some(items)], strip, target)
        };
        let add = BlendComponent {
            src_factor: BlendFactor::One,
            dst_factor: BlendFactor::One,
            operation: BlendOperation::Add,
        };
        let adding = ColorTargetState {
            format: TILE_FORMAT,
            blend: Some(BlendState {
                color: add,
                alpha: add,
            }),
            write_mask: ColorWrites::ALL,
        };
        let tile = |usage| {
            let side = UVec2::splat(TILE_SIZE);
            let texture = texture(device, side, TILE_FORMAT, usage);
            texture.create_view(&Default::default())
        };
        Self {
            push: create(
                &shader("warp push", include_str!("warp_push.wgsl")),
                &[&push_layout],
                MAP_FORMAT.into(),
            ),
            show: create(
                &shader("warp show", include_str!("warp_show.wgsl")),
                &[&pool.layout, &show_layout],
                adding,
            ),
            mix: create(
                &shader("warp mix", include_str!("warp_mix.wgsl")),
                &[&mix_layout],
                TILE_FORMAT.into(),
            ),
            push_layout,
            show_layout,
            mix_layout,
            items: item_buffer(device, 256),
            moved: tile(TextureUsages::TEXTURE_BINDING | TextureUsages::RENDER_ATTACHMENT),
            empty: tile(TextureUsages::TEXTURE_BINDING),
            session: None,
        }
    }

    /// Goes on from the last stroke if that was on the same layer.
    #[expect(clippy::too_many_arguments)]
    pub fn begin(
        &mut self,
        gpu: &GpuContext,
        warp: Warp,
        size: CanvasSize,
        target: Target,
        selection: Option<Arc<Selection>>,
        pool: &mut TilePool,
        tiles: &LayerTiles,
    ) {
        debug_assert!(!self.is_active());
        let same = |s: &Session| s.layer == target.id && s.lock_alpha == target.lock_alpha;
        if !self.session.as_ref().is_some_and(same) {
            self.forget(pool);
            let session = Session::new(gpu, self, size, target, pool, tiles);
            self.session = Some(session);
        }
        let session = self.session.as_mut().expect("just made");
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        let (from, to) = if std::mem::take(&mut session.outdated) {
            (&session.before, &session.map)
        } else {
            (&session.map, &session.before)
        };
        encoder.copy_texture_to_texture(from.as_image_copy(), to.as_image_copy(), from.size());
        gpu.queue.submit([encoder.finish()]);
        session.stroke = Some(Stroke {
            warp,
            selection,
            tiles: HashMap::new(),
            queued: Vec::new(),
            changed: None,
        });
    }

    pub fn is_active(&self) -> bool {
        self.stroke().is_some()
    }

    fn stroke(&self) -> Option<&Stroke> {
        self.session.as_ref()?.stroke.as_ref()
    }

    pub fn add(&mut self, dabs: &[Dab]) {
        if let Some(stroke) = self.session.as_mut().and_then(|s| s.stroke.as_mut()) {
            stroke.queued.extend_from_slice(dabs);
        }
    }

    /// Upper bound on the pool slots the next flush will take.
    pub fn new_tiles_needed(&self) -> usize {
        let Some(session) = &self.session else {
            return 0;
        };
        let Some(stroke) = &session.stroke else {
            return 0;
        };
        stroke
            .queued
            .iter()
            .flat_map(|dab| touched_tiles(&session.round(dab), session.size))
            .filter(|coord| !stroke.tiles.contains_key(coord))
            .collect::<HashSet<_>>()
            .len()
    }

    pub fn flush(
        &mut self,
        gpu: &GpuContext,
        masks: &mut Masks,
        pool: &mut TilePool,
        tiles: &mut LayerTiles,
    ) {
        let Some(session) = &mut self.session else {
            return;
        };
        let Some(mut stroke) = session.stroke.take() else {
            return;
        };
        let mut items = Vec::new();
        let mut pushes = Vec::new();
        let mut reached = HashSet::new();
        for dab in std::mem::take(&mut stroke.queued) {
            let Some((dab, item, change)) = session.plan(&dab, &stroke.warp) else {
                continue;
            };
            let touched: Vec<_> = touched_tiles(&dab, session.size).collect();
            // Paint only moves within the dab.
            if !touched.iter().any(|coord| session.painted.contains(coord)) {
                continue;
            }
            session.painted.extend(&touched);
            reached.extend(touched);
            stroke.changed = Some(stroke.changed.map_or(change, |c| c.with(change)));
            pushes.push((change, items.len() as u32));
            items.push(item);
        }
        if pushes.is_empty() {
            session.stroke = Some(stroke);
            return;
        }

        let mut shown = Vec::new();
        for coord in reached {
            let original = session.originals.get(&coord);
            if session.lock_alpha && original.is_none() {
                continue;
            }
            let id = TileId {
                layer: session.layer,
                coord,
            };
            if !stroke.tiles.contains_key(&coord) {
                let selection = match &stroke.selection {
                    None => masks.full.clone(),
                    Some(selection) => match masks.view(gpu, selection, coord) {
                        Some(view) => view,
                        None => continue,
                    },
                };
                let Ok(live) = pool.alloc(&gpu.device) else {
                    log::error!("out of tile memory, part of the stroke is missing");
                    continue;
                };
                let original = original.map(|slot| pool.level_view(*slot, 0));
                let group = gpu.device.create_bind_group(&BindGroupDescriptor {
                    label: Some("warp mix"),
                    layout: &self.mix_layout,
                    entries: &[
                        view_entry(0, &self.moved),
                        view_entry(1, original.as_ref().unwrap_or(&self.empty)),
                        view_entry(2, &selection),
                    ],
                });
                let tile = WarpTile {
                    base: tiles.set(id, Some(live)),
                    live,
                    view: pool.level_view(live, 0),
                    group,
                };
                stroke.tiles.insert(coord, tile);
            }
            let first = items.len() as u32;
            let [x, y] = coord.origin().map(|v| v as f32);
            items.extend(session.slabs.iter().map(|&slab| Item {
                a: [x, y, slab as f32, 0.0],
                b: [0.0; 4],
            }));
            let last = items.len() as u32;
            items.push(Item {
                a: [session.lock_alpha as u32 as f32, 0.0, 0.0, 0.0],
                b: [0.0; 4],
            });
            shown.push((coord, first..last));
            tiles.repainted(id, stroke.tiles[&coord].live);
        }

        if self.items.size() < std::mem::size_of_val(items.as_slice()) as u64 {
            self.items = item_buffer(&gpu.device, items.len().next_power_of_two() as u64);
        }
        gpu.queue
            .write_buffer(&self.items, 0, bytemuck::cast_slice(&items));
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        for (area, item) in pushes {
            encoder.copy_texture_to_texture(
                area.of(&session.map),
                area.of(&session.copy),
                area.extent(),
            );
            let mut pass = begin_pass(&mut encoder, "warp push", &session.map_view, LoadOp::Load);
            pass.set_pipeline(&self.push);
            pass.set_bind_group(0, &session.push_group, &[]);
            pass.set_vertex_buffer(0, self.items.slice(..));
            pass.draw(0..4, item..item + 1);
        }
        for (coord, range) in shown {
            let clear = LoadOp::Clear(Color::TRANSPARENT);
            let mut pass = begin_pass(&mut encoder, "warp show", &self.moved, clear);
            pass.set_pipeline(&self.show);
            pass.set_bind_group(1, &session.show_group, &[]);
            pass.set_vertex_buffer(0, self.items.slice(..));
            for (&slab, item) in session.slabs.iter().zip(range.clone()) {
                pass.set_bind_group(0, pool.bind_group(slab), &[]);
                pass.draw(0..4, item..item + 1);
            }
            drop(pass);
            let tile = &stroke.tiles[&coord];
            let mut pass = begin_pass(&mut encoder, "warp mix", &tile.view, clear);
            pass.set_pipeline(&self.mix);
            pass.set_bind_group(0, &tile.group, &[]);
            pass.set_vertex_buffer(0, self.items.slice(..));
            pass.draw(0..4, range.end..range.end + 1);
        }
        gpu.queue.submit([encoder.finish()]);
        session.stroke = Some(stroke);
    }

    /// End the stroke and return what each changed tile held before, which has to become an
    /// undo step if there is any.
    pub fn finish(&mut self, gpu: &GpuContext) -> Vec<(TileId, Option<TileSlot>)> {
        let Some(session) = &mut self.session else {
            return Vec::new();
        };
        let Some(stroke) = session.stroke.take() else {
            return Vec::new();
        };
        let Some(area) = stroke.changed.filter(|_| !stroke.tiles.is_empty()) else {
            // Nothing to be seen, so nothing that could be undone.
            session.outdated = true;
            return Vec::new();
        };
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        let piece = area.copy(gpu, &mut encoder, &session.before);
        gpu.queue.submit([encoder.finish()]);
        session.redo.clear();
        session.undo.push(piece);
        let mut bytes: u64 = session.undo.iter().map(|p| p.area.bytes()).sum();
        while bytes > MAX_REMEMBERED && session.undo.len() > 1 {
            bytes -= session.undo.remove(0).area.bytes();
        }
        let layer = session.layer;
        let replaced = stroke.tiles.into_iter();
        replaced
            .map(|(coord, tile)| (TileId { layer, coord }, tile.base))
            .collect()
    }

    pub fn cancel(&mut self, pool: &mut TilePool, tiles: &mut LayerTiles) {
        let Some(session) = &mut self.session else {
            return;
        };
        if let Some(stroke) = session.stroke.take() {
            session.outdated = true;
            for (coord, tile) in stroke.tiles {
                let layer = session.layer;
                tiles.set(TileId { layer, coord }, tile.base);
                pool.release(tile.live);
            }
        }
    }

    /// The paint has just gone back or forth by one undo step.
    pub fn stepped(&mut self, gpu: &GpuContext, redo: bool, pool: &mut TilePool) {
        let Some(session) = &mut self.session else {
            return;
        };
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        if std::mem::take(&mut session.outdated) {
            let (from, to) = (&session.before, &session.map);
            encoder.copy_texture_to_texture(from.as_image_copy(), to.as_image_copy(), from.size());
        }
        let from = if redo {
            &mut session.redo
        } else {
            &mut session.undo
        };
        let Some(piece) = from.pop() else {
            // That step was not one of these.
            self.forget(pool);
            return;
        };
        let other = piece.area.copy(gpu, &mut encoder, &session.map);
        encoder.copy_texture_to_texture(
            piece.texture.as_image_copy(),
            piece.area.of(&session.map),
            piece.area.extent(),
        );
        gpu.queue.submit([encoder.finish()]);
        if redo {
            session.undo.push(other);
        } else {
            session.redo.push(other);
        }
    }

    /// The next stroke starts from the paint as it is then.
    pub fn forget(&mut self, pool: &mut TilePool) {
        debug_assert!(!self.is_active());
        for slot in self.session.take().into_iter().flat_map(|s| s.originals) {
            pool.release(slot.1);
        }
    }
}

impl Area {
    fn copy(self, gpu: &GpuContext, encoder: &mut CommandEncoder, map: &Texture) -> Piece {
        let usage = TextureUsages::COPY_SRC | TextureUsages::COPY_DST;
        let texture = texture(&gpu.device, self.to - self.from, MAP_FORMAT, usage);
        encoder.copy_texture_to_texture(self.of(map), texture.as_image_copy(), self.extent());
        Piece {
            area: self,
            texture,
        }
    }
}

impl Session {
    fn new(
        gpu: &GpuContext,
        pass: &WarpPass,
        size: CanvasSize,
        target: Target,
        pool: &mut TilePool,
        tiles: &LayerTiles,
    ) -> Self {
        let device = &gpu.device;
        let pixels = UVec2::new(size.width, size.height);
        let cell = pixels
            .max_element()
            .div_ceil(MAX_MAP_SIDE)
            .next_power_of_two();
        let entries = (pixels + cell - 1) / cell;
        let map = |usage| {
            let usage = usage | TextureUsages::COPY_SRC | TextureUsages::COPY_DST;
            texture(device, entries, MAP_FORMAT, usage)
        };
        // New textures are all zero, which means that everything is where it was.
        let shown = map(TextureUsages::TEXTURE_BINDING | TextureUsages::RENDER_ATTACHMENT);
        let copy = map(TextureUsages::TEXTURE_BINDING);
        let before = map(TextureUsages::empty());

        let own = tiles.iter().filter(|(tile, _)| tile.layer == target.id);
        let originals: HashMap<_, _> = own
            .map(|(tile, slot)| (tile.coord, pool.share(slot)))
            .collect();
        let mut slabs: Vec<_> = originals.values().map(|slot| slot.slab()).collect();
        slabs.sort_unstable();
        slabs.dedup();
        let (columns, rows) = size.tile_counts();
        let mut table = vec![[0u32; 2]; (columns * rows) as usize];
        for (coord, slot) in &originals {
            table[(coord.y * columns + coord.x) as usize] = [slot.slab() as u32 + 1, slot.layer()];
        }
        let usage = TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST;
        let table_texture = texture(device, UVec2::new(columns, rows), TABLE_FORMAT, usage);
        gpu.queue.write_texture(
            table_texture.as_image_copy(),
            bytemuck::cast_slice(&table),
            TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(columns * 8),
                rows_per_image: None,
            },
            table_texture.size(),
        );
        let common = device.create_buffer(&BufferDescriptor {
            label: Some("warp"),
            size: 16,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let values = [size.width as f32, size.height as f32, cell as f32, 0.0];
        gpu.queue
            .write_buffer(&common, 0, bytemuck::cast_slice(&values));
        let common = BindGroupEntry {
            binding: 0,
            resource: common.as_entire_binding(),
        };
        let view = |texture: &Texture| texture.create_view(&Default::default());
        let map_view = view(&shown);
        let push_group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("warp push"),
            layout: &pass.push_layout,
            entries: &[common.clone(), view_entry(1, &view(&copy))],
        });
        let show_group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("warp show"),
            layout: &pass.show_layout,
            entries: &[
                common,
                view_entry(1, &map_view),
                view_entry(2, &view(&table_texture)),
            ],
        });
        Self {
            layer: target.id,
            lock_alpha: target.lock_alpha,
            size,
            cell: cell as f32,
            map: shown,
            map_view,
            copy,
            before,
            push_group,
            show_group,
            painted: originals.keys().copied().collect(),
            originals,
            slabs,
            undo: Vec::new(),
            redo: Vec::new(),
            stroke: None,
            outdated: false,
        }
    }

    /// The area a dab works on.
    fn round(&self, dab: &Dab) -> Dab {
        let radius = dab.radii.max_element().max(LEAST_RADIUS * self.cell);
        Dab {
            radii: Vec2::splat(radius),
            image: false,
            ..*dab
        }
    }

    /// `None` if nothing would change.
    fn plan(&self, dab: &Dab, warp: &Warp) -> Option<(Dab, Item, Area)> {
        let dab = self.round(dab);
        let radius = dab.radii.x;
        // Farther would tear the paint.
        let shift = match warp.kind {
            WarpKind::Push => dab.shift.clamp_length_max(radius * 0.4),
            _ => Vec2::ZERO,
        };
        let much = warp.strength.clamp(0.0, 1.0) * dab.flow;
        let mirrored = if dab.flip[1] { -1.0 } else { 1.0 };
        let (what, amount) = match warp.kind {
            WarpKind::Push => (0.0, much.min(1.0)),
            WarpKind::TwirlRight => (1.0, much * TWIRL_SPEED * mirrored),
            WarpKind::TwirlLeft => (1.0, -much * TWIRL_SPEED * mirrored),
            WarpKind::Grow => (2.0, much * GROW_SPEED),
            WarpKind::Shrink => (2.0, -much * GROW_SPEED),
            WarpKind::PutBack => (3.0, much * PUT_BACK_SPEED),
        };
        if amount == 0.0 || (warp.kind == WarpKind::Push && shift == Vec2::ZERO) {
            return None;
        }
        // Entries next to it are read as well.
        let around = Vec2::splat(radius + self.cell * 2.0) + shift.abs();
        let size = self.map.size();
        let end = Vec2::new(size.width as f32, size.height as f32);
        let from = ((dab.pos - around) / self.cell).floor();
        let to = ((dab.pos + around) / self.cell).ceil();
        let (from, to) = (from.clamp(Vec2::ZERO, end), to.clamp(Vec2::ZERO, end));
        let item = Item {
            a: [dab.pos.x, dab.pos.y, radius, amount],
            b: [shift.x, shift.y, what, 0.0],
        };
        let area = Area {
            from: from.as_uvec2(),
            to: to.as_uvec2(),
        };
        from.cmplt(to).all().then_some((dab, item, area))
    }
}

fn texture(device: &Device, side: UVec2, format: TextureFormat, usage: TextureUsages) -> Texture {
    device.create_texture(&TextureDescriptor {
        label: Some("warp"),
        size: Extent3d {
            width: side.x,
            height: side.y,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
    })
}

fn item_buffer(device: &Device, count: u64) -> Buffer {
    device.create_buffer(&BufferDescriptor {
        label: Some("warp"),
        size: count * size_of::<Item>() as u64,
        usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}
