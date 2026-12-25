//! Layers, checked against the reference blending in core-engine.

use brush_engine::{Brush, Dab, Effects, Paint, Stroke, StrokePoint};
use core_engine::{
    BlendMode, CanvasSize, Change, Distortion, Layer, LayerId, LayerKind, LayerNode, LayerStack,
    Selection, Spot, TileCoord, TileId, ViewTransform,
};
use glam::Vec2;
use gpu_renderer::{GpuContext, Renderer, TileBudget, wgpu};
use std::collections::HashMap;

/// Two tiles, so that layers can have paint in one and not in the other.
const SIZE: CanvasSize = CanvasSize {
    width: 512,
    height: 256,
};
const SIZE_F: Vec2 = Vec2::new(512.0, 256.0);
const TILE_PIXELS: usize = 256 * 256;
const INK: Paint = Paint {
    color: [0.2, 0.4, 0.8],
    opacity: 0.7,
    erase: false,
    tip: None,
    grain: None,
    sheet: None,
    effects: Effects::NONE,
};

struct Random(u32);

impl Random {
    fn next(&mut self, below: u32) -> u32 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.0 >> 8) % below
    }

    fn unit(&mut self) -> f32 {
        self.next(256) as f32 / 255.0
    }

    /// Blocks of random colours and coverage, including the extremes.
    fn tile(&mut self) -> Vec<u8> {
        let blocks: Vec<[u8; 4]> = (0..1024)
            .map(|_| {
                let a = [0, 255, 255, self.next(256)][self.next(4) as usize];
                let mut channel =
                    || (a * [0, 255, self.next(256)][self.next(3) as usize] / 255) as u8;
                [channel(), channel(), channel(), a as u8]
            })
            .collect();
        (0..TILE_PIXELS)
            .flat_map(|i| blocks[i % 256 / 8 + i / 256 / 8 * 32])
            .collect()
    }
}

type Pixels = HashMap<TileId, Vec<u8>>;

fn renderer(gpu_tiles: u32) -> Renderer {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let gpu = GpuContext::new(instance, None).expect("these tests need a GPU adapter");
    let budget = TileBudget {
        gpu_tiles,
        undo_gpu_tiles: 64,
        undo_ram_bytes: 64 << 20,
    };
    Renderer::new(gpu, SIZE, budget)
}

fn show(r: &mut Renderer) -> Vec<u8> {
    let view = ViewTransform {
        pan: Vec2::ZERO,
        zoom: 1.0,
        rotation: 0.0,
        mirrored: false,
    };
    r.render_to_pixels((SIZE.width, SIZE.height), &view, false)
}

/// Any change to the settings makes the compositor start over.
fn show_from_scratch(r: &mut Renderer) -> Vec<u8> {
    let id = r.canvas.layers().active().id;
    r.canvas
        .edit_layers(&r.gpu, |s| s.get_mut(id).unwrap().name.push('.'));
    show(r)
}

fn worst(a: &[u8], b: &[u8]) -> u8 {
    a.iter().zip(b).map(|(a, b)| a.abs_diff(*b)).max().unwrap()
}

fn fill(r: &mut Renderer, layer: LayerId, x: u32, rgba: Vec<u8>, pixels: &mut Pixels) {
    let coord = TileCoord { x, y: 0 };
    let id = TileId { layer, coord };
    r.canvas.write_tile(&r.gpu, id, &rgba).unwrap();
    pixels.insert(id, rgba);
}

/// Random layers with random settings, on a coloured background.
fn random_document(r: &mut Renderer, random: &mut Random, count: usize) -> Pixels {
    let mut pixels = Pixels::new();
    while r.canvas.layers().layers().len() < count {
        r.canvas.add_layer(&r.gpu).unwrap();
    }
    let ids: Vec<_> = r.canvas.layers().layers().iter().map(|l| l.id).collect();
    for id in ids {
        for x in 0..2 {
            if random.next(4) > 0 {
                fill(r, id, x, random.tile(), &mut pixels);
            }
        }
        r.canvas.edit_layers(&r.gpu, |s| {
            s.background.color = [0.8, 0.6, 0.4];
            let layer = s.get_mut(id).unwrap();
            layer.opacity = [1.0, random.unit()][random.next(2) as usize];
            layer.clip = random.next(3) == 0;
            layer.visible = random.next(6) > 0;
            if random.next(2) == 0 {
                layer.blend = BlendMode::ALL[random.next(BlendMode::ALL.len() as u32) as usize];
            }
        });
    }
    r.canvas.commit_edit();
    pixels
}

/// Turns a flat document into one with folders in folders, and masks on both.
fn group_at_random(r: &mut Renderer, random: &mut Random, pixels: &mut Pixels) {
    for _ in 0..4 {
        let layers = r.canvas.layers().layers();
        let id = layers[random.next(layers.len() as u32) as usize].id;
        r.canvas.select_layer(&r.gpu, id);
        r.canvas.add_folder(&r.gpu);
    }
    for _ in 0..16 {
        let stack = r.canvas.layers();
        let id = stack.layers()[random.next(stack.layers().len() as u32) as usize].id;
        let folders = stack.layers().iter().filter(|l| l.is_folder());
        let parents = folders.map(|l| Some(l.id)).chain([None]);
        let spots: Vec<_> = parents
            .flat_map(|parent| (0..=stack.layers().len()).map(move |at| Spot { parent, at }))
            .filter(|&spot| stack.can_move(id, spot))
            .collect();
        let spot = spots[random.next(spots.len() as u32) as usize];
        assert!(r.canvas.move_layer(&r.gpu, id, spot));
    }
    let layers = r.canvas.layers().layers().to_vec();
    for layer in layers {
        if layer.is_folder() {
            r.canvas.edit_layers(&r.gpu, |s| {
                let layer = s.get_mut(layer.id).unwrap();
                let through = random.next(3) > 0;
                layer.kind = LayerKind::Folder {
                    open: random.next(2) == 0,
                    through,
                };
                layer.opacity = [1.0, random.unit()][random.next(2) as usize];
                layer.clip = random.next(4) == 0;
                if !through && random.next(2) == 0 {
                    layer.blend = BlendMode::ALL[random.next(BlendMode::ALL.len() as u32) as usize];
                }
            });
        }
        if random.next(3) == 0 {
            assert!(r.canvas.add_mask(&r.gpu, layer.id).unwrap());
            let mask = r.canvas.layers().painted_id().unwrap();
            for x in 0..2 {
                if random.next(4) > 0 {
                    // Only how opaque it is matters.
                    fill(r, mask, x, random.tile(), pixels);
                }
            }
            if random.next(4) == 0 {
                r.canvas.edit_layers(&r.gpu, |s| {
                    s.get_mut(layer.id).unwrap().mask.as_mut().unwrap().on = false;
                });
            }
        }
    }
    r.canvas.commit_edit();
}

