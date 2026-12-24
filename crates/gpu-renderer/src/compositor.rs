use crate::GpuContext;
use crate::history::History;
use crate::layer_tiles::LayerTiles;
use crate::tile_pool::{PoolFull, TILE_FORMAT, TilePool, TileSlot};
use bytemuck::{Pod, Zeroable};
use core_engine::{
    Background, BlendMode, CanvasSize, ClipGroup, Layer, LayerStack, TILE_SIZE, TileCoord, TileId,
};
use std::collections::{HashMap, HashSet};
use wgpu::*;

/// Many layers on top of each other would add up the rounding errors of 8 bits.
const WORK_FORMAT: TextureFormat = TextureFormat::Rgba16Float;
/// Tiles that keep their flattened surroundings while being drawn on, 1 MB each at most.
pub const MAX_CACHED: usize = 64;

const SETTINGS_STRIDE: u64 = 256;
/// Entries after those of the layers: copy unchanged, and the two sides of a merge.
const PLAIN: u32 = LayerStack::MAX_LAYERS as u32;
const LOWER: u32 = PLAIN + 1;
const UPPER: u32 = PLAIN + 2;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Settings {
    opacity: f32,
    mode: u32,
    clip: u32,
    _pad: u32,
}

/// Flattens the layers, tile by tile, into what the canvas shows.
///
/// Only tiles that are in view and changed are redone. While drawing, everything below and
/// above the active layer is flattened once and reused, so a stroke costs the same no matter
/// how many layers there are.
pub struct Compositor {
    over: RenderPipeline,
    mix: RenderPipeline,
    store: RenderPipeline,
    settings: Buffer,
    settings_group: BindGroup,
    image_layout: BindGroupLayout,
    /// Handles to pool tiles, which stay valid however the tile is reused.
    slots: HashMap<TileSlot, Image>,
    work: [Image; 2],
    group_work: [Image; 2],
    shown: HashMap<TileCoord, Shown>,
    cached: HashMap<TileCoord, Cached>,
    spare: Vec<Image>,
    clock: u64,
    /// What `shown` and `cached` are based on.
    stack: Option<LayerStack>,
    groups: Vec<ClipGroup>,
}

#[derive(Clone)]
struct Image {
    view: TextureView,
    bind_group: BindGroup,
}

struct Shown {
    tile: ShownTile,
    fresh: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum ShownTile {
    Empty,
    /// A layer's own tile, when nothing else contributes.
    Layer(TileSlot),
    /// Owned by the compositor, and includes the background.
    Flattened(TileSlot),
}

#[derive(Default)]
struct Cached {
    below: Option<Image>,
    above: Option<Image>,
    used: u64,
}

/// The parts of a [`ClipGroup`] that have pixels in one tile. The numbers are layer indices.
struct GroupTiles {
    base: (usize, TileSlot),
    clipped: Vec<(usize, TileSlot)>,
}

impl GroupTiles {
    fn contains(&self, layer: usize) -> bool {
        self.base.0 == layer || self.clipped.iter().any(|(index, _)| *index == layer)
    }
}

struct Item {
    source: BindGroup,
    settings: u32,
    /// Needs the shader to read what is below, rather than leaving it to the hardware.
    mix: bool,
}

/// Collects images to put on top of each other, so that they share render passes.
struct Pile {
    work: [Image; 2],
    front: usize,
    clear: Option<Color>,
    items: Vec<Item>,
}

impl Pile {
    fn new(work: &[Image; 2], clear: Color) -> Self {
        Self {
            work: work.clone(),
            front: 0,
            clear: Some(clear),
            items: Vec::new(),
        }
    }
}

impl Compositor {
    pub fn new(gpu: &GpuContext) -> Self {
        let device = &gpu.device;
        let settings_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("layer settings"),
            entries: &[BindGroupLayoutEntry {
                binding: 0,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let image_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("layer image"),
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
        });
        let settings = device.create_buffer(&BufferDescriptor {
            label: Some("layer settings"),
            size: SETTINGS_STRIDE * (UPPER as u64 + 1),
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        write_settings(gpu, &settings, PLAIN, 1.0, BlendMode::Normal, false);
        let settings_group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("layer settings"),
            layout: &settings_layout,
            entries: &[BindGroupEntry {
                binding: 0,
                resource: BindingResource::Buffer(BufferBinding {
                    buffer: &settings,
                    offset: 0,
                    size: BufferSize::new(size_of::<Settings>() as u64),
                }),
            }],
        });

        let module = device.create_shader_module(include_wgsl!("layer.wgsl"));
        let pipeline = |entry, target: ColorTargetState| {
            let layouts = [
                Some(&settings_layout),
                Some(&image_layout),
                Some(&image_layout),
            ];
            let used = if entry == "fs_mix" { 3 } else { 2 };
            let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
                label: Some("layers"),
                bind_group_layouts: &layouts[..used],
                immediate_size: 0,
            });
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some("layers"),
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
                    targets: &[Some(target)],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let blended = ColorTargetState {
            blend: Some(BlendState::PREMULTIPLIED_ALPHA_BLENDING),
            ..WORK_FORMAT.into()
        };
        let work = || work_image(device, &image_layout);
        Self {
            over: pipeline("fs_over", blended),
            mix: pipeline("fs_mix", WORK_FORMAT.into()),
            store: pipeline("fs_over", TILE_FORMAT.into()),
            settings,
            settings_group,
            slots: HashMap::new(),
            work: [work(), work()],
            group_work: [work(), work()],
            image_layout,
            shown: HashMap::new(),
            cached: HashMap::new(),
            spare: Vec::new(),
            clock: 0,
            stack: None,
            groups: Vec::new(),
        }
    }

