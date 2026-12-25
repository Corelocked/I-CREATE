//! Small pictures of single layers.

use brush_engine::{Dab, Effects, Paint, Warp, WarpKind};
use core_engine::{BlendMode, CanvasSize, LayerId, LayerStack, Selection, Spot, TileId};
use glam::{Affine2, Vec2, vec2};
use gpu_renderer::{GpuCanvas, GpuContext, PreviewProgress, Renderer, TileBudget, wgpu};

const INK: Paint = Paint {
    color: [0.2, 0.4, 0.8],
    opacity: 1.0,
    erase: false,
    tip: None,
    grain: None,
    sheet: None,
    effects: Effects::NONE,
};
const RED: [u8; 4] = [255, 0, 0, 255];
const HALF_GREEN: [u8; 4] = [0, 128, 0, 128];
const IDLE: PreviewProgress = PreviewProgress {
    changed: false,
    more: false,
};

fn budget(gpu_tiles: u32) -> TileBudget {
    TileBudget {
        gpu_tiles,
        undo_gpu_tiles: 64,
        undo_ram_bytes: 64 << 20,
    }
}

fn renderer(size: CanvasSize, gpu_tiles: u32) -> Renderer {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let gpu = GpuContext::new(instance, None).expect("these tests need a GPU adapter");
    Renderer::new(gpu, size, budget(gpu_tiles))
}

/// Fill a rectangle. Tiles without any of it stay empty.
fn block(r: &mut Renderer, layer: LayerId, from: (u32, u32), to: (u32, u32), color: [u8; 4]) {
    let within = |x, y| (from.0..to.0).contains(&x) && (from.1..to.1).contains(&y);
    for coord in r.canvas.size().tiles() {
        let [left, top] = coord.origin();
        let at = |i: u32| (left + i % 256, top + i / 256);
        if !(0..256 * 256).any(|i| within(at(i).0, at(i).1)) {
            continue;
        }
        let pixel = |i| match at(i) {
            (x, y) if within(x, y) => color,
            _ => [0; 4],
        };
        let pixels: Vec<u8> = (0..256 * 256).flat_map(pixel).collect();
        let id = TileId { layer, coord };
        r.canvas.write_tile(&r.gpu, id, &pixels).unwrap();
    }
}

fn ids(r: &Renderer) -> Vec<LayerId> {
    r.canvas.layers().layers().iter().map(|l| l.id).collect()
}

/// Until there is nothing left to do. Returns whether anything changed.
fn update(r: &mut Renderer, size: (u32, u32)) -> bool {
    let layers = ids(r);
    let mut changed = false;
    for _ in 0..1000 {
        let progress = r.update_previews(size, &layers);
        changed |= progress.changed;
        if !progress.more {
            assert_eq!(r.update_previews(size, &layers), IDLE);
            return changed;
        }
    }
    panic!("this never ends");
}

fn pixel((width, pixels): &(u32, Vec<u8>), x: u32, y: u32) -> [u8; 4] {
    let at = ((y * width + x) * 4) as usize;
    pixels[at..at + 4].try_into().unwrap()
}

fn assert_near(a: [u8; 4], b: [u8; 4], what: &str) {
    assert_within(3, a, b, what);
}

fn assert_within(most: u8, a: [u8; 4], b: [u8; 4], what: &str) {
    let worst = a.iter().zip(b).map(|(a, b)| a.abs_diff(b)).max().unwrap();
    assert!(worst <= most, "{what}: {a:?} instead of {b:?}");
}

#[test]
fn paint_is_shown_where_it_is() {
    // Neither side is a multiple of a tile, and 1, 3.0 and 12.5 canvas pixels fall on each one.
    for (size, small) in [
        ((600, 300), (600, 300)),
        ((600, 300), (200, 100)),
        ((1000, 700), (80, 56)),
    ] {
        let mut r = renderer(CanvasSize::new(size.0, size.1), 32);
        let bottom = r.canvas.layers().active().id;
        let top = r.canvas.add_layer(&r.gpu).unwrap();
        let empty = r.canvas.add_layer(&r.gpu).unwrap();
        // The left half, across the border of tiles, and the lower right quarter up to the edge.
        block(&mut r, bottom, (0, 0), (size.0 / 2, size.1), RED);
        block(&mut r, top, (size.0 / 2, size.1 / 2), size, HALF_GREEN);
        // None of this is about the paint.
        r.canvas.edit_layers(&r.gpu, |s| {
            let layer = s.get_mut(top).unwrap();
            (layer.visible, layer.opacity) = (false, 0.1);
            (layer.blend, layer.clip) = (BlendMode::Multiply, true);
        });
        r.canvas.commit_edit();
        assert!(update(&mut r, small));
        assert!(r.preview_pixels(empty).is_none());
        assert_eq!(r.previews().count(), 2);
        let (red, green) = (r.preview_pixels(bottom), r.preview_pixels(top));
        let (red, green) = (red.unwrap(), green.unwrap());
        assert_eq!(red.1.len() as u32, small.0 * small.1 * 4);
        let (middle, half) = (small.0 / 2, small.1 / 2);
        for y in 0..small.1 {
            for x in 0..small.0 {
                let what = format!("{small:?} at {x}, {y}");
                let left = if x < middle { RED } else { [0; 4] };
                // Edges of paint may be a little soft.
                let near = |at, edge| (edge - 1..=edge).contains(&at);
                let soft = |edge| if edge { 40 } else { 3 };
                assert_within(soft(near(x, middle)), pixel(&red, x, y), left, &what);
                let inside = x >= middle && y >= half;
                let lower = if inside { HALF_GREEN } else { [0; 4] };
                let most = soft(near(x, middle) || near(y, half));
                assert_within(most, pixel(&green, x, y), lower, &what);
            }
        }
    }
}

