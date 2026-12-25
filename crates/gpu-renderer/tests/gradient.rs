//! Filling a layer with a gradient.

use brush_engine::{Paint, Warp, WarpKind};
use core_engine::{
    CanvasSize, Gradient, GradientKind, GradientStop, LayerId, Selection, TILE_SIZE, TileCoord,
    TileId, ViewTransform, brightness,
};
use glam::{Vec2, vec2};
use gpu_renderer::{GpuContext, GradientError, Renderer, TileBudget, wgpu};
use std::collections::BTreeMap;

/// Not a whole number of tiles, on purpose. Six of them.
const SIZE: CanvasSize = CanvasSize {
    width: 600,
    height: 300,
};
const KINDS: [GradientKind; 4] = [
    GradientKind::Straight,
    GradientKind::Round,
    GradientKind::Mirrored,
    GradientKind::Around,
];
const RED: Paint = Paint {
    color: [1.0, 0.0, 0.0],
    opacity: 1.0,
    erase: false,
    tip: None,
    grain: None,
    sheet: None,
    effects: brush_engine::Effects::NONE,
};

type Tiles = BTreeMap<TileId, Vec<u8>>;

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

fn stop(at: f32, color: [f32; 3], strength: f32) -> GradientStop {
    GradientStop {
        at,
        color,
        strength,
    }
}

/// All kinds of stops, with a hard edge and a part that cannot be seen.
fn colorful(kind: GradientKind) -> Gradient {
    Gradient {
        kind,
        from: vec2(150.0, 90.0),
        to: vec2(430.0, 210.0),
        stops: vec![
            stop(0.0, [1.0, 0.2, 0.1], 1.0),
            stop(0.3, [0.1, 0.9, 0.4], 0.4),
            stop(0.45, [0.2, 0.3, 1.0], 0.0),
            stop(0.6, [0.9, 0.9, 0.1], 0.8),
            stop(0.6, [0.0, 0.0, 0.0], 0.9),
            stop(1.0, [0.7, 0.1, 0.8], 1.0),
        ],
        strength: 0.9,
    }
}

fn fading(kind: GradientKind) -> Gradient {
    Gradient {
        kind,
        from: vec2(20.0, 20.0),
        to: vec2(120.0, 20.0),
        stops: vec![
            stop(0.0, [0.2, 0.4, 1.0], 1.0),
            stop(1.0, [0.2, 0.4, 1.0], 0.0),
        ],
        strength: 1.0,
    }
}

/// All kinds of colours at all kinds of opacities, in all tiles but one.
fn paint_all(r: &mut Renderer) {
    let layer = r.canvas.layers().active().id;
    for coord in SIZE.tiles().filter(|c| (c.x, c.y) != (1, 1)) {
        let pixels: Vec<u8> = (0..TILE_SIZE * TILE_SIZE)
            .flat_map(|i| {
                let (x, y) = (i % TILE_SIZE + coord.x * 9, i / TILE_SIZE + coord.y * 5);
                let a = [0, 3, 90, 200, 255, 255][(y / 16 % 6) as usize];
                let c = |v: u32| ((v % 256 * a + 127) / 255) as u8;
                [c(x * 7), c(x / 32 * 36 + y), c(y * 11), a as u8]
            })
            .collect();
        let id = TileId { layer, coord };
        r.canvas.write_tile(&r.gpu, id, &pixels).unwrap();
    }
}

/// As they are stored. Ends whatever is going on.
fn tiles(r: &mut Renderer) -> Tiles {
    let mut snapshot = r.canvas.snapshot(&r.gpu);
    let mut tiles = Tiles::new();
    while snapshot.tiles_left() > 0 {
        tiles.extend(r.canvas.read_snapshot(&r.gpu, &mut snapshot, true));
    }
    r.canvas.drop_snapshot(snapshot);
    tiles
}

fn view(pan: Vec2) -> ViewTransform {
    ViewTransform {
        pan,
        zoom: 1.0,
        rotation: 0.0,
        mirrored: false,
    }
}

fn seen(r: &mut Renderer) -> Vec<u8> {
    r.render_to_pixels((600, 300), &view(Vec2::ZERO), false)
}

fn steps(r: &Renderer) -> usize {
    r.canvas.memory_use().undo_steps
}

fn fill(r: &mut Renderer, gradient: &Gradient) {
    r.canvas.begin_gradient(&r.gpu).unwrap();
    r.canvas.set_gradient(gradient.clone());
    r.canvas.end_gradient(&r.gpu, true);
}

#[derive(Clone, Copy, PartialEq)]
enum How {
    Plain,
    Locked,
    Mask,
}