    /// The tile to draw at `coord`, as of the last [`update`](Self::update).
    pub fn shown(&self, coord: TileCoord) -> Option<TileSlot> {
        match self.shown.get(&coord)?.tile {
            ShownTile::Empty => None,
            ShownTile::Layer(slot) | ShownTile::Flattened(slot) => Some(slot),
        }
    }

    /// Whether the last [`update`](Self::update) had enough memory for this tile.
    pub fn is_up_to_date(&self, coord: TileCoord) -> bool {
        self.shown.get(&coord).is_some_and(|shown| shown.fresh)
    }

    /// Bring the given tiles up to date. `drawing` says that the active layer is about to
    /// change again and again.
    #[expect(clippy::too_many_arguments)]
    pub fn update(
        &mut self,
        gpu: &GpuContext,
        encoder: &mut CommandEncoder,
        stack: &LayerStack,
        drawing: bool,
        tiles: &mut LayerTiles,
        pool: &mut TilePool,
        history: &mut History,
        visible: &[TileCoord],
    ) {
        self.clock += 1;
        self.follow_stack(gpu, stack);
        let active = stack.active().id;
        for id in tiles.changed.drain() {
            if let Some(shown) = self.shown.get_mut(&id.coord) {
                shown.fresh = false;
            }
            if id.layer != active
                && let Some(cached) = self.cached.remove(&id.coord)
            {
                self.recycle(cached);
            }
        }
        for &coord in visible {
            if self.shown.get(&coord).is_some_and(|s| s.fresh) {
                continue;
            }
            let groups = self.groups_at(coord, stack, tiles);
            let old = self.shown.remove(&coord).map(|s| s.tile);
            let tile = match plan(&groups, stack) {
                Some(simple) => {
                    if let Some(ShownTile::Flattened(slot)) = old {
                        pool.release(slot);
                    }
                    simple
                }
                None => {
                    let slot = match old {
                        Some(ShownTile::Flattened(slot)) => Ok(slot),
                        _ => {
                            if pool.available() == 0 {
                                self.release_hidden(visible, pool);
                            }
                            history.alloc(gpu, pool)
                        }
                    };
                    let Ok(slot) = slot else {
                        log::error!("out of tile memory, {coord:?} cannot be shown");
                        continue;
                    };
                    let layer = drawing.then(|| stack.index_of(active)).flatten();
                    self.flatten(gpu, encoder, stack, pool, coord, &groups, layer, slot);
                    tiles.stale_mips.insert(slot);
                    ShownTile::Flattened(slot)
                }
            };
            self.shown.insert(coord, Shown { tile, fresh: true });
        }
    }

    /// How many more tiles it takes to show all of the canvas.
    pub fn tiles_missing(
        &mut self,
        gpu: &GpuContext,
        stack: &LayerStack,
        tiles: &LayerTiles,
        size: CanvasSize,
    ) -> usize {
        self.follow_stack(gpu, stack);
        let flattened = |coord: &TileCoord| {
            let shown = self.shown.get(coord).map(|shown| shown.tile);
            matches!(shown, Some(ShownTile::Flattened(_)))
        };
        size.tiles()
            .filter(|coord| !flattened(coord))
            .filter(|&coord| plan(&self.groups_at(coord, stack, tiles), stack).is_none())
            .count()
    }

