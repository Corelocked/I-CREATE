//! Strokes with a second brush, wet edges, or colours that are picked up from the layer.

use super::wet::{COLOR_FORMAT, Part, Plan, Track, WetPass, WetUniform};
use super::*;
use brush_engine::DualMode;

/// Kept for the next stroke, 0.5 MB each.
const MAX_SPARE: usize = 32;
/// Tiles that a stroke with colours can always cover: 4096 by 4096 pixels.
const LEAST_COLORED: usize = 256;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct RichUniform {
    mode: u32,
    colored: u32,
    edges: f32,
    _pad: u32,
}

/// How many tiles a stroke with colours can cover. Their masks take more memory than the tiles
/// and are not part of that budget, so they need a limit that suits the device as well.
pub fn most_tiles(pool: &TilePool) -> usize {
    LEAST_COLORED.max((pool.in_use() + pool.available()) / 4)
}

/// What only such strokes need.
pub struct RichPass {
    composite: RenderPipeline,
    layout: BindGroupLayout,
    uniform: Buffer,
    wet: Option<WetPass>,
    /// Masks with colours.
    spare: Vec<TextureView>,
}

/// One of these strokes.
pub struct Rich {
    /// What the dabs of the second brush are drawn with.
    second: Option<BindGroup>,
    is_wet: bool,
    track: Track,
    /// Where the second brush was. It can come before the first one, whose dabs may be held
    /// back or stray farther, so these are there without a [`StrokeTile`].
    seconds: HashMap<TileCoord, SecondMask>,
}

struct SecondMask {
    mask: TextureView,
    cleared: bool,
    tail: Option<TextureView>,
}

impl RichPass {
    fn new(gpu: &GpuContext) -> Self {
        let device = &gpu.device;
        let shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("rich composite"),
            source: ShaderSource::Wgsl(
                concat!(
                    include_str!("../composite.wgsl"),
                    include_str!("../composite_rich.wgsl")
                )
                .into(),
            ),
        });
        let composite = pipeline_with(
            device,
            None,
            &shader,
            ["vs", "fs_rich"],
            &[],
            PrimitiveTopology::TriangleList,
            TILE_FORMAT.into(),
        );
        Self {
            layout: composite.get_bind_group_layout(0),
            composite,
            uniform: device.create_buffer(&BufferDescriptor {
                label: Some("rich composite"),
                size: size_of::<RichUniform>() as u64,
                usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            wet: None,
            spare: Vec::new(),
        }
    }

    pub fn keep_spare(&mut self, masks: impl Iterator<Item = TextureView>) {
        self.spare.extend(masks);
        self.spare.truncate(MAX_SPARE);
    }
}

impl Rich {
    pub fn is_wet(&self) -> bool {
        self.is_wet
    }

    pub fn has_second(&self) -> bool {
        self.second.is_some()
    }

    /// What can be used again.
    pub fn into_masks(self) -> impl Iterator<Item = TextureView> {
        let masks = self.seconds.into_values();
        masks.flat_map(|s| std::iter::once(s.mask).chain(s.tail))
    }
}

impl StrokePass {
    /// `None` if the brush does nothing special, or not here.
    pub(super) fn begin_rich(
        &mut self,
        gpu: &GpuContext,
        paint: &Paint,
        tips: &mut Tips,
        pool: &TilePool,
        size: CanvasSize,
        target: Target,
    ) -> Option<Rich> {
        let effects = &paint.effects;
        // Masks have no colours to mix, and there are none in what is erased.
        let is_wet = effects.mixing > 0.0 && !target.is_mask && !target.erases(paint);
        if !is_wet && effects.wet_edges <= 0.0 && effects.second.is_none() {
            return None;
        }
        let pass = self.rich.get_or_insert_with(|| RichPass::new(gpu));
        let mode = effects.second.as_ref().map_or(0, |(_, mode)| match mode {
            DualMode::Multiply => 1,
            DualMode::Darken => 2,
            DualMode::Subtract => 3,
            DualMode::Overlay => 4,
            DualMode::Burn => 5,
        });
        let uniform = RichUniform {
            mode,
            colored: is_wet as u32,
            edges: effects.wet_edges.clamp(0.0, 1.0),
            _pad: 0,
        };
        gpu.queue
            .write_buffer(&pass.uniform, 0, bytemuck::bytes_of(&uniform));
        if is_wet {
            let wet = pass
                .wet
                .get_or_insert_with(|| WetPass::new(gpu, tips, &pool.layout));
            wet.start(
                gpu,
                WetUniform {
                    color: paint.color,
                    mixing: effects.mixing.clamp(0.0, 1.0),
                    canvas: [size.width as f32, size.height as f32],
                    keep: effects.keep.clamp(0.0, 1.0),
                    _pad: 0.0,
                },
            );
        }
        let second = effects.second.as_ref();
        Some(Rich {
            second: second.map(|(tip, _)| tips.group(gpu, tip.as_ref(), None).0),
            is_wet,
            track: Track::default(),
            seconds: HashMap::new(),
        })
    }