/// The same without the GPU.
fn check(
    before: &Tiles,
    after: &Tiles,
    layer: LayerId,
    gradient: &Gradient,
    region: Option<&Selection>,
    how: How,
) {
    let none = vec![0; (TILE_SIZE * TILE_SIZE * 4) as usize];
    // How far off the average is: the noise must not make anything lighter or darker.
    let (mut sum, mut count) = (0.0, 0);
    for coord in SIZE.tiles() {
        let id = TileId { layer, coord };
        let old = before.get(&id).unwrap_or(&none);
        let new = after.get(&id).unwrap_or(&none);
        let [left, top] = coord.origin();
        for (i, (old, new)) in old.chunks(4).zip(new.chunks(4)).enumerate() {
            let (x, y) = (left + i as u32 % TILE_SIZE, top + i as u32 / TILE_SIZE);
            if x >= SIZE.width || y >= SIZE.height {
                continue;
            }
            assert!(new[..3].iter().all(|v| *v <= new[3]), "{new:?}");
            let selected = region.map_or(255, |r| r.at(x, y)) as f32 / 255.0;
            let paint = gradient.at(vec2(x as f32, y as f32) + 0.5);
            let paint = paint.map(|v| v * selected);
            if paint[3] == 0.0 {
                assert_eq!(old, new, "{x} {y}");
                continue;
            }
            let was: [f32; 4] = std::array::from_fn(|c| old[c] as f32 / 255.0);
            let clear = 1.0 - paint[3];
            let mut want: [f32; 4] = std::array::from_fn(|c| match how {
                How::Plain => paint[c] + was[c] * clear,
                How::Locked => paint[c] * was[3] + was[c] * clear,
                How::Mask => 0.0,
            });
            if how == How::Locked {
                assert_eq!(old[3], new[3], "the opacity stays");
                want[3] = was[3];
            }
            if how == How::Mask {
                let color = [0, 1, 2].map(|c| paint[c]);
                want[3] = paint[3] - brightness(color) + was[3] * clear;
            }
            for c in 0..4 {
                let off = new[c] as f32 - want[c] * 255.0;
                assert!(off.abs() <= 1.3, "{x} {y}: {new:?}, not {want:?}");
                if want[c] > 0.02 && want[c] < 0.98 {
                    sum += off;
                    count += 1;
                }
            }
        }
    }
    let mean = sum / count.max(1) as f32;
    assert!(mean.abs() < 0.02, "off by {mean} on average");
}

#[test]
fn every_kind_is_what_the_formula_says() {
    for painted in [false, true] {
        let mut r = renderer(64);
        if painted {
            paint_all(&mut r);
        }
        let layer = r.canvas.layers().active().id;
        let before = tiles(&mut r);
        for kind in KINDS {
            let gradient = colorful(kind);
            fill(&mut r, &gradient);
            assert_eq!(steps(&r), 1);
            let after = tiles(&mut r);
            check(&before, &after, layer, &gradient, None, How::Plain);
            assert!(r.canvas.undo(&r.gpu));
            assert!(tiles(&mut r) == before);
            assert!(r.canvas.redo(&r.gpu));
            assert!(tiles(&mut r) == after);
            r.canvas.undo(&r.gpu);
        }
    }
}

#[test]
fn only_what_is_selected_or_painted_changes() {
    let around: Vec<Vec2> = (0..60)
        .map(|i| {
            let angle = i as f32 / 60.0 * std::f32::consts::TAU;
            vec2(300.0, 150.0) + Vec2::from_angle(angle) * vec2(200.0, 110.0)
        })
        .collect();
    let region = Selection::polygon(SIZE, &around).unwrap();
    for kind in KINDS {
        for locked in [false, true] {
            let mut r = renderer(64);
            paint_all(&mut r);
            let layer = r.canvas.layers().active().id;
            r.canvas.edit_layers(&r.gpu, |layers| {
                layers.get_mut(layer).unwrap().lock_alpha = locked;
            });
            r.canvas.commit_edit();
            r.canvas.select(&r.gpu, Some(region.clone()));
            let before = tiles(&mut r);
            let gradient = colorful(kind);
            fill(&mut r, &gradient);
            let after = tiles(&mut r);
            let how = if locked { How::Locked } else { How::Plain };
            check(&before, &after, layer, &gradient, Some(&region), how);
            assert_eq!(after.len(), if locked { 5 } else { 6 });
        }
    }
}