    /// Give back flattened tiles that are not in view.
    pub fn release_hidden(&mut self, visible: &[TileCoord], pool: &mut TilePool) {
        let visible: HashSet<_> = visible.iter().collect();
        self.shown.retain(|coord, shown| match shown.tile {
            ShownTile::Flattened(slot) if !visible.contains(coord) => {
                pool.release(slot);
                false
            }
            _ => true,
        });
    }

    fn follow_stack(&mut self, gpu: &GpuContext, stack: &LayerStack) {
        if self.stack.as_ref() == Some(stack) {
            return;
        }
        for (_, cached) in std::mem::take(&mut self.cached) {
            self.recycle(cached);
        }
        let same_layers = self
            .stack
            .as_ref()
            .is_some_and(|old| old.same_content(stack));
        self.stack = Some(stack.clone());
        if same_layers {
            return;
        }
        for shown in self.shown.values_mut() {
            shown.fresh = false;
        }
        self.groups = stack.visible_groups();
        for group in &self.groups {
            let write = |index: usize, clip| {
                let Layer { opacity, blend, .. } = stack.layers()[index];
                write_settings(gpu, &self.settings, index as u32, opacity, blend, clip);
            };
            write(group.base, false);
            group.clipped.iter().for_each(|&index| write(index, true));
        }
    }

    fn groups_at(
        &self,
        coord: TileCoord,
        stack: &LayerStack,
        tiles: &LayerTiles,
    ) -> Vec<GroupTiles> {
        let find = |index: usize| {
            let layer = stack.layers()[index].id;
            Some((index, tiles.get(TileId { layer, coord })?))
        };
        self.groups
            .iter()
            .filter_map(|group| {
                Some(GroupTiles {
                    // Without a base, there is nothing to clip to.
                    base: find(group.base)?,
                    clipped: group.clipped.iter().filter_map(|&i| find(i)).collect(),
                })
            })
            .collect()
    }

    #[expect(clippy::too_many_arguments)]
    fn flatten(
        &mut self,
        gpu: &GpuContext,
        encoder: &mut CommandEncoder,
        stack: &LayerStack,
        pool: &TilePool,
        coord: TileCoord,
        groups: &[GroupTiles],
        drawn_layer: Option<usize>,
        target: TileSlot,
    ) {
        let device = &gpu.device;
        let paper = paper_color(stack.background);
        let drawn = drawn_layer.and_then(|layer| groups.iter().position(|g| g.contains(layer)));
        let pile = match drawn {
            None => {
                let mut pile = Pile::new(&self.work, paper);
                self.add_groups(device, encoder, stack, pool, groups, &mut pile);
                pile
            }
            Some(drawn) => {
                let (below, rest) = groups.split_at(drawn);
                // Only layers in normal mode can be flattened without knowing what is below.
                let normal = |g: &&GroupTiles| stack.layers()[g.base.0].blend == BlendMode::Normal;
                let above = rest[1..].iter().rev().take_while(normal).count();
                let (middle, above) = rest.split_at(rest.len() - above);

                let mut cached = self.cached.remove(&coord).unwrap_or_default();
                cached.used = self.clock;
                // A single layer is as quick to draw as its cached copy.
                if below.len() > 1 && cached.below.is_none() {
                    let image = self.flattened(device, encoder, stack, pool, below, paper);
                    cached.below = Some(image);
                }
                if above.len() > 1 && cached.above.is_none() {
                    let nothing = Color::TRANSPARENT;
                    let image = self.flattened(device, encoder, stack, pool, above, nothing);
                    cached.above = Some(image);
                }
                let mut pile = Pile::new(&self.work, paper);
                match &cached.below {
                    Some(image) => {
                        pile.clear = Some(Color::TRANSPARENT);
                        pile.items.push(plain(image));
                    }
                    None => self.add_groups(device, encoder, stack, pool, below, &mut pile),
                }
                self.add_groups(device, encoder, stack, pool, middle, &mut pile);
                match &cached.above {
                    Some(image) => pile.items.push(plain(image)),
                    None => self.add_groups(device, encoder, stack, pool, above, &mut pile),
                }
                self.keep(coord, cached);
                pile
            }
        };
        self.store_pile(device, encoder, pool, pile, target);
    }