#[test]
fn very_wide_and_very_tall_canvases_work() {
    for (size, small) in [((8192, 40), (144, 12)), ((40, 8192), (12, 144))] {
        let mut r = renderer(CanvasSize::new(size.0, size.1), 64);
        let layer = r.canvas.layers().active().id;
        let half = if size.0 > size.1 {
            (size.0 / 2, size.1)
        } else {
            (size.0, size.1 / 2)
        };
        block(&mut r, layer, (0, 0), half, RED);
        assert!(update(&mut r, small));
        let shown = r.preview_pixels(layer).unwrap();
        assert_near(pixel(&shown, 0, 0), RED, "start");
        assert_near(pixel(&shown, small.0 - 1, small.1 - 1), [0; 4], "end");
        let painted = shown.1.chunks(4).filter(|p| p[3] > 250).count() as u32;
        assert_eq!(painted, small.0 * small.1 / 2);
    }
}

#[test]
fn thin_lines_do_not_get_lost() {
    let mut r = renderer(CanvasSize::new(4096, 4096), 300);
    let layer = r.canvas.layers().active().id;
    block(&mut r, layer, (0, 1003), (4096, 1011), RED);
    update(&mut r, (96, 96));
    let shown = r.preview_pixels(layer).unwrap();
    // 8 pixels of 42.7, which lie in the pixel row 23.
    for x in 0..96 {
        assert_near(pixel(&shown, x, 23), [48, 0, 0, 48], "line");
        assert_eq!(pixel(&shown, x, 25), [0; 4]);
    }
}

#[test]
fn thin_lines_do_not_get_lost_on_the_largest_canvas() {
    // Desktop without scaling: 227.6 canvas pixels on each one.
    for at in [1000, 1008, 1016, 1024, 1032] {
        let mut r = renderer(CanvasSize::new(8192, 512), 80);
        let layer = r.canvas.layers().active().id;
        block(&mut r, layer, (at, 0), (at + 8, 512), RED);
        update(&mut r, (36, 4));
        let shown = r.preview_pixels(layer).unwrap();
        let sum: u32 = (0..36).map(|x| pixel(&shown, x, 1)[3] as u32).sum();
        // 8 pixels of 227.6
        assert!((7..=11).contains(&sum), "at {at}: {sum}");
    }
}

fn stroke(r: &mut Renderer, pos: Vec2) {
    r.canvas.begin_stroke(&r.gpu, INK);
    dab(r, pos);
    r.canvas.end_stroke(&r.gpu);
}

fn dab(r: &mut Renderer, pos: Vec2) {
    r.canvas.add_dabs(&[Dab {
        pos,
        shift: vec2(30.0, 0.0),
        flow: 1.0,
        radii: Vec2::splat(60.0),
        ..Dab::default()
    }]);
    r.canvas.flush_stroke(&r.gpu);
}

const SMALL: (u32, u32) = (96, 48);

/// What a pixel of a small picture should be, going by the 600 x 300 pixels of the whole canvas.
fn average(large: &(u32, Vec<u8>), x: u32, y: u32) -> [u8; 4] {
    let share = |at: u32, small: u32| {
        let (from, to) = (at as f32 * 6.25, (at + 1) as f32 * 6.25);
        (to.min(small as f32 + 1.0) - from.max(small as f32)).max(0.0) / 6.25
    };
    let covers = |at: u32| at * 25 / 4..((at + 1) * 25).div_ceil(4);
    let mut sum = [0.0; 4];
    for (v, u) in covers(y).flat_map(|v| covers(x).map(move |u| (v, u))) {
        let color = pixel(large, u, v);
        for (sum, c) in sum.iter_mut().zip(color) {
            *sum += c as f32 * share(x, u) * share(y, v);
        }
    }
    sum.map(|v| v.round() as u8)
}

