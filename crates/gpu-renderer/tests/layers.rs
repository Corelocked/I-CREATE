//! Layers, checked against the reference blending in core-engine.

use brush_engine::{Brush, Dab, Paint, Stroke, StrokePoint};
use core_engine::{BlendMode, CanvasSize, LayerId, LayerStack, TileCoord, TileId, ViewTransform};
use glam::Vec2;
use gpu_renderer::{GpuContext, Renderer, TileBudget, wgpu};
use std::collections::HashMap;

/// Two tiles, so that layers can have paint in one and not in the other.
const SIZE: CanvasSize = CanvasSize {
    width: 512,
    height: 256,
};
const TILE_PIXELS: usize = 256 * 256;
const INK: Paint = Paint {
    color: [0.2, 0.4, 0.8],
    opacity: 0.7,
    erase: false,
    tip: None,
    grain: None,
    sheet: None,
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

/// The same, computed pixel by pixel on the CPU.
fn reference(stack: &LayerStack, pixels: &Pixels) -> Vec<u8> {
    let mut out = vec![0; TILE_PIXELS * 8];
    for x in 0..2 {
        let coord = TileCoord { x, y: 0 };
        let get = |index: usize, i: usize| -> [f32; 4] {
            let layer = stack.layers()[index].id;
            pixels.get(&TileId { layer, coord }).map_or([0.0; 4], |p| {
                std::array::from_fn(|c| p[i * 4 + c] as f32 / 255.0)
            })
        };
        let groups = stack.visible_groups();
        for i in 0..TILE_PIXELS {
            let [r, g, b] = stack.background.color;
            let mut result = [r, g, b, 1.0];
            for group in &groups {
                let mut color = get(group.base, i);
                for &index in &group.clipped {
                    let layer = &stack.layers()[index];
                    let source = get(index, i);
                    color = layer.blend.composite(color, source, layer.opacity, true);
                }
                let base = &stack.layers()[group.base];
                result = base.blend.composite(result, color, base.opacity, false);
            }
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
            r.canvas.edit_layers(&r.gpu, |s| s.move_to(id, 3));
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
    for seed in 60..90 {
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