    fn store_pile(
        &mut self,
        device: &Device,
        encoder: &mut CommandEncoder,
        pool: &TilePool,
        mut pile: Pile,
        target: TileSlot,
    ) {
        let result = self.finish(encoder, &mut pile);
        let target = self.slot_image(device, pool, target).view;
        self.copy(encoder, &self.store, &result, &target);
    }

    /// Flatten into an image of its own.
    fn flattened(
        &mut self,
        device: &Device,
        encoder: &mut CommandEncoder,
        stack: &LayerStack,
        pool: &TilePool,
        groups: &[GroupTiles],
        clear: Color,
    ) -> Image {
        let mut pile = Pile::new(&self.work, clear);
        self.add_groups(device, encoder, stack, pool, groups, &mut pile);
        let result = self.finish(encoder, &mut pile);
        let image = self
            .spare
            .pop()
            .unwrap_or_else(|| work_image(device, &self.image_layout));
        self.copy(encoder, &self.over, &result, &image.view);
        image
    }

    fn add_groups(
        &mut self,
        device: &Device,
        encoder: &mut CommandEncoder,
        stack: &LayerStack,
        pool: &TilePool,
        groups: &[GroupTiles],
        pile: &mut Pile,
    ) {
        for group in groups {
            let (index, slot) = group.base;
            let mut source = self.slot_image(device, pool, slot);
            if !group.clipped.is_empty() {
                // The pile may still refer to the previous group's result.
                self.finish(encoder, pile);
                let mut inner = Pile::new(&self.group_work, Color::TRANSPARENT);
                inner.items.push(plain(&source));
                for &(index, slot) in &group.clipped {
                    inner.items.push(Item {
                        source: self.slot_image(device, pool, slot).bind_group,
                        settings: index as u32,
                        mix: true,
                    });
                }
                source = self.finish(encoder, &mut inner);
            }
            pile.items.push(Item {
                source: source.bind_group,
                settings: index as u32,
                mix: stack.layers()[index].blend != BlendMode::Normal,
            });
        }
    }

    /// Draw everything collected so far and return the image it is in.
    fn finish(&self, encoder: &mut CommandEncoder, pile: &mut Pile) -> Image {
        let mut items = std::mem::take(&mut pile.items).into_iter().peekable();
        if items.peek().is_none() && pile.clear.is_none() {
            return pile.work[pile.front].clone();
        }
        let mut mixed: Option<Item> = None;
        loop {
            let load = if mixed.is_some() {
                pile.front ^= 1;
                LoadOp::Clear(Color::TRANSPARENT)
            } else {
                pile.clear.take().map_or(LoadOp::Load, LoadOp::Clear)
            };
            let mut pass = begin_pass(encoder, &pile.work[pile.front].view, load);
            if let Some(item) = mixed {
                pass.set_pipeline(&self.mix);
                pass.set_bind_group(2, &pile.work[pile.front ^ 1].bind_group, &[]);
                self.draw(&mut pass, &item);
            }
            pass.set_pipeline(&self.over);
            while let Some(item) = items.next_if(|item| !item.mix) {
                self.draw(&mut pass, &item);
            }
            drop(pass);
            mixed = items.next();
            if mixed.is_none() {
                return pile.work[pile.front].clone();
            }
        }
    }

    fn draw(&self, pass: &mut RenderPass<'_>, item: &Item) {
        let offset = item.settings * SETTINGS_STRIDE as u32;
        pass.set_bind_group(0, &self.settings_group, &[offset]);
        pass.set_bind_group(1, &item.source, &[]);
        pass.draw(0..3, 0..1);
    }

    fn copy(
        &self,
        encoder: &mut CommandEncoder,
        pipeline: &RenderPipeline,
        from: &Image,
        to: &TextureView,
    ) {
        let mut pass = begin_pass(encoder, to, LoadOp::Clear(Color::TRANSPARENT));
        pass.set_pipeline(pipeline);
        self.draw(&mut pass, &plain(from));
    }

    fn slot_image(&mut self, device: &Device, pool: &TilePool, slot: TileSlot) -> Image {
        self.slots
            .entry(slot)
            .or_insert_with(|| image(device, &self.image_layout, pool.level_view(slot, 0)))
            .clone()
    }

    fn keep(&mut self, coord: TileCoord, cached: Cached) {
        self.cached.insert(coord, cached);
        if self.cached.len() > MAX_CACHED {
            let (&oldest, _) = self.cached.iter().min_by_key(|(_, c)| c.used).unwrap();
            let cached = self.cached.remove(&oldest).unwrap();
            self.recycle(cached);
        }
    }