/// Flattens one pixel. `get` finds what a layer or a mask has there.
struct Flat<'a> {
    stack: &'a LayerStack,
    get: &'a dyn Fn(LayerId) -> [f32; 4],
}

impl Flat<'_> {
    fn share(&self, layer: &Layer) -> f32 {
        let hidden = layer.active_mask().map_or(0.0, |mask| (self.get)(mask)[3]);
        layer.opacity * (1.0 - hidden)
    }

    fn content(&self, node: &LayerNode) -> [f32; 4] {
        let layer = &self.stack.layers()[node.index];
        if layer.is_folder() {
            self.over([0.0; 4], &node.children)
        } else {
            (self.get)(layer.id)
        }
    }

    fn over(&self, mut result: [f32; 4], nodes: &[LayerNode]) -> [f32; 4] {
        for node in nodes {
            let layer = &self.stack.layers()[node.index];
            let share = self.share(layer);
            if node.through {
                let all = self.over(result, &node.children);
                result = std::array::from_fn(|c| result[c] + (all[c] - result[c]) * share);
                continue;
            }
            let mut color = self.content(node);
            for node in &node.clipped {
                let layer = &self.stack.layers()[node.index];
                let source = self.content(node);
                color = (layer.blend).composite(color, source, self.share(layer), true);
            }
            result = layer.blend.composite(result, color, share, false);
        }
        result
    }
}

/// The same, computed pixel by pixel on the CPU.
fn reference(stack: &LayerStack, pixels: &Pixels) -> Vec<u8> {
    let mut out = vec![0; TILE_PIXELS * 8];
    for x in 0..2 {
        let coord = TileCoord { x, y: 0 };
        let nodes = stack.visible_nodes(None);
        for i in 0..TILE_PIXELS {
            let get = |layer: LayerId| -> [f32; 4] {
                pixels.get(&TileId { layer, coord }).map_or([0.0; 4], |p| {
                    std::array::from_fn(|c| p[i * 4 + c] as f32 / 255.0)
                })
            };
            let [r, g, b] = stack.background.color;
            let flat = Flat { stack, get: &get };
            let result = flat.over([r, g, b, 1.0], &nodes);
            let at = (i / 256 * 512 + x as usize * 256 + i % 256) * 4;
            for c in 0..4 {
                out[at + c] = (result[c] * 255.0).round() as u8;
            }
        }
    }
    out
}

/// The display fades the outermost pixels, which is not what is being tested here.
fn inside(pixels: &[u8]) -> impl Iterator<Item = &u8> {
    let (width, height) = (SIZE.width as usize, SIZE.height as usize);
    pixels.iter().enumerate().filter_map(move |(i, value)| {
        let (x, y) = (i / 4 % width, i / 4 / width);
        let inside = (1..width - 1).contains(&x) && (1..height - 1).contains(&y);
        inside.then_some(value)
    })
}

/// Dividing blend modes blow up the smallest differences, so a few pixels may be off.
fn assert_matches(got: &[u8], expected: &[u8], what: &str) {
    let off = inside(got)
        .zip(inside(expected))
        .filter(|(a, b)| a.abs_diff(**b) > 1);
    let share = off.count() as f32 / got.len() as f32;
    let worst = worst(got, expected);
    assert!(
        share < 0.002,
        "{what}: {:.2}% off, by up to {worst}",
        share * 100.0
    );
}

fn line(from: Vec2, to: Vec2) -> Vec<Dab> {
    let mut brush = Brush::presets().remove(0);
    brush.size = 60.0;
    let mut dabs = Vec::new();
    let mut stroke = Stroke::new(brush, 1);
    for i in 0..=8 {
        let point = StrokePoint {
            pos: from.lerp(to, i as f32 / 8.0),
            pressure: 1.0,
            tilt: 0.0,
            azimuth: 0.0,
            time: i as f64 * 0.01,
            speed: 0.0,
        };
        stroke.push(point, &mut dabs);
    }
    stroke.finish(&mut dabs);
    dabs
}

fn across() -> Vec<Dab> {
    line(Vec2::new(40.0, 60.0), Vec2::new(470.0, 200.0))
}

fn draw(r: &mut Renderer, paint: Paint, dabs: &[Dab]) {
    r.canvas.begin_stroke(&r.gpu, paint);
    r.canvas.add_dabs(dabs);
    r.canvas.end_stroke(&r.gpu);
}

#[test]
fn every_blend_mode_matches_the_reference() {
    let mut r = renderer(64);
    let mut random = Random(1);
    let mut pixels = Pixels::new();
    let below = r.canvas.layers().active().id;
    let above = r.canvas.add_layer(&r.gpu).unwrap();
    for id in [below, above] {
        for x in 0..2 {
            fill(&mut r, id, x, random.tile(), &mut pixels);
        }
    }
    for blend in BlendMode::ALL {
        for (opacity, clip) in [(1.0, false), (0.6, false), (0.8, true)] {
            r.canvas.edit_layers(&r.gpu, |s| {
                let layer = s.get_mut(above).unwrap();
                (layer.blend, layer.opacity, layer.clip) = (blend, opacity, clip);
            });
            let expected = reference(r.canvas.layers(), &pixels);
            let what = format!("{blend:?}, opacity {opacity}, clip {clip}");
            assert_matches(&show(&mut r), &expected, &what);
        }
    }
}

#[test]
fn random_documents_match_the_reference() {
    for seed in 0..12 {
        let mut r = renderer(128);
        let pixels = random_document(&mut r, &mut Random(seed), 9);
        let expected = reference(r.canvas.layers(), &pixels);
        assert_matches(&show(&mut r), &expected, &format!("document {seed}"));
    }
}

#[test]
fn drawing_between_layers_looks_the_same_as_starting_over() {
    for seed in 20..32 {
        let mut r = renderer(200);
        let mut random = Random(seed);
        random_document(&mut r, &mut random, 9);
        let ids: Vec<_> = r.canvas.layers().layers().iter().map(|l| l.id).collect();
        for _ in 0..3 {
            let id = ids[random.next(9) as usize];
            r.canvas.select_layer(&r.gpu, id);
            let before = show(&mut r);
            r.canvas.begin_stroke(&r.gpu, INK);
            let mut live = Vec::new();
            for part in across().chunks(20) {
                r.canvas.add_dabs(part);
                r.canvas.flush_stroke(&r.gpu);
                live = show(&mut r);
            }
            r.canvas.end_stroke(&r.gpu);
            let fresh = show_from_scratch(&mut r);
            assert_matches(&live, &fresh, &format!("document {seed}, {id:?}"));
            r.canvas.commit_edit();
            r.canvas.undo(&r.gpu);
            r.canvas.undo(&r.gpu);
            assert_matches(&show(&mut r), &before, &format!("undo in {seed}"));
        }
    }
}

