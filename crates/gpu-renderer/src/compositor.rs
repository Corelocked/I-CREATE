use crate::GpuContext;
use crate::history::History;
use crate::layer_tiles::LayerTiles;
use crate::stroke::blank;
use crate::tile_pool::{PoolFull, TILE_FORMAT, TilePool, TileSlot};
use bytemuck::{Pod, Zeroable};
use core_engine::{
    Background, BlendMode, CanvasSize, Layer, LayerId, LayerNode, LayerStack, TILE_SIZE, TileCoord,
    TileId,
};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use wgpu::*;

/// Many layers on top of each other would add up the rounding errors of 8 bits.
const WORK_FORMAT: TextureFormat = TextureFormat::Rgba16Float;
/// Tiles that keep their flattened surroundings while being drawn on, usually 1 MB each at most.
pub const MAX_CACHED: usize = 64;
/// What they keep altogether, half a MB each. Layers inside of folders can need more.
const MAX_IMAGES: usize = 2 * MAX_CACHED;

const SETTINGS_STRIDE: u64 = 256;
/// Entries after those of the layers: copy unchanged, and the two sides of a merge.
const PLAIN: u32 = LayerStack::MAX_LAYERS as u32;
const LOWER: u32 = PLAIN + 1;
const UPPER: u32 = PLAIN + 2;
/// What the shader knows in place of a blend mode: go from the backdrop to the source.
const FADE: u32 = 99;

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
    /// Stands in for a mask that hides nothing.
    no_mask: BindGroup,
    /// Two for each picture inside of another one, made when needed.
    work: Vec<[Image; 2]>,
    shown: HashMap<TileCoord, Shown>,
    cached: HashMap<TileCoord, Cached>,
    spare: Vec<Image>,
    clock: u64,
    /// What `shown` and `cached` are based on.
    stack: Option<LayerStack>,
    nodes: Vec<LayerNode>,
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

/// What surrounds the active layer, flattened.
#[derive(Default)]
struct Cached {
    /// By the level of the pile it is for, and whether it goes below.
    images: HashMap<(usize, bool), Image>,
    used: u64,
}

/// A layer that has something in one tile, or a folder.
struct Part {
    index: usize,
    what: What,
    mask: Option<TileSlot>,
    clipped: Vec<Part>,
}

enum What {
    Tile(TileSlot),
    /// Flattened by itself.
    Folder(Vec<Part>),
    /// Mixes with what is below, but does not replace it completely.
    Through(Vec<Part>),
}

impl Part {
    fn is_in(&self, layers: &Range<usize>) -> bool {
        let inside: &[Part] = match &self.what {
            What::Tile(_) => &[],
            What::Folder(parts) | What::Through(parts) => parts,
        };
        let mut others = inside.iter().chain(&self.clipped);
        layers.contains(&self.index) || others.any(|part| part.is_in(layers))
    }

    /// Whether it can be flattened together with others without knowing what is below them.
    fn is_normal(&self, stack: &LayerStack) -> bool {
        stack.layers()[self.index].blend == BlendMode::Normal
            && !matches!(self.what, What::Through(_))
    }

    fn is_single(&self) -> bool {
        matches!(self.what, What::Tile(_)) && self.clipped.is_empty()
    }
}

/// A layer that is as quick to draw as its flattened copy is not worth keeping.
fn is_worth_keeping(parts: &[Part]) -> bool {
    parts.len() > 1 || parts.iter().any(|part| !part.is_single())
}

/// All that flattening a tile takes.
struct Job<'a> {
    device: &'a Device,
    encoder: &'a mut CommandEncoder,
    stack: &'a LayerStack,
    pool: &'a TilePool,
    /// The layers that change again and again. What is around them is kept.
    drawn: Option<Range<usize>>,
    cached: Cached,
}

struct Item {
    source: BindGroup,
    mask: BindGroup,
    settings: u32,
    /// Needs the shader to read what is below, rather than leaving it to the hardware.
    mix: bool,
}