#[test]
fn masks_get_greys() {
    let mut r = renderer(64);
    paint_all(&mut r);
    let layer = r.canvas.layers().active().id;
    r.canvas.add_mask(&r.gpu, layer).unwrap();
    r.canvas.select_mask(&r.gpu, layer);
    let mask = r.canvas.layers().painted_id().unwrap();
    let before = tiles(&mut r);
    for kind in KINDS {
        let mut gradient = colorful(kind);
        gradient.stops = vec![stop(0.0, [0.0; 3], 1.0), stop(1.0, [1.0; 3], 1.0)];
        fill(&mut r, &gradient);
        let after = tiles(&mut r);
        check(&before, &after, mask, &gradient, None, How::Mask);
        for (id, pixels) in &before {
            assert!(after[id] == *pixels, "the paint stays as it is");
        }
        // White on what is hidden shows it again.
        gradient.stops[0].color = [1.0; 3];
        gradient.strength = 1.0;
        fill(&mut r, &gradient);
        let shown = tiles(&mut r);
        let mask_tiles = shown.iter().filter(|(id, _)| id.layer == mask);
        assert!(mask_tiles.flat_map(|(_, p)| p).all(|v| *v == 0));
        r.canvas.undo(&r.gpu);
        r.canvas.undo(&r.gpu);
        assert!(tiles(&mut r) == before);
    }
}

#[test]
fn there_are_no_bands() {
    let mut r = renderer(64);
    let layer = r.canvas.layers().active().id;
    // Eight steps of brightness over 600 pixels, which would be bands of 75.
    let gradient = Gradient {
        kind: GradientKind::Straight,
        from: vec2(0.0, 0.0),
        to: vec2(600.0, 0.0),
        stops: vec![
            stop(0.0, [100.0 / 255.0; 3], 1.0),
            stop(1.0, [108.0 / 255.0; 3], 1.0),
        ],
        strength: 1.0,
    };
    fill(&mut r, &gradient);
    let after = tiles(&mut r);
    check(&Tiles::new(), &after, layer, &gradient, None, How::Plain);
    // Halfway between two steps there is about as much of one as of the other.
    let pixels = &after[&TileId {
        layer,
        coord: TileCoord { x: 0, y: 0 },
    }];
    let column = |x: usize| (0..256).map(move |y| pixels[(y * 256 + x) * 4] as f32);
    for x in [20, 37, 60, 112] {
        let mean: f32 = (x..x + 8).flat_map(column).sum::<f32>() / 2048.0;
        let want = 100.0 + (x as f32 + 4.0) / 75.0;
        assert!((mean - want).abs() < 0.05, "{x}: {mean}, not {want}");
    }
    // Plain colours stay plain.
    let mut plain = gradient.clone();
    plain.stops[1].color = plain.stops[0].color;
    fill(&mut r, &plain);
    let flat = tiles(&mut r);
    assert!(
        flat.values()
            .all(|p| p.chunks(4).all(|p| p == [100, 100, 100, 255]))
    );
}

#[test]
fn it_can_change_until_it_is_kept_and_leaves_no_trace_otherwise() {
    let mut r = renderer(64);
    paint_all(&mut r);
    let before = tiles(&mut r);
    let screen = seen(&mut r);
    let used = r.canvas.memory_use().gpu_tiles;
    let revision = r.canvas.revision();
    r.canvas.begin_gradient(&r.gpu).unwrap();
    assert!(r.canvas.is_filling());
    assert!(seen(&mut r) == screen, "nothing until there is one");
    let mut shown = Vec::new();
    for kind in KINDS {
        r.canvas.set_gradient(colorful(kind));
        // At first only a corner of it, then all.
        r.render_to_pixels((80, 80), &view(Vec2::ZERO), false);
        shown.push(seen(&mut r));
    }
    for (i, a) in shown.iter().enumerate() {
        assert!(*a != screen && shown[..i].iter().all(|b| a != b));
    }
    // A small one lets go of the tiles that it does not reach any more.
    r.canvas.set_gradient(fading(GradientKind::Round));
    let small = seen(&mut r);
    let right = |p: &[u8]| -> Vec<u8> {
        let lines = p.chunks(600 * 4).flat_map(|l| &l[300 * 4..]);
        lines.copied().collect()
    };
    assert!(right(&small) == right(&screen) && small != screen);
    r.canvas.end_gradient(&r.gpu, false);
    assert!(!r.canvas.is_filling());
    assert!(seen(&mut r) == screen);
    assert_eq!((steps(&r), r.canvas.revision()), (0, revision));
    assert_eq!(r.canvas.memory_use().gpu_tiles, used);
    assert!(tiles(&mut r) == before);

    // Kept, only what it reaches is part of the step.
    fill(&mut r, &fading(GradientKind::Round));
    assert!(seen(&mut r) == small);
    assert!(r.canvas.revision() > revision);
    let after = tiles(&mut r);
    let changed = before.iter().filter(|(id, p)| after[id] != **p).count();
    assert_eq!((changed, r.canvas.tile_count()), (1, 5));
    // Without any, there is nothing to undo.
    let count = steps(&r);
    r.canvas.begin_gradient(&r.gpu).unwrap();
    r.canvas.end_gradient(&r.gpu, true);
    let mut nothing = colorful(GradientKind::Around);
    nothing.strength = 0.0;
    fill(&mut r, &nothing);
    assert_eq!(steps(&r), count);
    assert!(tiles(&mut r) == after);
}