/// Bring the previews up to date and compare them with new ones.
fn check(r: &mut Renderer, changes: bool, what: &str) {
    let (revision, memory) = (r.canvas.revision(), r.canvas.memory_use());
    assert_eq!(update(r, SMALL), changes, "{what}");
    let all = |r: &Renderer| -> Vec<_> { ids(r).iter().map(|&id| r.preview_pixels(id)).collect() };
    let shown = all(r);
    r.forget_previews();
    assert_eq!(r.previews().count(), 0);
    update(r, SMALL);
    assert!(shown == all(r), "{what}: something is out of date");
    // Those read smaller versions of the tiles, which could be out of date as well.
    let full = r.canvas.size();
    let layers = ids(r);
    while r.update_previews((full.width, full.height), &layers).more {}
    for (small, large) in shown.iter().zip(all(r)) {
        let (Some(small), Some(large)) = (small, large) else {
            assert!(small.is_none(), "{what}");
            continue;
        };
        for (x, y) in (0..SMALL.1).flat_map(|y| (0..SMALL.0).map(move |x| (x, y))) {
            // Edges are a little soft.
            assert_within(48, pixel(small, x, y), average(&large, x, y), what);
        }
    }
    update(r, SMALL);
    assert_eq!(r.canvas.revision(), revision, "{what}");
    assert_eq!(r.canvas.memory_use(), memory, "{what}");
}

#[test]
fn every_kind_of_change_is_noticed() {
    let size = CanvasSize::new(600, 300);
    let mut r = renderer(size, 128);
    let first = r.canvas.layers().active().id;
    check(&mut r, false, "nothing");
    let second = r.canvas.add_layer(&r.gpu).unwrap();
    check(&mut r, false, "an empty layer");
    stroke(&mut r, vec2(100.0, 100.0));
    check(&mut r, true, "a stroke");
    let undo = |r: &mut Renderer, what: &str| {
        assert!(r.canvas.undo(&r.gpu));
        check(r, true, &format!("{what}, undone"));
        assert!(r.canvas.redo(&r.gpu));
        check(r, true, &format!("{what}, redone"));
    };
    undo(&mut r, "a stroke");
    r.canvas.duplicate_layer(&r.gpu, second).unwrap();
    check(&mut r, true, "duplicate");
    stroke(&mut r, vec2(400.0, 200.0));
    check(&mut r, true, "a stroke on the copy");
    r.canvas.flip(&r.gpu, false).unwrap();
    check(&mut r, true, "flip");
    undo(&mut r, "flip");
    let around = |a, b| Selection::rectangle(size, a, b).unwrap();
    let region = around(vec2(200.0, 20.0), vec2(500.0, 280.0));
    r.canvas.fill(&r.gpu, &INK, region.clone()).unwrap();
    check(&mut r, true, "fill");
    r.canvas.select(&r.gpu, Some(region));
    check(&mut r, false, "select");
    assert!(r.canvas.copy_selected(&r.gpu, true).unwrap());
    check(&mut r, true, "cut");
    undo(&mut r, "cut");
    r.canvas.select(&r.gpu, None);
    let top = r.canvas.layers().active().id;
    assert!(r.canvas.merge_down(&r.gpu, top).unwrap());
    check(&mut r, true, "merge");
    undo(&mut r, "merge");
    let active = r.canvas.layers().active().id;
    r.canvas.begin_move(&r.gpu).unwrap();
    r.canvas
        .set_move(Affine2::from_translation(vec2(50.0, 20.0)));
    r.canvas.flush_move(&r.gpu);
    check(&mut r, true, "while moving");
    assert!(r.canvas.is_moving(), "looking at it puts nothing down");
    r.canvas.end_move(&r.gpu, false);
    check(&mut r, true, "put back");
    r.canvas.clear_layer(&r.gpu, active);
    check(&mut r, true, "clear");
    assert!(r.preview_pixels(active).is_none());
    undo(&mut r, "clear");
    r.canvas.undo(&r.gpu);
    check(&mut r, true, "back again");
    r.canvas.remove_layer(&r.gpu, active);
    check(&mut r, true, "remove");
    undo(&mut r, "remove");

    // Settings and the order are not about paint.
    r.canvas.select_layer(&r.gpu, first);
    r.canvas.edit_layers(&r.gpu, |s| {
        s.get_mut(second).unwrap().opacity = 0.5;
        s.move_to(
            second,
            Spot {
                parent: None,
                at: 0,
            },
        );
        s.background.visible = false;
    });
    r.canvas.commit_edit();
    check(&mut r, false, "settings");
}