/// Collects images to put on top of each other, so that they share render passes.
struct Pile {
    /// How many others this one is a part of. Those of the same level share their images, so
    /// only one can be in use at a time.
    level: usize,
    work: [Image; 2],
    front: usize,
    clear: Option<Color>,
    items: Vec<Item>,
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
        write_settings(gpu, &settings, PLAIN, 1.0, 0, false);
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
                Some(&image_layout),
            ];
            let used = if entry == "fs_mix" { 4 } else { 3 };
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
        let no_mask = blank(device, TILE_FORMAT);
        Self {
            over: pipeline("fs_over", blended),
            mix: pipeline("fs_mix", WORK_FORMAT.into()),
            store: pipeline("fs_over", TILE_FORMAT.into()),
            settings,
            settings_group,
            slots: HashMap::new(),
            no_mask: image(device, &image_layout, no_mask).bind_group,
            work: Vec::new(),
            image_layout,
            shown: HashMap::new(),
            cached: HashMap::new(),
            spare: Vec::new(),
            clock: 0,
            stack: None,
            nodes: Vec::new(),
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
        // A folder can be moved as a whole, and masks are part of their layer.
        let own = stack.tile_owners_of(active);
        for id in tiles.changed.drain() {
            if let Some(shown) = self.shown.get_mut(&id.coord) {
                shown.fresh = false;
            }
            if !own.contains(&id.layer)
                && let Some(cached) = self.cached.remove(&id.coord)
            {
                self.recycle(cached);
            }
        }
        for &coord in visible {
            if self.shown.get(&coord).is_some_and(|s| s.fresh) {
                continue;
            }
            let parts = parts_at(&self.nodes, coord, stack, tiles, false);
            let old = self.shown.remove(&coord).map(|s| s.tile);
            let tile = match plan(&parts, stack) {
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
                    let index = stack.index_of(active).filter(|_| drawing);
                    let mut cached = self.cached.remove(&coord).unwrap_or_default();
                    cached.used = self.clock;
                    let mut job = Job {
                        device: &gpu.device,
                        encoder,
                        stack,
                        pool,
                        drawn: index.map(|index| stack.range(index)),
                        cached,
                    };
                    let mut pile = self.pile(&gpu.device, 0, paper_color(stack.background));
                    self.add_parts(&mut job, &parts, &mut pile);
                    let cached = job.cached;
                    self.store_pile(&gpu.device, encoder, pool, pile, slot);
                    self.keep(coord, cached);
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
            .filter(|&coord| {
                plan(&parts_at(&self.nodes, coord, stack, tiles, false), stack).is_none()
            })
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
        self.nodes = stack.visible_nodes(None);
        self.write_nodes(gpu, stack, &self.nodes, false);
    }

    fn write_nodes(&self, gpu: &GpuContext, stack: &LayerStack, nodes: &[LayerNode], clip: bool) {
        for node in nodes {
            let layer = &stack.layers()[node.index];
            let mode = if node.through {
                FADE
            } else {
                layer.blend.shader_id()
            };
            let entry = node.index as u32;
            write_settings(gpu, &self.settings, entry, layer.opacity, mode, clip);
            self.write_nodes(gpu, stack, &node.children, false);
            self.write_nodes(gpu, stack, &node.clipped, true);
        }
    }

    /// An empty pile. Whatever was on the last one of this level is gone.
    fn pile(&mut self, device: &Device, level: usize, clear: Color) -> Pile {
        while self.work.len() <= level {
            let work = || work_image(device, &self.image_layout);
            self.work.push([work(), work()]);
        }
        Pile {
            level,
            work: self.work[level].clone(),
            front: 0,
            clear: Some(clear),
            items: Vec::new(),
        }
    }

    /// Put parts on top of what is in a pile. If one of them is drawn on, all that is below and
    /// above it is flattened only once.
    fn add_parts(&mut self, job: &mut Job<'_>, parts: &[Part], pile: &mut Pile) {
        let drawn = job.drawn.clone();
        let is_drawn = |part: &Part| drawn.as_ref().is_some_and(|drawn| part.is_in(drawn));
        let Some(first) = parts.iter().position(is_drawn) else {
            for part in parts {
                self.add_part(job, part, pile);
            }
            return;
        };
        let last = parts.iter().rposition(is_drawn).unwrap_or(first);
        let normal = |part: &&Part| part.is_normal(job.stack);
        let above = parts[last + 1..].iter().rev().take_while(normal).count();
        let (rest, above) = parts.split_at(parts.len() - above);
        let (below, middle) = rest.split_at(first);

        let key = (pile.level, true);
        if let Some(image) = job.cached.images.get(&key) {
            // This has everything that is in the pile so far as well.
            pile.clear = Some(Color::TRANSPARENT);
            pile.items = vec![self.plain(image)];
        } else {
            for part in below {
                self.add_part(job, part, pile);
            }
            if is_worth_keeping(below) {
                let result = self.finish(job.encoder, pile);
                let image = self.kept(job, &result);
                job.cached.images.insert(key, image);
            }
        }
        for part in middle {
            self.add_part(job, part, pile);
        }
        if !is_worth_keeping(above) {
            for part in above {
                self.add_part(job, part, pile);
            }
            return;
        }
        let key = (pile.level, false);
        if !job.cached.images.contains_key(&key) {
            // It may still refer to images that are drawn over now.
            self.finish(job.encoder, pile);
            let mut inner = self.pile(job.device, pile.level + 1, Color::TRANSPARENT);
            for part in above {
                self.add_part(job, part, &mut inner);
            }
            let result = self.finish(job.encoder, &mut inner);
            let image = self.kept(job, &result);
            job.cached.images.insert(key, image);
        }
        pile.items.push(self.plain(&job.cached.images[&key]));
    }

    fn add_part(&mut self, job: &mut Job<'_>, part: &Part, pile: &mut Pile) {
        let mut before = None;
        if !part.is_single() {
            // The pile may still refer to images that are drawn over now.
            before = Some(self.finish(job.encoder, pile));
        }
        let level = pile.level + 1;
        let source = match (&part.what, before) {
            (What::Through(inside), Some(before)) => {
                let mut inner = self.pile(job.device, level, Color::TRANSPARENT);
                inner.items.push(self.plain(&before));
                self.add_parts(job, inside, &mut inner);
                self.finish(job.encoder, &mut inner)
            }
            _ if part.clipped.is_empty() => self.content(job, &part.what, level),
            _ => {
                let base = self.content(job, &part.what, level + 1);
                let mut inner = self.pile(job.device, level, Color::TRANSPARENT);
                inner.items.push(self.plain(&base));
                for clipped in &part.clipped {
                    if !clipped.is_single() {
                        self.finish(job.encoder, &mut inner);
                    }
                    let source = self.content(job, &clipped.what, level + 1);
                    let item = self.item(job, clipped, &source, true);
                    inner.items.push(item);
                }
                self.finish(job.encoder, &mut inner)
            }
        };
        let mix = !part.is_normal(job.stack);
        let item = self.item(job, part, &source, mix);
        pile.items.push(item);
    }

    /// The paint of a layer, or everything in a folder on a pile of the given level.
    fn content(&mut self, job: &mut Job<'_>, what: &What, level: usize) -> Image {
        match what {
            What::Tile(slot) => self.slot_image(job.device, job.pool, *slot),
            What::Folder(inside) | What::Through(inside) => {
                let mut inner = self.pile(job.device, level, Color::TRANSPARENT);
                self.add_parts(job, inside, &mut inner);
                self.finish(job.encoder, &mut inner)
            }
        }
    }

    /// With the settings and the mask of its layer.
    fn item(&mut self, job: &Job<'_>, part: &Part, source: &Image, mix: bool) -> Item {
        Item {
            source: source.bind_group.clone(),
            mask: self.mask_group(job.device, job.pool, part.mask),
            settings: part.index as u32,
            mix,
        }
    }

    fn mask_group(
        &mut self,
        device: &Device,
        pool: &TilePool,
        mask: Option<TileSlot>,
    ) -> BindGroup {
        match mask {
            Some(slot) => self.slot_image(device, pool, slot).bind_group,
            None => self.no_mask.clone(),
        }
    }

    fn plain(&self, image: &Image) -> Item {
        Item {
            source: image.bind_group.clone(),
            mask: self.no_mask.clone(),
            settings: PLAIN,
            mix: false,
        }
    }

    /// A copy that stays when the pile it is from is used for something else.
    fn kept(&mut self, job: &mut Job<'_>, from: &Image) -> Image {
        let image = self
            .spare
            .pop()
            .unwrap_or_else(|| work_image(job.device, &self.image_layout));
        self.copy(job.encoder, &self.over, from, &image.view);
        image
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
                pass.set_bind_group(3, &pile.work[pile.front ^ 1].bind_group, &[]);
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
        pass.set_bind_group(2, &item.mask, &[]);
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
        self.draw(&mut pass, &self.plain(from));
    }

    fn slot_image(&mut self, device: &Device, pool: &TilePool, slot: TileSlot) -> Image {
        self.slots
            .entry(slot)
            .or_insert_with(|| image(device, &self.image_layout, pool.level_view(slot, 0)))
            .clone()
    }

    fn keep(&mut self, coord: TileCoord, cached: Cached) {
        if cached.images.is_empty() {
            return;
        }
        self.cached.insert(coord, cached);
        while self.cached.len() > MAX_CACHED || self.images_kept() > MAX_IMAGES {
            let (&oldest, _) = self.cached.iter().min_by_key(|(_, c)| c.used).unwrap();
            let cached = self.cached.remove(&oldest).unwrap();
            self.recycle(cached);
        }
    }

    fn images_kept(&self) -> usize {
        self.cached.values().map(|c| c.images.len()).sum()
    }

    fn recycle(&mut self, cached: Cached) {
        self.spare.extend(cached.images.into_values());
        self.spare.truncate(MAX_CACHED / 2);
    }

    /// Flatten `upper` onto `lower`, using up the opacity and the masks of both. The pairs are
    /// the tiles of the two layers. `clip` says that `upper` only shows inside `lower`.
    pub fn merge(
        &mut self,
        gpu: &GpuContext,
        pool: &mut TilePool,
        history: &mut History,
        (lower, upper): (&Layer, &Layer),
        clip: bool,
        pairs: &[(TileCoord, [Masked; 2])],
    ) -> Result<Vec<(TileCoord, TileSlot)>, PoolFull> {
        let normal = BlendMode::Normal;
        let mode = |blend: BlendMode| blend.shader_id();
        let settings = &self.settings;
        write_settings(gpu, settings, LOWER, lower.opacity, mode(normal), false);
        write_settings(gpu, settings, UPPER, upper.opacity, mode(upper.blend), clip);
        let mut work = Vec::new();
        for &(coord, [below, above]) in pairs {
            let mut items = Vec::new();
            for (part, settings, mix) in [
                (below, LOWER, false),
                (above, UPPER, clip || upper.blend != normal),
            ] {
                if let Some(paint) = part.paint {
                    items.push(Item {
                        source: self.slot_image(&gpu.device, pool, paint).bind_group,
                        mask: self.mask_group(&gpu.device, pool, part.mask),
                        settings,
                        mix,
                    });
                }
            }
            if !items.is_empty() && !(clip && below.paint.is_none()) {
                work.push((coord, items));
            }
        }
        self.draw_items(gpu, pool, history, work)
    }

    /// Paint without what its mask hides, for each of these places.
    pub fn apply_masks(
        &mut self,
        gpu: &GpuContext,
        pool: &mut TilePool,
        history: &mut History,
        tiles: &[(TileCoord, TileSlot, TileSlot)],
    ) -> Result<Vec<(TileCoord, TileSlot)>, PoolFull> {
        let mut work = Vec::new();
        for &(coord, paint, mask) in tiles {
            let paint = self.slot_image(&gpu.device, pool, paint);
            let mask = self.mask_group(&gpu.device, pool, Some(mask));
            let item = Item {
                mask,
                ..self.plain(&paint)
            };
            work.push((coord, vec![item]));
        }
        self.draw_items(gpu, pool, history, work)
    }

    /// Everything that can be seen in a folder, as if there was nothing below it. Some of the
    /// tiles may be shared with a layer in it.
    pub fn flatten_folder(
        &mut self,
        gpu: &GpuContext,
        pool: &mut TilePool,
        history: &mut History,
        tiles: &LayerTiles,
        (stack, folder): (&LayerStack, LayerId),
        coords: &[TileCoord],
    ) -> Result<Vec<(TileCoord, TileSlot)>, PoolFull> {
        let nodes = stack.visible_nodes(Some(folder));
        self.write_nodes(gpu, stack, &nodes, false);
        let mut flat: Vec<(TileCoord, TileSlot)> = Vec::new();
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        for &coord in coords {
            let parts = parts_at(&nodes, coord, stack, tiles, false);
            let slot = match plan(&parts, stack) {
                Some(ShownTile::Layer(slot)) => pool.share(slot),
                Some(_) => continue,
                None => match history.alloc(gpu, pool) {
                    Ok(slot) => {
                        let mut job = Job {
                            device: &gpu.device,
                            encoder: &mut encoder,
                            stack,
                            pool,
                            drawn: None,
                            cached: Cached::default(),
                        };
                        let mut pile = self.pile(&gpu.device, 0, Color::TRANSPARENT);
                        self.add_parts(&mut job, &parts, &mut pile);
                        self.store_pile(&gpu.device, &mut encoder, pool, pile, slot);
                        slot
                    }
                    Err(full) => {
                        flat.into_iter().for_each(|(_, slot)| pool.release(slot));
                        return Err(full);
                    }
                },
            };
            flat.push((coord, slot));
        }
        gpu.queue.submit([encoder.finish()]);
        Ok(flat)
    }

    /// Put each list of items on top of each other, into a new tile.
    fn draw_items(
        &mut self,
        gpu: &GpuContext,
        pool: &mut TilePool,
        history: &mut History,
        work: Vec<(TileCoord, Vec<Item>)>,
    ) -> Result<Vec<(TileCoord, TileSlot)>, PoolFull> {
        let mut done: Vec<(TileCoord, TileSlot)> = Vec::new();
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        for (coord, items) in work {
            let slot = match history.alloc(gpu, pool) {
                Ok(slot) => slot,
                Err(full) => {
                    done.into_iter().for_each(|(_, slot)| pool.release(slot));
                    return Err(full);
                }
            };
            let mut pile = self.pile(&gpu.device, 0, Color::TRANSPARENT);
            pile.items = items;
            self.store_pile(&gpu.device, &mut encoder, pool, pile, slot);
            done.push((coord, slot));
        }
        gpu.queue.submit([encoder.finish()]);
        Ok(done)
    }
}

/// The paint of a layer in one tile, with its mask if that is in use.
#[derive(Clone, Copy, Default)]
pub struct Masked {
    pub paint: Option<TileSlot>,
    pub mask: Option<TileSlot>,
}

/// Whether nothing in it has to know what is below. Not only of what is in one tile, which can
/// change with every step of a move, unlike what is kept of its surroundings.
fn is_normal(node: &LayerNode, stack: &LayerStack) -> bool {
    stack.layers()[node.index].blend == BlendMode::Normal
        && (!node.through || node.children.iter().all(|node| is_normal(node, stack)))
}

/// What each of the layers has in one tile. Folders that are as if they were not there are left
/// out, so that their layers can be drawn like all others. `clipped` says that all of this is
/// clipped to the same layer.
fn parts_at(
    nodes: &[LayerNode],
    coord: TileCoord,
    stack: &LayerStack,
    tiles: &LayerTiles,
    clipped: bool,
) -> Vec<Part> {
    let mut parts = Vec::new();
    for node in nodes {
        let layer = &stack.layers()[node.index];
        let find = |layer: LayerId| tiles.get(TileId { layer, coord });
        let mask = layer.active_mask().and_then(find);
        let what = if layer.is_folder() {
            let mut inside = parts_at(&node.children, coord, stack, tiles, false);
            if inside.is_empty() {
                continue;
            }
            let whole = layer.opacity == 1.0 && mask.is_none();
            let normal = node.children.iter().all(|node| is_normal(node, stack));
            let alone = layer.blend == BlendMode::Normal && node.clipped.is_empty() && !clipped;
            if whole && (node.through || (normal && alone)) {
                parts.append(&mut inside);
                continue;
            }
            if node.through && !normal {
                What::Through(inside)
            } else {
                What::Folder(inside)
            }
        } else {
            match find(layer.id) {
                Some(slot) => What::Tile(slot),
                // Without a base, there is nothing to clip to.
                None => continue,
            }
        };
        parts.push(Part {
            index: node.index,
            what,
            mask,
            clipped: parts_at(&node.clipped, coord, stack, tiles, true),
        });
    }
    parts
}

/// What to show if that takes no flattening.
fn plan(parts: &[Part], stack: &LayerStack) -> Option<ShownTile> {
    match parts {
        [] => Some(ShownTile::Empty),
        [only] => {
            let What::Tile(slot) = only.what else {
                return None;
            };
            let layer = &stack.layers()[only.index];
            let plain = only.clipped.is_empty()
                && only.mask.is_none()
                && layer.opacity == 1.0
                && layer.blend == BlendMode::Normal;
            plain.then_some(ShownTile::Layer(slot))
        }
        _ => None,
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
    mode: u32,
    clip: bool,
) {
    let settings = Settings {
        opacity,
        mode,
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