    pub(super) fn flush_rich(
        &mut self,
        gpu: &GpuContext,
        size: CanvasSize,
        masks: &mut Masks,
        pool: &mut TilePool,
        tiles: &mut LayerTiles,
    ) {
        let (Some(active), Some(pass)) = (&mut self.active, &mut self.rich) else {
            return;
        };
        let mut rich = active.rich.take().expect("checked before");
        if active.sheet.is_some() {
            // Not a second time.
            let dabs = active.queued.iter_mut().chain(&mut active.tail);
            dabs.for_each(|dab| dab.grain = 0.0);
        }
        let queued = std::mem::take(&mut active.queued);
        active.tail_changed = false;

        // All instances of this frame go into one buffer for each kind.
        let (mut instances, mut plan) = (Vec::new(), Plan::default());
        let mut parts = |dabs: &[Dab], track: &mut Track| -> Vec<Part> {
            if rich.is_wet {
                let base = |coord| match active.tiles.get(&coord) {
                    Some(tile) => tile.base,
                    None => tiles.get(TileId {
                        layer: active.layer,
                        coord,
                    }),
                };
                return plan.add(dabs, track, size, base);
            }
            let touched = |dab: &Dab| {
                let paints = dab.kind == DabKind::Paint;
                touched_tiles(dab, size).filter(move |_| paints)
            };
            vec![Part::plain(bin(
                dabs,
                touched,
                &mut instances,
                DabInstance::new,
            ))]
        };
        let main = parts(&queued, &mut rich.track);
        let tail = parts(&active.tail, &mut rich.track.clone());
        let touched = |dab: &Dab| {
            let is_second = dab.kind == DabKind::Second;
            touched_tiles(dab, size).filter(move |_| is_second)
        };
        let second = bin(&queued, touched, &mut instances, DabInstance::new);
        let second_tail = bin(&active.tail, touched, &mut instances, DabInstance::new);
        fill_instances(gpu, &mut self.instances, &instances);
        if let Some(wet) = &mut pass.wet
            && rich.is_wet
        {
            wet.upload(gpu, &plan);
        }

        // Ordered, so that running out of tiles is at least deterministic.
        let on = |parts: &[Part]| -> BTreeSet<TileCoord> {
            parts.iter().flat_map(|p| p.dabs.keys().copied()).collect()
        };
        let (now, tail_now) = (on(&main), on(&tail));
        let mut dirty: BTreeSet<TileCoord> = now.union(&tail_now).copied().collect();
        dirty.extend(active.tail_shown.drain(..));
        active.tail_shown.extend(&tail_now);
        let is_used = |coord: &TileCoord| now.contains(coord) || tail_now.contains(coord);
        let closed = active.make_room(&mut dirty, is_used, pool, tiles);
        if rich.is_wet {
            pass.spare.extend(closed);
        } else {
            self.spare_masks.extend(closed);
        }
        for &coord in &dirty {
            let (spare, format) = if rich.is_wet {
                (&mut pass.spare, COLOR_FORMAT)
            } else {
                (&mut self.spare_masks, MASK_FORMAT)
            };
            active.open(gpu, coord, masks, pool, tiles, || {
                take_mask_of(spare, &gpu.device, format)
            });
        }

        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        let lasting = second.keys().filter(|c| active.can_paint(**c));
        let shown = second_tail.keys().filter(|c| active.tiles.contains_key(c));
        for coord in lasting.chain(shown) {
            rich.seconds.entry(*coord).or_insert_with(|| SecondMask {
                mask: take_mask(&mut self.spare_masks, &gpu.device),
                cleared: false,
                tail: None,
            });
        }
        let stamp = |encoder: &mut CommandEncoder,
                     view: &TextureView,
                     clear: bool,
                     tip: &BindGroup,
                     range: Range<u32>| {
            let load = if clear {
                LoadOp::Clear(Color::TRANSPARENT)
            } else {
                LoadOp::Load
            };
            let mut pass = begin_pass(encoder, "dabs", view, load);
            pass.set_pipeline(&self.dab_pipeline);
            pass.set_bind_group(0, tip, &[]);
            pass.set_vertex_buffer(0, self.instances.slice(..));
            pass.draw(0..4, range);
        };
        for (coord, mask) in &mut rich.seconds {
            let tip = rich.second.as_ref().expect("it has dabs");
            let dabs = second.get(coord).cloned();
            if dabs.is_some() || !mask.cleared {
                stamp(
                    &mut encoder,
                    &mask.mask,
                    !mask.cleared,
                    tip,
                    dabs.unwrap_or(0..0),
                );
                mask.cleared = true;
                dirty.insert(*coord);
            }
            let Some(tile) = active.tiles.get_mut(coord) else {
                continue;
            };
            let tail = second_tail.get(coord);
            if tail.is_some() != mask.tail.is_some() {
                tile.composite = None;
                dirty.insert(*coord);
            }
            if let Some(range) = tail {
                let view = mask
                    .tail
                    .get_or_insert_with(|| take_mask(&mut self.spare_masks, &gpu.device));
                stamp(&mut encoder, view, true, tip, range.clone());
                dirty.insert(*coord);
            } else {
                self.spare_masks.extend(mask.tail.take());
            }
        }

        for (coord, tile) in &mut active.tiles {
            if tail_now.contains(coord) != tile.tail_mask.is_some() {
                tile.composite = None;
            }
            if tail_now.contains(coord) {
                tile.tail_mask.get_or_insert_with(|| {
                    if rich.is_wet {
                        take_mask_of(&mut pass.spare, &gpu.device, COLOR_FORMAT)
                    } else {
                        take_mask(&mut self.spare_masks, &gpu.device)
                    }
                });
            } else if rich.is_wet {
                pass.keep_spare(tile.tail_mask.take().into_iter());
            } else {
                self.spare_masks.extend(tile.tail_mask.take());
            }
        }
        // Tails of whole shapes can need so many cells that nothing else is left of them.
        let overwrites = rich.is_wet && tail.len() > 1;
        let mut wiped = BTreeSet::new();
        for (is_tail, parts) in [(false, &main), (true, &tail)] {
            if is_tail
                && overwrites
                && let Some(wet) = &mut pass.wet
            {
                wet.save(gpu, &mut encoder, false);
            }
            let wet = pass.wet.as_ref().filter(|_| rich.is_wet);
            for part in parts {
                if let Some(wet) = wet {
                    wet.pick_up(&mut encoder, pool, part);
                }
                for (coord, range) in &part.dabs {
                    let Some(tile) = active.tiles.get_mut(coord) else {
                        continue;
                    };
                    let (view, clear) = if is_tail {
                        let view = tile.tail_mask.as_ref().expect("made just now");
                        (view, wiped.insert(*coord))
                    } else {
                        tile.marked = true;
                        (&tile.mask, !std::mem::replace(&mut tile.mask_cleared, true))
                    };
                    match wet {
                        Some(wet) => {
                            wet.stamp(&mut encoder, view, clear, &active.tip, range.clone())
                        }
                        None => stamp(&mut encoder, view, clear, &active.tip, range.clone()),
                    }
                }
            }
        }
        if overwrites && let Some(wet) = &mut pass.wet {
            wet.save(gpu, &mut encoder, true);
        }

        for coord in dirty {
            let Some(tile) = active.tiles.get_mut(&coord) else {
                continue;
            };
            if !std::mem::replace(&mut tile.mask_cleared, true) {
                // Recycled masks still hold an older stroke.
                begin_pass(
                    &mut encoder,
                    "dabs",
                    &tile.mask,
                    LoadOp::Clear(Color::TRANSPARENT),
                );
            }
            let second = rich.seconds.get(&coord);
            if second.is_some() != tile.has_second {
                tile.has_second = second.is_some();
                tile.composite = None;
            }
            let group = tile.composite.get_or_insert_with(|| {
                let sheet = sheet_on(gpu, active.sheet.as_ref(), coord);
                let blank = if rich.is_wet {
                    // The others count as opaque.
                    &self.blank_base
                } else {
                    &self.blank_mask
                };
                let mut entries = self.inputs.entries(
                    sheet.as_ref(),
                    [
                        tile.base_view.as_ref().unwrap_or(&self.blank_base),
                        &tile.mask,
                        tile.tail_mask.as_ref().unwrap_or(blank),
                        &tile.selection,
                    ],
                );
                let tail = second.and_then(|s| s.tail.as_ref());
                entries.extend([
                    BindGroupEntry {
                        binding: 8,
                        resource: pass.uniform.as_entire_binding(),
                    },
                    view_entry(9, second.map_or(&self.blank_mask, |s| &s.mask)),
                    view_entry(10, tail.unwrap_or(&self.blank_mask)),
                ]);
                gpu.device.create_bind_group(&BindGroupDescriptor {
                    label: Some("rich composite"),
                    layout: &pass.layout,
                    entries: &entries,
                })
            });
            composite(&mut encoder, &pass.composite, group, &tile.live_view);
            let id = TileId {
                layer: active.layer,
                coord,
            };
            tiles.repainted(id, tile.live);
        }
        active.rich = Some(rich);
        gpu.queue.submit([encoder.finish()]);
    }
}

fn fill_instances(gpu: &GpuContext, buffer: &mut Buffer, instances: &[DabInstance]) {
    if instances.is_empty() {
        return;
    }
    if buffer.size() < std::mem::size_of_val(instances) as u64 {
        let count = instances.len().next_power_of_two() as u64;
        *buffer = instance_buffer::<DabInstance>(&gpu.device, count);
    }
    gpu.queue
        .write_buffer(buffer, 0, bytemuck::cast_slice(instances));
}