#[test]
fn every_layer_operation_can_be_undone() {
    let mut r = renderer(200);
    random_document(&mut r, &mut Random(5), 5);
    let id = |r: &Renderer, i: usize| r.canvas.layers().layers()[i].id;
    // Makes merging possible.
    let ids: Vec<_> = (0..5).map(|i| id(&r, i)).collect();
    r.canvas.edit_layers(&r.gpu, |s| {
        for id in ids {
            let layer = s.get_mut(id).unwrap();
            (layer.visible, layer.clip) = (true, false);
        }
    });
    r.canvas.commit_edit();

    let mut states = vec![(r.canvas.layers().clone(), show(&mut r))];
    let steps = r.canvas.memory_use().undo_steps;
    let operations: [&dyn Fn(&mut Renderer); 9] = [
        &|r| draw(r, INK, &across()),
        &|r| assert!(r.canvas.add_layer(&r.gpu).is_some()),
        &|r| draw(r, INK, &across()),
        &|r| assert!(r.canvas.duplicate_layer(&r.gpu, id(r, 1)).is_some()),
        &|r| draw(r, INK, &across()),
        &|r| assert!(r.canvas.remove_layer(&r.gpu, id(r, 0))),
        &|r| assert!(r.canvas.merge_down(&r.gpu, id(r, 2)).unwrap()),
        &|r| assert!(r.canvas.clear_layer(&r.gpu, id(r, 1))),
        &|r| {
            // As if dragging a slider and then a layer.
            let id = id(r, 0);
            for opacity in [0.9, 0.5, 0.3] {
                r.canvas
                    .edit_layers(&r.gpu, |s| s.get_mut(id).unwrap().opacity = opacity);
            }
            r.canvas.edit_layers(&r.gpu, |s| {
                s.move_to(
                    id,
                    Spot {
                        parent: None,
                        at: 4,
                    },
                )
            });
            r.canvas.commit_edit();
        },
    ];
    for operation in operations {
        operation(&mut r);
        states.push((r.canvas.layers().clone(), show(&mut r)));
    }
    let used = r.canvas.memory_use();
    assert_eq!(used.undo_steps, steps + 9);
    for (stack, pixels) in states.iter().rev().skip(1) {
        assert!(r.canvas.undo(&r.gpu));
        assert_eq!(r.canvas.layers(), stack);
        assert!(worst(&show(&mut r), pixels) <= 1);
    }
    for (stack, pixels) in &states[1..] {
        assert!(r.canvas.redo(&r.gpu));
        assert!(r.canvas.layers().same_content(stack));
        assert!(worst(&show(&mut r), pixels) <= 1);
    }
    assert_eq!(r.canvas.memory_use(), used, "tiles were lost or leaked");
}

#[test]
fn merging_down_does_not_change_the_picture() {
    for seed in 40..52 {
        let mut r = renderer(200);
        random_document(&mut r, &mut Random(seed), 2);
        let ids: Vec<_> = r.canvas.layers().layers().iter().map(|l| l.id).collect();
        r.canvas.edit_layers(&r.gpu, |s| {
            for &id in &ids {
                s.get_mut(id).unwrap().visible = true;
            }
            // What the lower one blends with is no longer known after merging.
            s.get_mut(ids[0]).unwrap().blend = BlendMode::Normal;
            s.get_mut(ids[0]).unwrap().clip = false;
            // Other modes would have mixed with the background as well.
            s.get_mut(ids[1]).unwrap().blend = BlendMode::Normal;
        });
        let before = show(&mut r);
        assert!(r.canvas.merge_down(&r.gpu, ids[1]).unwrap());
        assert_eq!(r.canvas.layers().layers().len(), 1);
        assert_matches(&show(&mut r), &before, &format!("merge {seed}"));
    }
}

/// Whatever [`LayerStack::can_merge_down`] allows must not show.
#[test]
fn merging_among_clipped_layers_does_not_change_the_picture() {
    let mut merged = 0;
    for seed in 60..120 {
        let mut r = renderer(200);
        let mut random = Random(seed);
        random_document(&mut r, &mut random, 4);
        let ids: Vec<_> = r.canvas.layers().layers().iter().map(|l| l.id).collect();
        r.canvas.edit_layers(&r.gpu, |s| {
            for &id in &ids {
                let layer = s.get_mut(id).unwrap();
                (layer.visible, layer.blend) = (true, BlendMode::Normal);
                layer.clip = random.next(2) == 0;
            }
        });
        for &id in ids.iter().filter(|_| seed >= 90) {
            if random.next(2) == 0 {
                r.canvas.add_mask(&r.gpu, id).unwrap();
                let mask = r.canvas.layers().painted_id().unwrap();
                let x = random.next(2);
                fill(&mut r, mask, x, random.tile(), &mut Pixels::new());
            }
        }
        let before = show(&mut r);
        for &id in &ids {
            if r.canvas.merge_down(&r.gpu, id).unwrap() {
                merged += 1;
                assert_matches(&show(&mut r), &before, &format!("merge {id:?} in {seed}"));
            }
        }
    }
    assert!(merged > 30, "only {merged} merges were possible");
}

#[test]
fn locked_alpha_recolours_without_spilling() {
    let mut r = renderer(64);
    let id = r.canvas.layers().active().id;
    let solid = Paint {
        opacity: 1.0,
        ..INK
    };
    draw(&mut r, solid.clone(), &across());
    r.canvas.edit_layers(&r.gpu, |s| {
        s.background.visible = false;
        s.get_mut(id).unwrap().lock_alpha = true;
    });
    let before = show(&mut r);
    let red = Paint {
        color: [1.0, 0.0, 0.0],
        ..solid
    };
    let down = line(Vec2::new(250.0, 0.0), Vec2::new(250.0, 255.0));
    draw(&mut r, red.clone(), &down);
    let after = show(&mut r);
    let changed = |i: usize| before[i * 4..][..4] != after[i * 4..][..4];
    let was_paint = |i: usize| before[i * 4] < before[i * 4 + 2];
    assert!((0..TILE_PIXELS * 2).filter(|&i| changed(i)).count() > 1000);
    assert!((0..TILE_PIXELS * 2).all(|i| !changed(i) || was_paint(i)));

    draw(&mut r, Paint { erase: true, ..red }, &across());
    assert_eq!(show(&mut r), after, "an eraser has nothing to do here");
}

