//! Changing the colours of a layer.

use brush_engine::{Dab, Effects, Paint, Warp, WarpKind};
use core_engine::{Adjustment, CanvasSize, Selection, TILE_SIZE, TileCoord, TileId, ViewTransform};
use glam::{Vec2, vec2};
use gpu_renderer::{AdjustError, GpuContext, Renderer, TileBudget, wgpu};
use std::collections::BTreeMap;

/// Not a whole number of tiles, on purpose.
const SIZE: CanvasSize = CanvasSize {
    width: 600,
    height: 300,
};
const RED: Paint = Paint {
    color: [1.0, 0.0, 0.0],
    opacity: 1.0,
    erase: false,
    tip: None,
    grain: None,
    sheet: None,
    effects: Effects::NONE,
};
const NEUTRAL: Adjustment = Adjustment {
    hue: 0.0,
    saturation: 0.0,
    brightness: 0.0,
    contrast: 0.0,
    warmth: 0.0,
    invert: false,
};
const GREY: Adjustment = Adjustment {
    saturation: -100.0,
    ..NEUTRAL
};
const EVERYTHING: Adjustment = Adjustment {
    hue: 40.0,
    saturation: 30.0,
    brightness: -20.0,
    contrast: 25.0,
    warmth: 60.0,
    invert: true,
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

/// What is on the screen with all of the canvas in view.
fn seen(r: &mut Renderer) -> Vec<u8> {
    r.render_to_pixels((600, 300), &view(Vec2::ZERO), false)
}

fn view(pan: Vec2) -> ViewTransform {
    ViewTransform {
        pan,
        zoom: 1.0,
        rotation: 0.0,
        mirrored: false,
    }
}

fn steps(r: &Renderer) -> usize {
    r.canvas.memory_use().undo_steps
}

/// The same formula without the GPU. `selected` is 0..=1.
fn expected(old: &[u8], adjustment: &Adjustment, selected: f32) -> [f32; 3] {
    let a = old[3] as f32 / 255.0;
    let old = [old[0], old[1], old[2]].map(|v| v as f32 / 255.0);
    if a == 0.0 {
        return [0.0; 3];
    }
    let new = adjustment.apply(old.map(|v| (v / a).min(1.0)));
    [0, 1, 2].map(|i| (old[i] + (new[i] * a - old[i]) * selected) * 255.0)
}

fn check(before: &Tiles, after: &Tiles, adjustment: &Adjustment, region: Option<&Selection>) {
    assert!(before.keys().eq(after.keys()));
    for ((id, old), new) in before.iter().zip(after.values()) {
        let [left, top] = id.coord.origin();
        for (i, (old, new)) in old.chunks(4).zip(new.chunks(4)).enumerate() {
            let (x, y) = (i as u32 % TILE_SIZE, i as u32 / TILE_SIZE);
            let inside = left + x < SIZE.width && top + y < SIZE.height;
            let selected = match region {
                Some(region) if inside => region.at(left + x, top + y),
                Some(_) => continue,
                None => 255,
            };
            assert_eq!(old[3], new[3], "the opacity never changes");
            assert!(new[..3].iter().all(|v| *v <= new[3]), "{old:?} {new:?}");
            if selected == 0 || old[3] == 0 {
                assert_eq!(old, new);
                continue;
            }
            let want = expected(old, adjustment, selected as f32 / 255.0);
            for c in 0..3 {
                let off = (new[c] as f32 - want[c]).abs();
                assert!(
                    off <= 1.1,
                    "{adjustment:?}: {old:?} is {new:?}, not {want:?}"
                );
            }
        }
    }
}

#[test]
fn the_gpu_calculates_as_the_formula_says() {
    let mut r = renderer(64);
    paint_all(&mut r);
    let before = tiles(&mut r);
    let only = |set: fn(&mut Adjustment, f32), value| {
        let mut adjustment = NEUTRAL;
        set(&mut adjustment, value);
        adjustment
    };
    let mut all = vec![EVERYTHING, only(|a, _| a.invert = true, 0.0)];
    for value in [-100.0, -35.0, 50.0, 100.0] {
        all.extend([
            only(|a, v| a.hue = v * 1.8, value),
            only(|a, v| a.saturation = v, value),
            only(|a, v| a.brightness = v, value),
            only(|a, v| a.contrast = v, value),
            only(|a, v| a.warmth = v, value),
        ]);
    }
    for adjustment in all {
        r.canvas.begin_adjust(&r.gpu).unwrap();
        r.canvas.set_adjust(adjustment, false);
        r.canvas.end_adjust(&r.gpu, true);
        assert_eq!(steps(&r), 1);
        let after = tiles(&mut r);
        assert_ne!(before, after);
        check(&before, &after, &adjustment, None);
        assert!(r.canvas.undo(&r.gpu));
        assert!(tiles(&mut r) == before);
    }
    assert!(r.canvas.redo(&r.gpu));
    assert!(tiles(&mut r) != before);
}

#[test]
fn soft_selections_mix_and_stay() {
    let mut r = renderer(64);
    paint_all(&mut r);
    let before = tiles(&mut r);
    // Slanted lines have soft edges. The last column of tiles is not selected at all.
    let area = [vec2(20.0, 10.0), vec2(480.0, 90.0), vec2(100.0, 280.0)];
    let region = Selection::polygon(SIZE, &area).unwrap();
    r.canvas.select(&r.gpu, Some(region.clone()));
    r.canvas.begin_adjust(&r.gpu).unwrap();
    r.canvas.set_adjust(EVERYTHING, false);
    seen(&mut r);
    r.canvas.end_adjust(&r.gpu, true);
    assert_eq!(r.canvas.selection().map(|s| &**s), Some(&region));
    let after = tiles(&mut r);
    check(&before, &after, &EVERYTHING, Some(&region));
    assert_eq!(steps(&r), 2, "selecting, and this");
    r.canvas.undo(&r.gpu);
    assert!(r.canvas.selection().is_some());
    assert!(tiles(&mut r) == before);
}

#[test]
fn it_can_be_seen_right_away_and_taken_back() {
    let mut r = renderer(64);
    paint_all(&mut r);
    // It has to work together with other layers.
    let lower = r.canvas.layers().active().id;
    let upper = r.canvas.add_layer(&r.gpu).unwrap();
    let area = Selection::rectangle(SIZE, vec2(300.0, 0.0), vec2(400.0, 300.0)).unwrap();
    r.canvas.fill(&r.gpu, &RED, area).unwrap();
    r.canvas
        .edit_layers(&r.gpu, |l| l.get_mut(upper).unwrap().opacity = 0.5);
    r.canvas.commit_edit();
    r.canvas.select_layer(&r.gpu, lower);
    let (before, screen) = (tiles(&mut r), seen(&mut r));
    let (count, revision) = (steps(&r), r.canvas.revision());
    let memory = r.canvas.memory_use().gpu_tiles;

    r.canvas.begin_adjust(&r.gpu).unwrap();
    assert!(r.canvas.is_adjusting());
    assert!(seen(&mut r) == screen);
    r.canvas.set_adjust(GREY, false);
    let grey = seen(&mut r);
    let at = |pixels: &[u8], x: usize| pixels[(70 * 600 + x) * 4..][..3].to_vec();
    let [a, b, c] = at(&grey, 100)[..] else {
        unreachable!()
    };
    assert!(a.abs_diff(b) < 2 && b.abs_diff(c) < 2, "{a} {b} {c}");
    assert!(at(&grey, 350)[0] > 120, "the red above it is still there");
    // Compared to the original, and back.
    r.canvas.set_adjust(GREY, true);
    assert!(seen(&mut r) == screen);
    r.canvas.set_adjust(GREY, false);
    assert!(seen(&mut r) == grey);
    // Nothing gets lost by going through black.
    for brightness in [-100.0, 100.0, 40.0] {
        let adjustment = Adjustment {
            brightness,
            contrast: -100.0,
            ..EVERYTHING
        };
        r.canvas.set_adjust(adjustment, false);
        seen(&mut r);
    }
    r.canvas.set_adjust(GREY, false);
    assert!(seen(&mut r) == grey);
    r.canvas.set_adjust(NEUTRAL, false);
    assert!(seen(&mut r) == screen);
    assert_eq!(r.canvas.revision(), revision, "that is nothing to save yet");

    // Taken back, or kept without a change.
    r.canvas.set_adjust(GREY, false);
    seen(&mut r);
    r.canvas.end_adjust(&r.gpu, false);
    assert!(!r.canvas.is_adjusting());
    assert!(seen(&mut r) == screen);
    r.canvas.begin_adjust(&r.gpu).unwrap();
    r.canvas.set_adjust(GREY, false);
    seen(&mut r);
    r.canvas.set_adjust(NEUTRAL, false);
    r.canvas.end_adjust(&r.gpu, true);
    assert_eq!((steps(&r), r.canvas.revision()), (count, revision));
    assert!(tiles(&mut r) == before);
    assert_eq!(r.canvas.memory_use().gpu_tiles, memory);

    // Comparing at that moment does not matter.
    r.canvas.begin_adjust(&r.gpu).unwrap();
    r.canvas.set_adjust(GREY, true);
    r.canvas.end_adjust(&r.gpu, true);
    assert!(seen(&mut r) == grey);
    assert_eq!(steps(&r), count + 1);
    assert_ne!(r.canvas.revision(), revision);
}

#[test]
fn what_is_out_of_view_follows() {
    let mut r = renderer(64);
    paint_all(&mut r);
    let before = tiles(&mut r);
    let look = |r: &mut Renderer, x: f32| {
        r.render_to_pixels((200, 200), &view(vec2(-x, 0.0)), false);
        r.render_to_pixels((200, 200), &view(vec2(-x, 0.0)), false)
    };
    r.canvas.begin_adjust(&r.gpu).unwrap();
    look(&mut r, 0.0);
    r.canvas.set_adjust(GREY, false);
    look(&mut r, 0.0);
    // Never seen with the last settings, or not at all.
    let beside = r.render_to_pixels((70, 200), &view(vec2(-520.0, -10.0)), false);
    let colored = |p: &&[u8]| p[0].abs_diff(p[1]).max(p[1].abs_diff(p[2])) > 1;
    assert_eq!(beside.chunks(4).find(colored), None);
    r.canvas.set_adjust(EVERYTHING, false);
    look(&mut r, 0.0);
    let after = tiles(&mut r);
    assert!(!r.canvas.is_adjusting(), "a snapshot keeps it");
    check(&before, &after, &EVERYTHING, None);
}

#[test]
fn nothing_happens_without_paint_or_memory() {
    let mut r = renderer(64);
    assert_eq!(r.canvas.begin_adjust(&r.gpu), Err(AdjustError::Empty));
    let layer = r.canvas.layers().active().id;
    let coord = TileCoord { x: 0, y: 0 };
    // Erased, so there is a tile but nothing on it.
    let nothing = vec![0; (TILE_SIZE * TILE_SIZE * 4) as usize];
    r.canvas
        .write_tile(&r.gpu, TileId { layer, coord }, &nothing)
        .unwrap();
    assert_eq!(r.canvas.begin_adjust(&r.gpu), Err(AdjustError::Empty));
    let area = Selection::rectangle(SIZE, vec2(0.0, 0.0), vec2(50.0, 50.0));
    r.canvas.fill(&r.gpu, &RED, area.unwrap()).unwrap();
    let area = Selection::rectangle(SIZE, vec2(100.0, 0.0), vec2(150.0, 50.0));
    r.canvas.select(&r.gpu, area);
    assert_eq!(r.canvas.begin_adjust(&r.gpu), Err(AdjustError::Empty));
    assert!(!r.canvas.is_adjusting());

    // Five tiles have paint, and there is room for four more.
    let mut r = renderer(9);
    paint_all(&mut r);
    let (before, count) = (tiles(&mut r), steps(&r));
    let result = r.canvas.begin_adjust(&r.gpu);
    assert_eq!(result, Err(AdjustError::PoolFull));
    assert!(!r.canvas.is_adjusting());
    assert_eq!((steps(&r), r.canvas.memory_use().gpu_tiles), (count, 5));
    assert!(tiles(&mut r) == before);
    // Undo makes room for it.
    let mut r = renderer(10);
    paint_all(&mut r);
    let before = tiles(&mut r);
    for _ in 0..3 {
        r.canvas.begin_adjust(&r.gpu).unwrap();
        r.canvas.set_adjust(EVERYTHING, false);
        r.canvas.end_adjust(&r.gpu, true);
    }
    assert_eq!(steps(&r), 3);
    while r.canvas.undo(&r.gpu) {}
    assert!(tiles(&mut r) == before);
}

#[test]
fn there_is_always_enough_memory_left_to_look_around() {
    for gpu_tiles in 16..24 {
        let mut r = renderer(gpu_tiles);
        paint_all(&mut r);
        r.canvas.add_layer(&r.gpu).unwrap();
        paint_all(&mut r);
        // Only the first tile is in view, and then everything.
        r.render_to_pixels((100, 100), &view(Vec2::ZERO), false);
        let started = r.canvas.begin_adjust(&r.gpu);
        r.canvas.set_adjust(GREY, false);
        seen(&mut r);
        assert!(!r.canvas.take_ran_out(), "{gpu_tiles} tiles, {started:?}");
        // Ten for the layers, five to show them, and five more for the new colours.
        assert_eq!(started.is_ok(), gpu_tiles >= 20, "{gpu_tiles}");
    }
}

#[test]
fn copies_of_the_layer_stay_as_they_are() {
    let mut r = renderer(64);
    paint_all(&mut r);
    let original = r.canvas.layers().active().id;
    let copy = r.canvas.duplicate_layer(&r.gpu, original).unwrap();
    r.canvas.select_layer(&r.gpu, copy);
    let before = tiles(&mut r);
    let far = ViewTransform {
        zoom: 0.3,
        ..view(Vec2::ZERO)
    };
    let screen = r.render_to_pixels((200, 100), &far, false);
    for keep in [false, true] {
        r.canvas.begin_adjust(&r.gpu).unwrap();
        r.canvas.set_adjust(EVERYTHING, false);
        assert!(r.render_to_pixels((200, 100), &far, false) != screen);
        r.canvas.end_adjust(&r.gpu, keep);
        let after = tiles(&mut r);
        for (id, pixels) in &before {
            let same = !keep || id.layer == original;
            assert_eq!(after[id] == *pixels, same, "{id:?}");
        }
    }
    r.canvas.undo(&r.gpu);
    assert!(tiles(&mut r) == before);
    assert!(r.render_to_pixels((200, 100), &far, false) == screen);
}

#[test]
fn everything_else_ends_it() {
    let mut r = renderer(64);
    paint_all(&mut r);
    let before = tiles(&mut r);
    let start = |r: &mut Renderer| {
        r.canvas.begin_adjust(&r.gpu).unwrap();
        r.canvas.set_adjust(GREY, false);
        seen(r);
    };
    start(&mut r);
    r.canvas.begin_stroke(&r.gpu, RED);
    assert!(!r.canvas.is_adjusting());
    r.canvas.cancel_stroke();
    assert_eq!(steps(&r), 1);
    check(&before, &tiles(&mut r), &GREY, None);
    r.canvas.undo(&r.gpu);
    assert!(tiles(&mut r) == before);

    start(&mut r);
    let layer = r.canvas.add_layer(&r.gpu).unwrap();
    assert!(!r.canvas.is_adjusting());
    assert_eq!(steps(&r), 2);
    r.canvas.select_layer(&r.gpu, layer);
    assert!(r.canvas.undo(&r.gpu) && r.canvas.undo(&r.gpu));
    // Undo itself keeps it first, and then has that to undo.
    start(&mut r);
    assert!(r.canvas.undo(&r.gpu));
    assert!(tiles(&mut r) == before);

    // Liquify starts anew from the changed colours.
    let push = Warp {
        kind: WarpKind::Push,
        strength: 1.0,
    };
    let dab = Dab {
        pos: vec2(100.0, 100.0),
        shift: vec2(9.0, 0.0),
        flow: 1.0,
        radii: Vec2::splat(60.0),
        ..Dab::default()
    };
    r.canvas.begin_warp(&r.gpu, push);
    r.canvas.add_dabs(&[dab]);
    r.canvas.end_stroke(&r.gpu);
    start(&mut r);
    r.canvas.end_adjust(&r.gpu, true);
    let grey = tiles(&mut r);
    let back = Warp {
        kind: WarpKind::PutBack,
        strength: 1.0,
    };
    r.canvas.begin_warp(&r.gpu, back);
    r.canvas.add_dabs(&[Dab {
        shift: Vec2::ZERO,
        ..dab
    }]);
    r.canvas.end_stroke(&r.gpu);
    assert!(tiles(&mut r) == grey);
}

/// Prints how long it takes on a canvas of a usual size. Run with `--ignored --nocapture`.
#[test]
#[ignore = "only measures"]
fn how_long_it_takes_on_a_large_canvas() {
    let size = CanvasSize::new(4000, 3000);
    let budget = TileBudget {
        gpu_tiles: 1024,
        undo_gpu_tiles: 256,
        undo_ram_bytes: 64 << 20,
    };
    let mut r = Renderer::new(renderer(1).gpu, size, budget);
    let paint = Paint {
        opacity: 0.6,
        ..RED
    };
    for _ in 0..3 {
        r.canvas.add_layer(&r.gpu).unwrap();
        let everything = Selection::all(size);
        r.canvas.fill(&r.gpu, &paint, everything).unwrap();
    }
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let screen = r.gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: 2400,
            height: 1600,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let screen = screen.create_view(&Default::default());
    let view = ViewTransform::fit(size, vec2(2400.0, 1600.0));
    let layer = r.canvas.layers().active().id;
    let mut time = |what: &str, change: &dyn Fn(&mut Renderer)| {
        let start = std::time::Instant::now();
        change(&mut r);
        let changed = start.elapsed();
        r.render(&screen, format, (2400, 1600), &view, false);
        let sent = start.elapsed();
        r.gpu.wait_idle();
        println!("{what}: {changed:?}, {sent:?}, {:?}", start.elapsed());
    };
    time("everything", &|_| ());
    time("nothing", &|_| ());
    for opacity in [0.9, 0.8, 0.7] {
        time("another opacity", &|r| {
            let edit =
                |l: &mut core_engine::LayerStack| l.get_mut(layer).unwrap().opacity = opacity;
            r.canvas.edit_layers(&r.gpu, edit);
        });
    }
    time("begin", &|r| r.canvas.begin_adjust(&r.gpu).unwrap());
    for hue in [1.0, 2.0, 3.0, 4.0] {
        let adjustment = Adjustment { hue, ..EVERYTHING };
        time("another hue", &|r| r.canvas.set_adjust(adjustment, false));
    }
    time("keep", &|r| r.canvas.end_adjust(&r.gpu, true));
}