    fn recycle(&mut self, cached: Cached) {
        self.spare.extend(cached.below);
        self.spare.extend(cached.above);
        self.spare.truncate(MAX_CACHED / 2);
    }

    /// Flatten `upper` onto `lower`, using up the opacity of both. The pairs are the tiles of
    /// the two layers, of which at least one has to exist. `clip` says that `upper` only shows
    /// inside `lower`.
    pub fn merge(
        &mut self,
        gpu: &GpuContext,
        pool: &mut TilePool,
        history: &mut History,
        (lower, upper): (&Layer, &Layer),
        clip: bool,
        pairs: &[(TileCoord, Option<TileSlot>, Option<TileSlot>)],
    ) -> Result<Vec<(TileCoord, TileSlot)>, PoolFull> {
        let normal = BlendMode::Normal;
        write_settings(gpu, &self.settings, LOWER, lower.opacity, normal, false);
        write_settings(gpu, &self.settings, UPPER, upper.opacity, upper.blend, clip);
        let mut merged = Vec::new();
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        for &(coord, below, above) in pairs {
            if below.is_none() && clip {
                continue;
            }
            let slot = match history.alloc(gpu, pool) {
                Ok(slot) => slot,
                Err(full) => {
                    merged.into_iter().for_each(|(_, slot)| pool.release(slot));
                    return Err(full);
                }
            };
            let mut pile = Pile::new(&self.work, Color::TRANSPARENT);
            let parts = [
                (below, LOWER, false),
                (above, UPPER, clip || upper.blend != normal),
            ];
            for (source, settings, mix) in parts {
                if let Some(source) = source {
                    pile.items.push(Item {
                        source: self.slot_image(&gpu.device, pool, source).bind_group,
                        settings,
                        mix,
                    });
                }
            }
            self.store_pile(&gpu.device, &mut encoder, pool, pile, slot);
            merged.push((coord, slot));
        }
        gpu.queue.submit([encoder.finish()]);
        Ok(merged)
    }
}

/// What to show if that takes no flattening.
fn plan(groups: &[GroupTiles], stack: &LayerStack) -> Option<ShownTile> {
    match groups {
        [] => Some(ShownTile::Empty),
        [only] => {
            let (index, slot) = only.base;
            let layer = &stack.layers()[index];
            let plain =
                only.clipped.is_empty() && layer.opacity == 1.0 && layer.blend == BlendMode::Normal;
            plain.then_some(ShownTile::Layer(slot))
        }
        _ => None,
    }
}

fn plain(image: &Image) -> Item {
    Item {
        source: image.bind_group.clone(),
        settings: PLAIN,
        mix: false,
    }
}

fn paper_color(background: Background) -> Color {
    if !background.visible {
        return Color::TRANSPARENT;
    }
    let [r, g, b] = background.color.map(f64::from);
    Color { r, g, b, a: 1.0 }
}

fn write_settings(
    gpu: &GpuContext,
    buffer: &Buffer,
    entry: u32,
    opacity: f32,
    blend: BlendMode,
    clip: bool,
) {
    let settings = Settings {
        opacity,
        mode: blend.shader_id(),
        clip: clip as u32,
        _pad: 0,
    };
    let at = entry as u64 * SETTINGS_STRIDE;
    gpu.queue
        .write_buffer(buffer, at, bytemuck::bytes_of(&settings));
}

fn begin_pass<'a>(
    encoder: &'a mut CommandEncoder,
    view: &TextureView,
    load: LoadOp<Color>,
) -> RenderPass<'a> {
    encoder.begin_render_pass(&RenderPassDescriptor {
        label: Some("layers"),
        color_attachments: &[Some(RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: Operations {
                load,
                store: StoreOp::Store,
            },
        })],
        ..Default::default()
    })
}

fn work_image(device: &Device, layout: &BindGroupLayout) -> Image {
    let texture = device.create_texture(&TextureDescriptor {
        label: Some("layer work"),
        size: Extent3d {
            width: TILE_SIZE,
            height: TILE_SIZE,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: WORK_FORMAT,
        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    image(device, layout, texture.create_view(&Default::default()))
}

fn image(device: &Device, layout: &BindGroupLayout, view: TextureView) -> Image {
    let bind_group = device.create_bind_group(&BindGroupDescriptor {
        label: Some("layer image"),
        layout,
        entries: &[BindGroupEntry {
            binding: 0,
            resource: BindingResource::TextureView(&view),
        }],
    });
    Image { view, bind_group }
}