#[test]
fn duplicates_share_memory_until_painted_on() {
    let mut r = renderer(64);
    draw(&mut r, INK, &across());
    let original = r.canvas.layers().active().id;
    let used = r.canvas.memory_use().gpu_tiles;
    let copy = r.canvas.duplicate_layer(&r.gpu, original).unwrap();
    assert_eq!(r.canvas.memory_use().gpu_tiles, used);
    // Overwriting a shared tile must leave the other layer alone.
    let coord = TileCoord { x: 0, y: 0 };
    let id = TileId { layer: copy, coord };
    r.canvas
        .write_tile(&r.gpu, id, &[0; TILE_PIXELS * 4])
        .unwrap();
    r.canvas.remove_layer(&r.gpu, copy);
    let left = show(&mut r);
    let mut plain = renderer(64);
    draw(&mut plain, INK, &across());
    assert_eq!(worst(&left, &show(&mut plain)), 0);
}

#[test]
fn a_tight_budget_gives_up_hidden_views_before_paint() {
    // Two layers of two tiles, one flattened tile to spare, and nothing else.
    let mut r = renderer(5);
    let mut pixels = Pixels::new();
    let mut random = Random(9);
    let below = r.canvas.layers().active().id;
    let above = r.canvas.add_layer(&r.gpu).unwrap();
    for id in [below, above] {
        for x in 0..2 {
            fill(&mut r, id, x, random.tile(), &mut pixels);
        }
    }
    let expected = reference(r.canvas.layers(), &pixels);
    for x in [0, 1, 0] {
        let view = ViewTransform {
            pan: Vec2::new(x as f32 * -256.0, 0.0),
            zoom: 1.0,
            rotation: 0.0,
            mirrored: false,
        };
        let got = r.render_to_pixels((256, 256), &view, false);
        for y in 1..255 {
            let from = (y * 512 + x * 256 + 1) * 4;
            let row = &got[y * 1024 + 4..][..1016];
            assert!(worst(row, &expected[from..][..1016]) <= 1, "tile {x}");
        }
    }
}

/// Three full layers, the topmost cleared and its undo data pushed out of the GPU.
fn cleared_on_a_tight_budget(random: &mut Random) -> (Renderer, LayerId, Pixels) {
    let mut r = renderer(7);
    let mut pixels = Pixels::new();
    for _ in 0..2 {
        r.canvas.add_layer(&r.gpu).unwrap();
    }
    let ids: Vec<_> = r.canvas.layers().layers().iter().map(|l| l.id).collect();
    for &id in &ids {
        for x in 0..2 {
            fill(&mut r, id, x, random.tile(), &mut pixels);
        }
    }
    r.canvas.clear_layer(&r.gpu, ids[2]);
    show(&mut r);
    assert!(r.canvas.memory_use().undo_ram_bytes > 0);
    (r, ids[2], pixels)
}

/// Exact colours do not matter to these tests, but missing tiles do.
fn assert_flat(r: &mut Renderer, pixels: &Pixels) {
    let expected = reference(r.canvas.layers(), pixels);
    let got = r.canvas.flat_pixels(&r.gpu).unwrap();
    assert_matches(&got, &expected, "the exported picture");
}

#[test]
fn undo_takes_memory_from_the_view() {
    let (mut r, _, pixels) = cleared_on_a_tight_budget(&mut Random(3));
    assert!(r.canvas.undo(&r.gpu));
    // There is room for flattening a single tile now, which has to do.
    assert_flat(&mut r, &pixels);
}

#[test]
fn undo_without_memory_changes_nothing() {
    let mut random = Random(4);
    let (mut r, top, mut pixels) = cleared_on_a_tight_budget(&mut random);
    let steps = r.canvas.memory_use().undo_steps;
    for x in 0..2 {
        fill(&mut r, top, x, random.tile(), &mut pixels);
    }
    // While saving, what is undone cannot make room for what comes back.
    let snapshot = r.canvas.snapshot(&r.gpu);
    let revision = r.canvas.revision();
    assert!(!r.canvas.undo(&r.gpu));
    assert!(r.canvas.take_ran_out(), "the user has to hear about it");
    assert_eq!(r.canvas.revision(), revision);
    assert_eq!(r.canvas.memory_use().undo_steps, steps);
    r.canvas.drop_snapshot(snapshot);
    assert_flat(&mut r, &pixels);
    // Once there is room, the step is still there.
    r.canvas.remove_layer(&r.gpu, top);
    assert!(r.canvas.undo(&r.gpu));
}

#[test]
fn exporting_without_memory_is_an_error() {
    let mut r = renderer(4);
    let mut random = Random(5);
    r.canvas.add_layer(&r.gpu).unwrap();
    let ids: Vec<_> = r.canvas.layers().layers().iter().map(|l| l.id).collect();
    for id in ids {
        for x in 0..2 {
            fill(&mut r, id, x, random.tile(), &mut Pixels::new());
        }
    }
    assert!(r.canvas.flat_pixels(&r.gpu).is_err());
}

fn nested_document(r: &mut Renderer, seed: u32) -> Pixels {
    let mut random = Random(seed);
    let mut pixels = random_document(r, &mut random, 9);
    group_at_random(r, &mut random, &mut pixels);
    pixels
}

#[test]
fn folders_and_masks_match_the_reference() {
    let (mut through, mut deep) = (0, 0);
    for seed in 100..130 {
        let mut r = renderer(160);
        let pixels = nested_document(&mut r, seed);
        let stack = r.canvas.layers().clone();
        let layers = stack.layers().iter().enumerate();
        through += layers
            .filter(|(i, l)| stack.is_through(*i) && l.opacity < 1.0)
            .count();
        deep += (stack.layers().iter())
            .filter(|l| stack.ancestors(l.id).count() > 1)
            .count();
        let expected = reference(&stack, &pixels);
        assert_matches(&show(&mut r), &expected, &format!("document {seed}"));
        let flat = r.canvas.flat_pixels(&r.gpu).unwrap();
        assert_matches(&flat, &expected, &format!("exported {seed}"));
    }
    assert!(through > 5 && deep > 5, "{through} {deep}");
}