#[test]
fn everything_else_keeps_it() {
    type End = fn(&mut Renderer);
    let ends: [End; 7] = [
        |r| assert!(r.canvas.add_layer(&r.gpu).is_some()),
        |r| drop(r.canvas.snapshot(&r.gpu)),
        |r| r.canvas.begin_stroke(&r.gpu, RED),
        |r| r.canvas.select(&r.gpu, None),
        |r| r.canvas.begin_adjust(&r.gpu).unwrap(),
        |r| r.canvas.begin_gradient(&r.gpu).unwrap(),
        |r| assert!(!r.canvas.redo(&r.gpu)),
    ];
    for end in ends {
        let mut r = renderer(64);
        paint_all(&mut r);
        let layer = r.canvas.layers().active().id;
        let before = tiles(&mut r);
        let gradient = colorful(GradientKind::Straight);
        r.canvas.begin_gradient(&r.gpu).unwrap();
        r.canvas.set_gradient(gradient.clone());
        end(&mut r);
        let after = tiles(&mut r);
        check(&before, &after, layer, &gradient, None, How::Plain);
        assert!(!r.canvas.is_filling() && steps(&r) >= 1);
        while r.canvas.undo(&r.gpu) {}
        assert!(tiles(&mut r) == before);
    }
}

#[test]
fn nothing_happens_without_a_place_or_memory() {
    let mut r = renderer(64);
    let layer = r.canvas.layers().active().id;
    r.canvas.edit_layers(&r.gpu, |layers| {
        layers.get_mut(layer).unwrap().lock_alpha = true;
    });
    let started = r.canvas.begin_gradient(&r.gpu);
    assert_eq!(started, Err(GradientError::Nowhere), "locked and empty");
    r.canvas.add_folder(&r.gpu).unwrap();
    if r.canvas.layers().painted_id().is_none() {
        let started = r.canvas.begin_gradient(&r.gpu);
        assert_eq!(started, Err(GradientError::Nowhere));
    }
    assert!(!r.canvas.is_filling());

    for gpu_tiles in 8..20 {
        let mut r = renderer(gpu_tiles);
        paint_all(&mut r);
        seen(&mut r);
        let (before, count) = (tiles(&mut r), steps(&r));
        let started = r.canvas.begin_gradient(&r.gpu);
        // Five for the layer, and six for the gradient.
        assert_eq!(started.is_ok(), gpu_tiles >= 11, "{gpu_tiles}: {started:?}");
        if started.is_err() {
            assert_eq!((steps(&r), r.canvas.memory_use().gpu_tiles), (count, 5));
            assert!(!r.canvas.is_filling() && tiles(&mut r) == before);
            continue;
        }
        // It can be looked at, and keeping it cannot fail.
        r.canvas.set_gradient(colorful(GradientKind::Around));
        seen(&mut r);
        r.canvas.end_gradient(&r.gpu, true);
        assert!(!r.canvas.take_ran_out(), "{gpu_tiles}");
        assert_eq!(steps(&r), count + 1);
    }
    // Something else in the way that can be forgotten.
    let mut r = renderer(17);
    paint_all(&mut r);
    let before = tiles(&mut r);
    for _ in 0..4 {
        fill(&mut r, &colorful(GradientKind::Straight));
        seen(&mut r);
    }
    assert_eq!(steps(&r), 4);
    while r.canvas.undo(&r.gpu) {}
    assert!(tiles(&mut r) == before);
}

#[test]
fn there_is_always_enough_memory_left_to_look_around() {
    for gpu_tiles in 14..30 {
        let mut r = renderer(gpu_tiles);
        paint_all(&mut r);
        // The empty layer above needs no flattened tiles until something is on it.
        r.canvas.add_layer(&r.gpu).unwrap();
        let warp = Warp {
            kind: WarpKind::Push,
            strength: 1.0,
        };
        r.canvas.begin_warp(&r.gpu, warp);
        r.canvas.end_stroke(&r.gpu);
        r.render_to_pixels((100, 100), &view(Vec2::ZERO), false);
        let started = r.canvas.begin_gradient(&r.gpu);
        r.canvas.set_gradient(colorful(GradientKind::Straight));
        seen(&mut r);
        assert!(!r.canvas.take_ran_out(), "{gpu_tiles} tiles, {started:?}");
        // Five below, six for the gradient, and five to show both together.
        assert_eq!(started.is_ok(), gpu_tiles >= 16, "{gpu_tiles}");
    }
}