#[test]
fn strokes_go_on() {
    let mut r = renderer(CanvasSize::new(600, 300), 64);
    let layer = r.canvas.layers().active().id;
    r.canvas.begin_stroke(&r.gpu, INK);
    dab(&mut r, vec2(100.0, 100.0));
    update(&mut r, SMALL);
    let start = r.preview_pixels(layer);
    dab(&mut r, vec2(400.0, 100.0));
    assert!(update(&mut r, SMALL));
    assert!(r.preview_pixels(layer) != start);
    r.canvas.end_stroke(&r.gpu);
    assert_eq!(r.canvas.memory_use().undo_steps, 1, "still a single stroke");

    let warp = Warp {
        kind: WarpKind::Push,
        strength: 1.0,
    };
    r.canvas.begin_warp(&r.gpu, warp);
    dab(&mut r, vec2(100.0, 100.0));
    update(&mut r, SMALL);
    dab(&mut r, vec2(130.0, 100.0));
    r.canvas.end_stroke(&r.gpu);
    assert!(update(&mut r, SMALL));
    assert_eq!(r.canvas.memory_use().undo_steps, 2);
    // Its memory is kept for going on with it.
    let tiles = r.canvas.memory_use().gpu_tiles;
    update(&mut r, SMALL);
    assert_eq!(r.canvas.memory_use().gpu_tiles, tiles);

    r.canvas.begin_stroke(&r.gpu, INK);
    dab(&mut r, vec2(500.0, 250.0));
    r.canvas.cancel_stroke();
    check(&mut r, true, "a cancelled stroke");
}

#[test]
fn another_document_with_the_same_layers_has_its_own() {
    let size = CanvasSize::new(600, 300);
    let mut r = renderer(size, 64);
    let layer = r.canvas.layers().active().id;
    block(&mut r, layer, (0, 0), (600, 300), RED);
    r.canvas.add_layer(&r.gpu).unwrap();
    stroke(&mut r, vec2(100.0, 100.0));
    update(&mut r, SMALL);
    assert_eq!(r.previews().count(), 2);

    r.canvas = GpuCanvas::new(&r.gpu, size, budget(64));
    r.canvas.load_layers(LayerStack::default());
    block(&mut r, layer, (0, 0), (600, 300), HALF_GREEN);
    // The other layer is forgotten even if no picture is wanted.
    assert!(r.update_previews(SMALL, &[]).changed);
    assert_eq!(r.previews().count(), 1);
    check(&mut r, true, "another document");
    let shown = r.preview_pixels(layer).unwrap();
    assert_near(pixel(&shown, 50, 20), HALF_GREEN, "new paint");

    r.canvas = GpuCanvas::new(&r.gpu, size, budget(64));
    assert!(update(&mut r, SMALL));
    assert_eq!(r.previews().count(), 0, "it is empty");
}

#[test]
fn full_memory_does_not_matter() {
    let size = CanvasSize::new(512, 512);
    let mut r = renderer(size, 4);
    let layer = r.canvas.layers().active().id;
    block(&mut r, layer, (0, 0), (512, 512), RED);
    assert_eq!(r.canvas.memory_use().gpu_tiles, 4);
    assert!(update(&mut r, (48, 48)));
    let shown = r.preview_pixels(layer).unwrap();
    assert!(shown.1.chunks(4).all(|p| p == RED));
    assert!(!r.canvas.take_ran_out());
}

#[test]
fn many_layers_take_several_frames() {
    let mut r = renderer(CanvasSize::new(600, 300), 256);
    while r.canvas.add_layer(&r.gpu).is_some() {
        let active = r.canvas.layers().active().id;
        block(&mut r, active, (300, 100), (400, 200), RED);
    }
    let mut layers = ids(&r);
    layers.reverse();
    let progress = r.update_previews(SMALL, &layers);
    assert!(progress.changed && progress.more);
    let done = r.previews().count();
    assert!((1..=8).contains(&done), "{done} at once");
    assert!(r.previews().all(|(id, _)| layers[..done].contains(&id)));
    update(&mut r, SMALL);
    assert_eq!(r.previews().count(), 127);

    // So does a single large one.
    let mut r = renderer(CanvasSize::new(4096, 4096), 300);
    let layer = r.canvas.layers().active().id;
    block(&mut r, layer, (0, 0), (4096, 4096), RED);
    let progress = r.update_previews((96, 96), &[layer]);
    assert!(progress.more && !progress.changed);
    assert!(update(&mut r, (96, 96)));
    let shown = r.preview_pixels(layer).unwrap();
    assert!(shown.1.chunks(4).all(|p| p[0] >= 253 && p[3] >= 253));
}