#[test]
fn drawing_inside_of_folders_looks_the_same_as_starting_over() {
    for seed in 130..150 {
        let mut r = renderer(260);
        nested_document(&mut r, seed);
        let mut random = Random(seed);
        let layers = r.canvas.layers().layers().to_vec();
        for _ in 0..3 {
            let layer = &layers[random.next(layers.len() as u32) as usize];
            r.canvas.select_layer(&r.gpu, layer.id);
            if layer.is_folder() || random.next(2) == 0 {
                r.canvas.select_mask(&r.gpu, layer.id);
            }
            let before = show(&mut r);
            let steps = r.canvas.memory_use().undo_steps;
            r.canvas.begin_stroke(&r.gpu, INK);
            let mut live = Vec::new();
            for part in across().chunks(20) {
                r.canvas.add_dabs(part);
                r.canvas.flush_stroke(&r.gpu);
                live = show(&mut r);
            }
            r.canvas.end_stroke(&r.gpu);
            let painted = r.canvas.memory_use().undo_steps > steps;
            let fresh = show_from_scratch(&mut r);
            let what = format!("document {seed}, {:?}", layer.id);
            assert_matches(&live, &fresh, &what);
            r.canvas.commit_edit();
            r.canvas.undo(&r.gpu);
            if painted {
                r.canvas.undo(&r.gpu);
            }
            assert_matches(&show(&mut r), &before, &format!("undo in {seed}"));
        }
    }
}

#[test]
fn moving_a_folder_shows_the_same_as_starting_over() {
    let mut moved = 0;
    for seed in 150..165 {
        let mut r = renderer(400);
        nested_document(&mut r, seed);
        let folders: Vec<_> = (r.canvas.layers().layers().iter())
            .filter(|l| l.is_folder())
            .map(|l| l.id)
            .collect();
        for id in folders {
            r.canvas.select_layer(&r.gpu, id);
            let before = show(&mut r);
            let steps = r.canvas.memory_use().undo_steps;
            if r.canvas.begin_move(&r.gpu).is_err() {
                continue;
            }
            moved += 1;
            let mut live = Vec::new();
            for x in [30.0, 80.0] {
                let change = glam::Affine2::from_translation(Vec2::new(x, 16.0));
                r.canvas.set_move(change);
                r.canvas.flush_move(&r.gpu);
                live = show(&mut r);
            }
            r.canvas.end_move(&r.gpu, true);
            assert_eq!(r.canvas.memory_use().undo_steps, steps + 1);
            let fresh = show_from_scratch(&mut r);
            assert_matches(&live, &fresh, &format!("{id:?} in {seed}"));
            r.canvas.commit_edit();
            assert!(r.canvas.undo(&r.gpu) && r.canvas.undo(&r.gpu));
            assert_matches(&show(&mut r), &before, &format!("undo in {seed}"));
        }
    }
    assert!(moved > 20, "{moved}");
}

/// A folder that does not change what its layers look like can come and go.
#[test]
fn merging_a_folder_does_not_change_the_picture() {
    let mut merged = 0;
    for seed in 170..190 {
        let mut r = renderer(300);
        nested_document(&mut r, seed);
        r.canvas.edit_layers(&r.gpu, |s| {
            let layers: Vec<_> = s.layers().iter().map(|l| (l.id, l.parent)).collect();
            for (id, parent) in layers {
                if parent.is_some() {
                    // Other modes mix with what is below the folder as well.
                    s.get_mut(id).unwrap().blend = BlendMode::Normal;
                }
            }
        });
        r.canvas.commit_edit();
        let before = show(&mut r);
        let folders: Vec<_> = (r.canvas.layers().layers().iter())
            .filter(|l| l.is_folder())
            .map(|l| l.id)
            .collect();
        for id in folders {
            let count = r.canvas.layers().layers().len();
            if r.canvas.layers().get(id).is_none() || !r.canvas.merge_down(&r.gpu, id).unwrap() {
                continue;
            }
            merged += 1;
            assert!(r.canvas.layers().layers().len() <= count);
            assert!(!r.canvas.layers().get(id).unwrap().is_folder());
            assert_matches(&show(&mut r), &before, &format!("{id:?} in {seed}"));
            let after = r.canvas.layers().clone();
            assert!(r.canvas.undo(&r.gpu));
            assert_matches(&show(&mut r), &before, "undo");
            assert!(r.canvas.redo(&r.gpu));
            assert_eq!(r.canvas.layers(), &after);
        }
    }
    assert!(merged > 20, "{merged}");
}

#[test]
fn masks_hide_with_black_and_show_with_white() {
    let mut r = renderer(64);
    let mut pixels = Pixels::new();
    let layer = r.canvas.layers().active().id;
    let red = [255, 0, 0, 255].repeat(TILE_PIXELS);
    for x in 0..2 {
        fill(&mut r, layer, x, red.clone(), &mut pixels);
    }
    r.canvas
        .edit_layers(&r.gpu, |s| s.background.color = [0.0; 3]);
    r.canvas.commit_edit();
    let red_at = |r: &mut Renderer| show(r)[(100 * 512 + 100) * 4];
    let paint = |gray: f32| Paint {
        color: [gray; 3],
        opacity: 1.0,
        ..INK
    };
    let all = || Selection::all(SIZE);
    assert!(r.canvas.add_mask(&r.gpu, layer).unwrap());
    assert!(!r.canvas.add_mask(&r.gpu, layer).unwrap());
    assert_eq!(red_at(&mut r), 255, "a new mask hides nothing");
    for (gray, red) in [(0.0, 0), (0.6, 153), (1.0, 255), (0.2, 51)] {
        r.canvas.fill(&r.gpu, &paint(gray), all()).unwrap();
        assert!(red_at(&mut r).abs_diff(red) <= 1, "{gray}");
    }
    assert!(r.canvas.invert_mask(&r.gpu, layer).unwrap());
    assert!(red_at(&mut r).abs_diff(204) <= 1);
    // A colour counts as much as it is bright.
    let green = Paint {
        color: [0.0, 1.0, 0.0],
        ..paint(0.0)
    };
    r.canvas.fill(&r.gpu, &green, all()).unwrap();
    assert!(red_at(&mut r).abs_diff(150) <= 1);
    r.canvas.edit_layers(&r.gpu, |s| {
        s.get_mut(layer).unwrap().mask.as_mut().unwrap().on = false;
    });
    r.canvas.commit_edit();
    assert_eq!(red_at(&mut r), 255);
    r.canvas.undo(&r.gpu);
    let before = show(&mut r);
    assert!(r.canvas.apply_mask(&r.gpu, layer).unwrap());
    assert_eq!(r.canvas.layers().active().mask, None);
    assert_matches(&show(&mut r), &before, "applied");
    assert_eq!(r.canvas.tile_count(), 2);
    r.canvas.undo(&r.gpu);
    // Erasing all of it lets everything show, and so does deleting it.
    assert!(r.canvas.select_mask(&r.gpu, layer));
    assert!(r.canvas.clear_layer(&r.gpu, layer));
    assert_eq!(red_at(&mut r), 255);
    r.canvas.undo(&r.gpu);
    assert!(r.canvas.remove_mask(&r.gpu, layer));
    assert_eq!((red_at(&mut r), r.canvas.tile_count()), (255, 2));
    r.canvas.undo(&r.gpu);
    assert!(red_at(&mut r).abs_diff(150) <= 1);
}

#[test]
fn a_mask_can_start_with_what_is_selected() {
    let mut r = renderer(64);
    let layer = r.canvas.layers().active().id;
    let mut pixels = Pixels::new();
    for x in 0..2 {
        fill(
            &mut r,
            layer,
            x,
            [255, 0, 0, 255].repeat(TILE_PIXELS),
            &mut pixels,
        );
    }
    let some = Selection::rectangle(SIZE, Vec2::new(20.0, 30.0), Vec2::new(120.0, 90.0));
    r.canvas.select(&r.gpu, some);
    r.canvas.add_mask(&r.gpu, layer).unwrap();
    let selected = |x: usize, y: usize| (20..120).contains(&x) && (30..90).contains(&y);
    let red = |seen: &[u8], x: usize, y: usize| seen[(y * 512 + x) * 4 + 1] == 0;
    r.canvas.select(&r.gpu, None);
    let seen = show(&mut r);
    let inverted = r.canvas.invert_mask(&r.gpu, layer).unwrap();
    let opposite = show(&mut r);
    assert!(inverted);
    for (x, y) in (1..255).flat_map(|y| (1..511).map(move |x| (x, y))) {
        assert_eq!(red(&seen, x, y), selected(x, y), "{x} {y}");
        assert_eq!(red(&opposite, x, y), !selected(x, y), "{x} {y}");
    }
}

/// With hardly any memory, things may be refused, but never lost.
#[test]
fn folders_and_masks_on_a_tight_budget() {
    let mut refused = 0;
    for tiles in 7..30 {
        let mut r = renderer(tiles);
        let mut pixels = Pixels::new();
        let mut random = Random(tiles);
        while r.canvas.layers().layers().len() < 3 {
            r.canvas.add_layer(&r.gpu).unwrap();
        }
        let ids: Vec<_> = r.canvas.layers().layers().iter().map(|l| l.id).collect();
        for &id in &ids {
            for x in 0..2 {
                fill(&mut r, id, x, random.tile(), &mut pixels);
            }
        }
        let folder = r.canvas.add_folder(&r.gpu).unwrap();
        for &id in &ids[1..] {
            let at = r.canvas.layers().index_of(folder).unwrap();
            let parent = Some(folder);
            assert!(r.canvas.move_layer(&r.gpu, id, Spot { parent, at }));
        }
        let some = Selection::rectangle(SIZE, Vec2::new(20.0, 30.0), Vec2::new(300.0, 90.0));
        r.canvas.select(&r.gpu, some);
        let whole = |r: &mut Renderer| {
            let mut snapshot = r.canvas.snapshot(&r.gpu);
            let mut tiles = Vec::new();
            while snapshot.tiles_left() > 0 {
                tiles.extend(r.canvas.read_snapshot(&r.gpu, &mut snapshot, true));
            }
            tiles.sort_unstable();
            tiles
        };
        let operations: [&dyn Fn(&mut Renderer) -> bool; 5] = [
            &|r| r.canvas.add_mask(&r.gpu, folder).is_ok(),
            &|r| r.canvas.invert_mask(&r.gpu, folder).is_ok(),
            &|r| r.canvas.add_mask(&r.gpu, ids[1]).is_ok(),
            &|r| r.canvas.apply_mask(&r.gpu, ids[1]).is_ok(),
            &|r| r.canvas.merge_down(&r.gpu, folder).is_ok(),
        ];
        // Somebody else needs memory at the same time.
        let held = r.canvas.snapshot(&r.gpu);
        for (i, operation) in operations.iter().enumerate() {
            let before = (r.canvas.layers().clone(), whole(&mut r));
            let steps = r.canvas.memory_use().undo_steps;
            if operation(&mut r) {
                let after = whole(&mut r);
                if r.canvas.memory_use().undo_steps > steps && r.canvas.undo(&r.gpu) {
                    assert!(r.canvas.layers().same_content(&before.0));
                    assert!(whole(&mut r) == before.1, "{i} with {tiles}");
                    if r.canvas.redo(&r.gpu) {
                        assert!(whole(&mut r) == after, "{i} again with {tiles}");
                    }
                }
            } else {
                refused += 1;
                assert_eq!(r.canvas.layers(), &before.0);
                assert!(whole(&mut r) == before.1, "{i} with {tiles}");
            }
        }
        r.canvas.drop_snapshot(held);
    }
    assert!(refused > 0);
}

/// While a folder is moved, its layers come to tiles where they were not before. That can change
/// how the folder around it is flattened, but not what is kept of the layers below.
#[test]
fn moving_into_other_tiles_keeps_what_is_below() {
    for through in [false, true] {
        let mut r = renderer(200);
        let (mut random, mut pixels) = (Random(7), Pixels::new());
        let first = r.canvas.layers().active().id;
        let second = r.canvas.add_layer(&r.gpu).unwrap();
        let outer = r.canvas.add_folder(&r.gpu).unwrap();
        let beside = r.canvas.add_layer(&r.gpu).unwrap();
        let inner = r.canvas.add_folder(&r.gpu).unwrap();
        let normal = r.canvas.add_layer(&r.gpu).unwrap();
        let multiplied = r.canvas.add_layer(&r.gpu).unwrap();
        r.canvas.edit_layers(&r.gpu, |s| {
            let layer = s.get_mut(outer).unwrap();
            layer.kind = LayerKind::Folder {
                open: true,
                through,
            };
            layer.opacity = if through { 0.6 } else { 1.0 };
            s.get_mut(multiplied).unwrap().blend = BlendMode::Multiply;
        });
        r.canvas.commit_edit();
        for id in [first, second, beside, normal] {
            for x in 0..2 {
                fill(&mut r, id, x, random.tile(), &mut pixels);
            }
        }
        fill(&mut r, multiplied, 0, random.tile(), &mut pixels);

        r.canvas.select_layer(&r.gpu, inner);
        // Within the first tile, into the second one, and back.
        let steps = [-9.0, 60.0, -30.0];
        for count in 1..=steps.len() {
            r.canvas.begin_move(&r.gpu).unwrap();
            let mut live = Vec::new();
            for &x in &steps[..count] {
                let change = glam::Affine2::from_translation(Vec2::new(x, 0.0));
                r.canvas.set_move(change);
                r.canvas.flush_move(&r.gpu);
                live = show(&mut r);
            }
            r.canvas.end_move(&r.gpu, true);
            let fresh = show_from_scratch(&mut r);
            assert_matches(&live, &fresh, &format!("{count} steps, {through}"));
            r.canvas.commit_edit();
            assert!(r.canvas.undo(&r.gpu) && r.canvas.undo(&r.gpu));
        }
    }
}

/// Both the paint and its mask get soft edges when they are turned or shrunk. Together those
/// would let a thin line of what is hidden shine through.
#[test]
fn hidden_paint_stays_hidden_at_the_edges_when_moved() {
    for (scale, angle) in [(1.0, 0.0), (0.7, 0.3), (0.2, 0.0), (1.6, 2.0)] {
        let mut r = renderer(64);
        let mut pixels = Pixels::new();
        let layer = r.canvas.layers().active().id;
        for x in 0..2 {
            let red = [255, 0, 0, 255].repeat(TILE_PIXELS);
            fill(&mut r, layer, x, red, &mut pixels);
        }
        r.canvas.add_mask(&r.gpu, layer).unwrap();
        r.canvas.invert_mask(&r.gpu, layer).unwrap();
        r.canvas.begin_move(&r.gpu).unwrap();
        let middle = Vec2::new(256.0, 128.0);
        r.canvas.set_move(
            glam::Affine2::from_translation(middle + 0.4)
                * glam::Affine2::from_scale_angle_translation(
                    Vec2::splat(scale),
                    angle,
                    Vec2::ZERO,
                )
                * glam::Affine2::from_translation(-middle),
        );
        r.canvas.end_move(&r.gpu, true);
        let seen = show(&mut r);
        // The edge of the canvas is grey.
        let red = seen.chunks(4).map(|p| p[0].abs_diff(p[1])).max().unwrap();
        assert!(red <= 1, "{red} at {scale}, {angle}");
    }
}

/// Some of a folder, or a mask without its paint, would be worse than nothing.
#[test]
fn moving_without_memory_puts_everything_back() {
    let mut put_back = 0;
    for tiles in 6..24 {
        let mut r = renderer(tiles);
        let mut pixels = Pixels::new();
        let mut random = Random(tiles);
        let folder = r.canvas.add_folder(&r.gpu).unwrap();
        for _ in 0..3 {
            r.canvas.select_layer(&r.gpu, folder);
            let id = r.canvas.add_layer(&r.gpu).unwrap();
            fill(&mut r, id, 0, random.tile(), &mut pixels);
        }
        r.canvas.select_layer(&r.gpu, folder);
        let steps = r.canvas.memory_use().undo_steps;
        r.canvas.begin_move(&r.gpu).unwrap();
        let change = glam::Affine2::from_translation(Vec2::new(100.0, 0.0));
        r.canvas.set_move(change);
        r.canvas.end_move(&r.gpu, true);
        if r.canvas.memory_use().undo_steps == steps {
            put_back += 1;
            assert!(r.canvas.take_ran_out());
            assert_eq!(r.canvas.tile_count(), 3);
        } else {
            assert_eq!(r.canvas.tile_count(), 6, "{tiles}");
        }
    }
    assert!((1..18).contains(&put_back), "{put_back}");
}

#[test]
fn hidden_paint_stays_hidden_when_the_canvas_is_resized() {
    for (width, height) in [(300, 150), (77, 200), (700, 350), (513, 255)] {
        let mut r = renderer(64);
        let mut pixels = Pixels::new();
        let layer = r.canvas.layers().active().id;
        for x in 0..2 {
            let red = [255, 0, 0, 255].repeat(TILE_PIXELS);
            fill(&mut r, layer, x, red, &mut pixels);
        }
        r.canvas.add_mask(&r.gpu, layer).unwrap();
        r.canvas.invert_mask(&r.gpu, layer).unwrap();
        let size = CanvasSize::new(width, height);
        r.canvas.resize(&r.gpu, size).unwrap();
        let seen = r.canvas.flat_pixels(&r.gpu).unwrap();
        let red = seen.chunks(4).map(|p| p[0].abs_diff(p[1])).max().unwrap();
        assert!(red <= 1, "{red} at {size:?}");
    }
}

/// Pixels that are not nearly the same, except at the edge of the canvas.
fn differing(a: &[u8], b: &[u8], by: u8) -> usize {
    let (w, h) = (SIZE.width as usize, SIZE.height as usize);
    let inside = |i: usize| (1..w - 1).contains(&(i % w)) && (1..h - 1).contains(&(i / w));
    let pixels = a.chunks(4).zip(b.chunks(4)).enumerate();
    let off = |a: &[u8], b: &[u8]| a.iter().zip(b).any(|(a, b)| a.abs_diff(*b) > by);
    pixels.filter(|(i, (a, b))| inside(*i) && off(a, b)).count()
}

/// In perspective, bent, and folded over itself. The last ones are much smaller than before.
fn distortions(whole: Vec2) -> Vec<Distortion> {
    let quad = |corners: [(f32, f32); 4]| {
        Distortion::new(corners.map(|(x, y)| Vec2::new(x, y) * whole)).unwrap()
    };
    let deep = quad([(0.3, 0.1), (0.6, 0.2), (1.0, 0.95), (0.05, 0.9)]);
    let mut bent = quad([(0.1, 0.1), (0.9, 0.1), (0.9, 0.9), (0.1, 0.9)]);
    bent.pull(5, whole * Vec2::new(0.08, 0.06));
    bent.pull(15, whole * Vec2::new(-0.1, 0.09));
    let mut folded = bent;
    folded.pull(7, whole * Vec2::new(-0.7, 0.1));
    let small = quad([(0.4, 0.4), (0.5, 0.42), (0.52, 0.5), (0.41, 0.55)]);
    vec![deep, bent, folded, small]
}

#[test]
fn hidden_paint_stays_hidden_when_distorted() {
    for (i, change) in distortions(SIZE_F).into_iter().enumerate() {
        let mut r = renderer(64);
        let mut pixels = Pixels::new();
        let layer = r.canvas.layers().active().id;
        for x in 0..2 {
            let red = [255, 0, 0, 255].repeat(TILE_PIXELS);
            fill(&mut r, layer, x, red, &mut pixels);
        }
        r.canvas.add_mask(&r.gpu, layer).unwrap();
        r.canvas.invert_mask(&r.gpu, layer).unwrap();
        r.canvas.begin_move(&r.gpu).unwrap();
        r.canvas.set_move(Change::Distorted(change));
        r.canvas.end_move(&r.gpu, true);
        assert!(r.canvas.tile_count() > 1, "{i}: something was put down");
        let seen = show(&mut r);
        let red = seen.chunks(4).map(|p| p[0].abs_diff(p[1])).max().unwrap();
        assert!(red <= 1, "{red} at {i}");
    }
}

/// Whether paint is masked before it is distorted or while it is, looks the same. The mask ends
/// in the middle of the paint, and there is more of it where there is no paint.
#[test]
fn masks_are_distorted_with_their_paint() {
    for (i, change) in distortions(Vec2::new(300.0, 200.0)).into_iter().enumerate() {
        let draw = |masked_first: bool| {
            let mut r = renderer(96);
            let mut pixels = Pixels::new();
            let layer = r.canvas.layers().active().id;
            for x in 0..2 {
                let color = |p: usize| {
                    let (x, y) = ((p % 256) as u32 + x * 256, (p / 256) as u32);
                    match (60..360).contains(&x) && (30..230).contains(&y) {
                        // So that the paint is as large as before.
                        true if masked_first && x > 296 => [1, 0, 0, 1],
                        true => [255, 0, 0, 255],
                        false => [0; 4],
                    }
                };
                let rgba = (0..TILE_PIXELS).flat_map(color).collect();
                fill(&mut r, layer, x, rgba, &mut pixels);
            }
            if !masked_first {
                r.canvas.add_mask(&r.gpu, layer).unwrap();
                let mask = r.canvas.layers().get(layer).unwrap().mask.unwrap().id;
                let black = |p: usize| if p % 256 > 40 { [0, 0, 0, 255] } else { [0; 4] };
                let rgba = (0..TILE_PIXELS).flat_map(black).collect();
                fill(&mut r, mask, 1, rgba, &mut pixels);
            }
            let [lo, hi] = r.canvas.begin_move(&r.gpu).unwrap();
            assert_eq!((lo, hi), (Vec2::new(60.0, 30.0), Vec2::new(360.0, 230.0)));
            r.canvas.set_move(Change::Distorted(change));
            r.canvas.end_move(&r.gpu, true);
            show(&mut r)
        };
        let (seen, wanted) = (draw(false), draw(true));
        let wrong = differing(&seen, &wanted, 24);
        if i == 2 {
            // In a fold only one of the two parts can have a mask, but it never shows more.
            let red = |p: &[u8]| p[0].saturating_sub(p[1]);
            let more = seen.chunks(4).zip(wanted.chunks(4));
            let more = more
                .filter(|(a, b)| red(a) > red(b).saturating_add(24))
                .count();
            assert!(more <= 150, "{more} pixels");
        } else {
            assert!(wrong <= 150, "{wrong} pixels at {i}");
        }
    }
}

/// Each layer only fills some of the box around the folder.
#[test]
fn folders_are_distorted_as_one() {
    let blob = |lo: (u32, u32), hi: (u32, u32), color: [u8; 4]| {
        move |x: u32, y: u32| {
            let inside = (lo.0..hi.0).contains(&x) && (lo.1..hi.1).contains(&y);
            if inside { color } else { [0; 4] }
        }
    };
    let below = blob((10, 20), (300, 120), [200, 30, 30, 255]);
    let above = blob((250, 90), (470, 240), [20, 160, 40, 255]);
    for (i, change) in distortions(SIZE_F).into_iter().enumerate() {
        let draw = |merged: bool| {
            let mut r = renderer(96);
            let mut pixels = Pixels::new();
            let folder = r.canvas.add_folder(&r.gpu).unwrap();
            for k in 0..2 {
                r.canvas.select_layer(&r.gpu, folder);
                let id = r.canvas.add_layer(&r.gpu).unwrap();
                for x in 0..2 {
                    let color = |p: usize| {
                        let (x, y) = ((p % 256) as u32 + x * 256, (p / 256) as u32);
                        if k == 0 { below(x, y) } else { above(x, y) }
                    };
                    let rgba = (0..TILE_PIXELS).flat_map(color).collect();
                    fill(&mut r, id, x, rgba, &mut pixels);
                }
            }
            r.canvas.select_layer(&r.gpu, folder);
            if merged {
                assert!(r.canvas.merge_down(&r.gpu, folder).unwrap());
            }
            r.canvas.begin_move(&r.gpu).unwrap();
            r.canvas.set_move(Change::Distorted(change));
            r.canvas.end_move(&r.gpu, true);
            show(&mut r)
        };
        let (seen, wanted) = (draw(false), draw(true));
        let wrong = differing(&seen, &wanted, 40);
        let most = if i == 2 { 2500 } else { 150 };
        assert!(wrong <= most, "{wrong} pixels at {i}");
    }
}

/// What is not selected stays in place, and so does the part of the mask that hides it, even
/// inside of the box around what is distorted.
#[test]
fn hidden_paint_beside_the_selection_stays_hidden() {
    let small = distortions(SIZE_F).pop().unwrap();
    let mut gentle = Distortion::new([
        Vec2::new(105.0, 33.0),
        Vec2::new(410.0, 35.0),
        Vec2::new(395.0, 225.0),
        Vec2::new(95.0, 215.0),
    ])
    .unwrap();
    let straight = gentle;
    gentle.pull(5, Vec2::new(10.0, -12.0));
    let moved = glam::Affine2::from_translation(Vec2::new(8.0, 5.0));
    for in_folder in [false, true] {
        for change in [
            moved.into(),
            Change::Distorted(straight),
            Change::Distorted(gentle),
            Change::Distorted(small),
        ] {
            let mut r = renderer(96);
            let mut pixels = Pixels::new();
            let folder = in_folder.then(|| r.canvas.add_folder(&r.gpu).unwrap());
            if in_folder {
                r.canvas.add_layer(&r.gpu).unwrap();
            }
            let layer = r.canvas.layers().active().id;
            for x in 0..2 {
                let red = [255, 0, 0, 255].repeat(TILE_PIXELS);
                fill(&mut r, layer, x, red, &mut pixels);
            }
            let masked = folder.unwrap_or(layer);
            r.canvas.add_mask(&r.gpu, masked).unwrap();
            r.canvas.invert_mask(&r.gpu, masked).unwrap();
            let corner = [(100.0, 30.0), (400.0, 30.0), (100.0, 220.0)].map(Vec2::from);
            r.canvas.select(&r.gpu, Selection::polygon(SIZE, &corner));
            r.canvas.begin_move(&r.gpu).unwrap();
            r.canvas.set_move(change);
            r.canvas.end_move(&r.gpu, true);
            let seen = show(&mut r);
            let red = seen.chunks(4).map(|p| p[0].saturating_sub(p[1])).max();
            // Pixels that are only half selected are only half hidden, and half gone.
            assert!(red.unwrap() <= 80, "{red:?} at {change:?}, {in_folder}");
        }
    }
}
