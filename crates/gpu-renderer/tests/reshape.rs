//! Cropping and resizing the whole canvas.

use brush_engine::{Brush, Effects, Paint, Stroke, StrokePoint};
use core_engine::{CanvasSize, LayerId, Selection, TileCoord, TileId};
use glam::{Affine2, IVec2, Vec2, ivec2, vec2};
use gpu_renderer::{GpuContext, Renderer, TileBudget, wgpu};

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

fn renderer_of(size: CanvasSize, gpu_tiles: u32, undo_gpu_tiles: usize) -> Renderer {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let gpu = GpuContext::new(instance, None).expect("these tests need a GPU adapter");
    let budget = TileBudget {
        gpu_tiles,
        undo_gpu_tiles,
        undo_ram_bytes: 256 << 20,
    };
    Renderer::new(gpu, size, budget)
}

fn renderer(gpu_tiles: u32) -> Renderer {
    renderer_of(SIZE, gpu_tiles, 64)
}

/// Different everywhere, with partly covered pixels.
fn pattern(x: i32, y: i32) -> [u8; 4] {
    let a = if x / 40 % 3 == 0 { 100 } else { 255 };
    let c = |v: i32| (v % 256 * a / 255) as u8;
    [c(x), c(y * 2), c(x / 3 + y), a as u8]
}

/// Set the pixels of a layer, by their place on the canvas. Whole tiles are filled, so there
/// is something beyond the edge as well.
fn put(r: &mut Renderer, layer: LayerId, color: impl Fn(i32, i32) -> [u8; 4]) {
    for coord in r.canvas.size().tiles() {
        let [left, top] = coord.origin().map(|v| v as i32);
        let pixels: Vec<u8> = (0..256 * 256)
            .flat_map(|i| color(left + i % 256, top + i / 256))
            .collect();
        let id = TileId { layer, coord };
        r.canvas.write_tile(&r.gpu, id, &pixels).unwrap();
    }
}

fn active(r: &Renderer) -> LayerId {
    r.canvas.layers().active().id
}

/// The premultiplied pixels of a layer, row by row, and those that must not be there because
/// they are outside of the canvas.
fn read(r: &mut Renderer, layer: LayerId) -> Vec<[u8; 4]> {
    let size = r.canvas.size();
    let mut out = vec![[0; 4]; (size.width * size.height) as usize];
    let mut snapshot = r.canvas.snapshot(&r.gpu);
    while snapshot.tiles_left() > 0 {
        for (id, pixels) in r.canvas.read_snapshot(&r.gpu, &mut snapshot, true) {
            if id.layer != layer {
                continue;
            }
            let [left, top] = id.coord.origin();
            assert!(left < size.width && top < size.height, "{id:?} is outside");
            for (i, pixel) in pixels.as_chunks::<4>().0.iter().enumerate() {
                let (x, y) = (left + i as u32 % 256, top + i as u32 / 256);
                if x < size.width && y < size.height {
                    out[(y * size.width + x) as usize] = *pixel;
                }
            }
        }
    }
    r.canvas.drop_snapshot(snapshot);
    out
}

fn expect_cropped(r: &mut Renderer, layer: LayerId, origin: IVec2) {
    let size = r.canvas.size();
    let pixels = read(r, layer);
    for (i, pixel) in pixels.iter().enumerate() {
        let to = ivec2(i as i32 % size.width as i32, i as i32 / size.width as i32);
        let from = to + origin;
        let inside = from.cmpge(IVec2::ZERO).all() && from.cmplt(ivec2(600, 300)).all();
        let wanted = if inside {
            pattern(from.x, from.y)
        } else {
            [0; 4]
        };
        assert_eq!(*pixel, wanted, "{to} after cropping at {origin}");
    }
}

fn stroke(r: &mut Renderer, from: Vec2, to: Vec2) {
    let mut brush = Brush::presets().remove(0);
    brush.size = 40.0;
    let mut stroke = Stroke::new(brush, 1);
    let mut dabs = Vec::new();
    for i in 0..=20 {
        let point = StrokePoint {
            pos: from.lerp(to, i as f32 / 20.0),
            pressure: 1.0,
            tilt: 0.0,
            azimuth: 0.0,
            time: i as f64 * 0.01,
            speed: 0.0,
        };
        stroke.push(point, &mut dabs);
    }
    stroke.finish(&mut dabs);
    r.canvas.begin_stroke(&r.gpu, RED);
    r.canvas.add_dabs(&dabs);
    r.canvas.end_stroke(&r.gpu);
}

#[test]
fn cropping_moves_whole_pixels() {
    let mut r = renderer(64);
    let layer = active(&r);
    put(&mut r, layer, pattern);
    let before = read(&mut r, layer);
    let cases = [
        // Inside, at odd places.
        (ivec2(37, 21), (333, 201)),
        // Larger on all sides.
        (ivec2(-45, -300), (900, 701)),
        // Smaller here and larger there.
        (ivec2(301, -77), (555, 257)),
        // By whole tiles, both ways.
        (ivec2(256, 0), (344, 300)),
        (ivec2(-256, -512), (1024, 1024)),
        // Only the right and the bottom.
        (ivec2(0, 0), (700, 400)),
        (ivec2(0, 0), (1, 1)),
        // The same size, somewhere else.
        (ivec2(-3, 5), (600, 300)),
        // Nothing of it is left.
        (ivec2(700, 0), (100, 100)),
    ];
    for (origin, (width, height)) in cases {
        let revision = r.canvas.revision();
        let size = CanvasSize::new(width, height);
        r.canvas.crop(&r.gpu, origin, size).unwrap();
        assert_eq!(r.canvas.size(), size);
        assert!(r.canvas.revision() > revision);
        assert_eq!(
            r.canvas.take_reshaped(),
            Some(Affine2::from_translation(-origin.as_vec2()))
        );
        expect_cropped(&mut r, layer, origin);
        // What the screen shows is not older than that.
        assert_eq!(
            r.canvas.flat_pixels(&r.gpu).unwrap().len(),
            (width * height * 4) as usize
        );
        assert!(r.canvas.undo(&r.gpu));
        assert_eq!(r.canvas.size(), SIZE);
        assert!(read(&mut r, layer) == before, "undoing {origin}");
        assert!(r.canvas.redo(&r.gpu));
        assert_eq!(r.canvas.size(), size);
        expect_cropped(&mut r, layer, origin);
        assert!(r.canvas.undo(&r.gpu));
        let back = Affine2::from_translation(origin.as_vec2());
        assert_eq!(r.canvas.take_reshaped(), Some(back));
    }
}

#[test]
fn what_was_cropped_away_does_not_come_back() {
    let mut r = renderer(64);
    let layer = active(&r);
    put(&mut r, layer, pattern);
    r.canvas
        .crop(&r.gpu, ivec2(0, 0), CanvasSize::new(100, 90))
        .unwrap();
    r.canvas.crop(&r.gpu, ivec2(0, 0), SIZE).unwrap();
    let pixels = read(&mut r, layer);
    for (i, pixel) in pixels.iter().enumerate() {
        let (x, y) = (i as i32 % 600, i as i32 / 600);
        let wanted = if x < 100 && y < 90 {
            pattern(x, y)
        } else {
            [0; 4]
        };
        assert_eq!(*pixel, wanted, "{x} {y}");
    }
}

#[test]
fn a_larger_canvas_can_be_drawn() {
    let mut r = renderer(200);
    let size = CanvasSize::new(2000, 1500);
    r.canvas.crop(&r.gpu, ivec2(-100, -100), size).unwrap();
    let layer = active(&r);
    put(&mut r, layer, |_, _| [255, 0, 0, 255]);
    let pixels = r.picture((400, 300), true).wait(&r.gpu);
    // The same as on a canvas that had this size from the beginning.
    let mut r = renderer_of(size, 200, 64);
    let layer = active(&r);
    put(&mut r, layer, |_, _| [255, 0, 0, 255]);
    assert!(pixels == r.picture((400, 300), true).wait(&r.gpu));
    let red = pixels.chunks(4).filter(|p| *p == [255, 0, 0, 255]).count();
    assert!(red >= 398 * 298, "{red}");
}

#[test]
fn layers_go_on_sharing_tiles() {
    let mut r = renderer(200);
    let layer = active(&r);
    put(&mut r, layer, pattern);
    let copy = r.canvas.duplicate_layer(&r.gpu, layer).unwrap();
    let used = r.canvas.memory_use().gpu_tiles;
    r.canvas
        .crop(&r.gpu, ivec2(13, 13), CanvasSize::new(500, 250))
        .unwrap();
    assert_eq!(r.canvas.memory_use().gpu_tiles, used + 2);
    expect_cropped(&mut r, layer, ivec2(13, 13));
    expect_cropped(&mut r, copy, ivec2(13, 13));
    r.canvas.resize(&r.gpu, CanvasSize::new(250, 125)).unwrap();
    assert_eq!(r.canvas.memory_use().gpu_tiles, used + 3);
    // One of them can still be changed without the other.
    let before = read(&mut r, layer);
    stroke(&mut r, vec2(20.0, 60.0), vec2(200.0, 60.0));
    assert!(read(&mut r, copy) != before);
    assert!(read(&mut r, layer) == before);
}

#[test]
fn a_flat_colour_stays_flat() {
    let mut r = renderer(400);
    let layer = active(&r);
    for color in [[255; 4], [200, 100, 3, 255], [77, 12, 0, 77], [1, 1, 1, 1]] {
        put(&mut r, layer, |_, _| color);
        for (width, height) in [
            (300, 150),
            (1200, 600),
            (601, 299),
            (257, 1023),
            (16, 16),
            (599, 2000),
        ] {
            let size = CanvasSize::new(width, height);
            r.canvas.resize(&r.gpu, size).unwrap();
            assert_eq!(r.canvas.size(), size);
            let pixels = read(&mut r, layer);
            let wrong = pixels.iter().position(|p| *p != color);
            assert_eq!(wrong, None, "{color:?} at {width} x {height}");
            assert!(r.canvas.undo(&r.gpu));
        }
    }
}

#[test]
fn a_gradient_stays_in_its_place() {
    let mut r = renderer(400);
    let layer = active(&r);
    // Brighter by a quarter for each pixel, but never beyond what fits.
    let value = |x: f32, y: f32| 20.0 + x * 0.25 + y * 0.25;
    put(&mut r, layer, |x, y| {
        let v = value(x as f32 + 0.5, y as f32 + 0.5).min(255.0) as u8;
        [v, v, v, 255]
    });
    for (width, height) in [(300, 150), (1200, 600), (777, 333), (401, 130)] {
        r.canvas
            .resize(&r.gpu, CanvasSize::new(width, height))
            .unwrap();
        let pixels = read(&mut r, layer);
        let (sx, sy) = (600.0 / width as f32, 300.0 / height as f32);
        for (i, [v, _, _, a]) in pixels.iter().enumerate() {
            let (x, y) = (i as u32 % width, i as u32 / width);
            let edge = x < 4 || y < 4 || x + 4 >= width || y + 4 >= height;
            let wanted = value((x as f32 + 0.5) * sx, (y as f32 + 0.5) * sy);
            // Cutting off the fraction took half a step on average.
            let off = *v as f32 + 0.5 - wanted;
            assert!(*a == 255 && (edge || off.abs() < 1.3), "{x} {y}: {off}");
        }
        assert!(r.canvas.undo(&r.gpu));
    }
}

#[test]
fn it_is_exact_if_one_side_stays() {
    let mut r = renderer(400);
    let layer = active(&r);
    // Rows of tiles are not touched by scaling across.
    put(&mut r, layer, |_, y| pattern(y, y));
    let before = read(&mut r, layer);
    r.canvas.resize(&r.gpu, CanvasSize::new(1111, 300)).unwrap();
    let after = read(&mut r, layer);
    for y in 0..300 {
        let row = &after[y * 1111..][..1111];
        assert!(row.iter().all(|p| *p == before[y * 600]), "row {y}");
    }
}

#[test]
fn thin_lines_and_soft_edges_survive() {
    let mut r = renderer(400);
    let layer = active(&r);
    // White paint on nothing, with lines right next to where tiles meet.
    let on = |v: i32| (253..259).contains(&v) || v % 50 == 0;
    put(&mut r, layer, |x, y| {
        if on(x) || on(y) { [255; 4] } else { [0; 4] }
    });
    let ink = |pixels: &[[u8; 4]]| pixels.iter().map(|p| p[3] as f64).sum::<f64>();
    let before = ink(&read(&mut r, layer));
    for (width, height) in [(300, 150), (1200, 600), (430, 215)] {
        r.canvas
            .resize(&r.gpu, CanvasSize::new(width, height))
            .unwrap();
        let pixels = read(&mut r, layer);
        // No dark or bright fringes: white stays white however much of it there is.
        assert!(pixels.iter().all(|[r, g, b, a]| r == a && g == a && b == a));
        let scale = (width * height) as f64 / (600.0 * 300.0);
        let change = ink(&pixels) / (before * scale);
        assert!((0.93..1.1).contains(&change), "{width}: {change}");
        // The line that crosses tiles is there from one end to the other.
        let at = (256 * width / 600) as usize;
        for y in 0..height as usize {
            assert!(pixels[y * width as usize + at][3] > 240, "row {y}");
        }
        assert!(r.canvas.undo(&r.gpu));
    }
}

#[test]
fn undo_goes_through_changes_of_the_size() {
    let mut r = renderer_of(SIZE, 160, 8);
    let first = active(&r);
    put(&mut r, first, pattern);
    type Step = fn(&mut Renderer);
    let steps: [Step; 14] = [
        |r| stroke(r, vec2(20.0, 150.0), vec2(580.0, 290.0)),
        |r| {
            let all = r.canvas.size();
            let some = Selection::rectangle(all, vec2(50.0, 50.0), vec2(580.0, 200.0));
            r.canvas.select(&r.gpu, some);
        },
        |r| {
            r.canvas
                .crop(&r.gpu, ivec2(100, -20), CanvasSize::new(300, 200))
                .unwrap();
        },
        |r| stroke(r, vec2(0.0, 0.0), vec2(300.0, 200.0)),
        |r| assert!(r.canvas.add_layer(&r.gpu).is_some()),
        |r| r.canvas.flip(&r.gpu, false).unwrap(),
        |r| {
            r.canvas.resize(&r.gpu, CanvasSize::new(900, 600)).unwrap();
        },
        |r| stroke(r, vec2(0.0, 500.0), vec2(890.0, 20.0)),
        |r| r.canvas.flip(&r.gpu, true).unwrap(),
        |r| {
            let lowest = r.canvas.layers().layers()[0].id;
            assert!(r.canvas.remove_layer(&r.gpu, lowest));
        },
        |r| {
            let all = r.canvas.size();
            let some = Selection::rectangle(all, vec2(5.0, 5.0), vec2(800.0, 300.0));
            r.canvas.select(&r.gpu, some);
        },
        |r| {
            r.canvas
                .crop(&r.gpu, ivec2(-256, -256), CanvasSize::new(1000, 1000))
                .unwrap();
        },
        |r| {
            let red = Selection::all(r.canvas.size());
            r.canvas.fill(&r.gpu, &RED, red).unwrap();
        },
        |r| {
            r.canvas.resize(&r.gpu, CanvasSize::new(100, 100)).unwrap();
        },
    ];
    let mut states = vec![whole(&mut r)];
    for step in &steps {
        step(&mut r);
        states.push(whole(&mut r));
        // Some of it goes to RAM on the way.
        while r.canvas.maintain(&r.gpu) {
            std::thread::yield_now();
        }
    }
    for _ in 0..2 {
        for (i, wanted) in states.iter().enumerate().rev().skip(1) {
            assert!(r.canvas.undo(&r.gpu), "undoing step {i}");
            assert!(whole(&mut r) == *wanted, "undoing step {i}");
        }
        assert!(!r.canvas.undo(&r.gpu));
        for (i, wanted) in states.iter().enumerate().skip(1) {
            assert!(r.canvas.redo(&r.gpu), "step {i} again");
            assert!(whole(&mut r) == *wanted, "step {i} again");
        }
        assert!(!r.canvas.redo(&r.gpu));
    }
}

/// Four different layers of six tiles each.
fn four_layers(r: &mut Renderer) -> Vec<LayerId> {
    for i in 0..4 {
        if i > 0 {
            r.canvas.add_layer(&r.gpu).unwrap();
        }
        let layer = active(r);
        put(r, layer, |x, y| pattern(x + i * 7, y));
    }
    r.canvas.layers().layers().iter().map(|l| l.id).collect()
}

#[test]
fn all_layers_together_need_not_fit_twice() {
    // Room for the picture, one more layer, and a bit.
    let mut r = renderer(34);
    let layers = four_layers(&mut r);
    let before: Vec<_> = layers.iter().map(|id| read(&mut r, *id)).collect();
    let steps = r.canvas.memory_use().undo_steps;
    let size = CanvasSize::new(590, 290);
    r.canvas.crop(&r.gpu, ivec2(5, 5), size).unwrap();
    r.canvas.resize(&r.gpu, CanvasSize::new(595, 280)).unwrap();
    assert_eq!(r.canvas.memory_use().undo_steps, steps + 2);
    assert!(r.canvas.memory_use().undo_ram_bytes > 0);
    for _ in 0..2 {
        assert!(r.canvas.undo(&r.gpu) && r.canvas.undo(&r.gpu));
        assert_eq!(r.canvas.size(), SIZE);
        for (id, before) in layers.iter().zip(&before) {
            assert!(read(&mut r, *id) == *before);
        }
        assert!(r.canvas.redo(&r.gpu));
        assert_eq!(r.canvas.size(), size);
        let first = read(&mut r, layers[0]);
        assert_eq!(first[0], pattern(5, 5));
        assert!(r.canvas.redo(&r.gpu));
    }
    assert!(!r.canvas.take_ran_out());
}

#[test]
fn without_memory_the_size_stays() {
    let mut r = renderer(28);
    let layers = four_layers(&mut r);
    stroke(&mut r, vec2(50.0, 50.0), vec2(90.0, 90.0));
    let some = Selection::rectangle(SIZE, vec2(50.0, 50.0), vec2(500.0, 200.0));
    r.canvas.select(&r.gpu, some);
    // Something to do again, which must not be lost.
    stroke(&mut r, vec2(50.0, 90.0), vec2(90.0, 90.0));
    assert!(r.canvas.undo(&r.gpu));
    let before: Vec<_> = layers.iter().map(|id| read(&mut r, *id)).collect();
    let (revision, steps) = (r.canvas.revision(), r.canvas.memory_use().undo_steps);
    assert!(r.canvas.resize(&r.gpu, CanvasSize::new(1200, 600)).is_err());
    assert!(r.canvas.take_ran_out());
    let larger = CanvasSize::new(610, 600);
    assert!(r.canvas.crop(&r.gpu, ivec2(-9, -9), larger).is_err());
    assert_eq!(r.canvas.size(), SIZE);
    assert_eq!(r.canvas.take_reshaped(), None);
    assert_eq!(r.canvas.revision(), revision);
    assert_eq!(r.canvas.memory_use().undo_steps, steps);
    assert!(r.canvas.selection().is_some());
    for (id, before) in layers.iter().zip(&before) {
        assert!(read(&mut r, *id) == *before);
    }
    // Neither was a single tile of memory.
    assert!(r.canvas.redo(&r.gpu));
    while r.canvas.undo(&r.gpu) {}
    assert_eq!(r.canvas.memory_use().undo_steps, 0);
    assert_eq!(r.canvas.size(), SIZE);
}

#[test]
fn a_snapshot_keeps_the_old_size() {
    let mut r = renderer(64);
    let layer = active(&r);
    put(&mut r, layer, pattern);
    let mut snapshot = r.canvas.snapshot(&r.gpu);
    r.canvas.resize(&r.gpu, CanvasSize::new(100, 50)).unwrap();
    let mut seen = 0;
    while snapshot.tiles_left() > 0 {
        for (id, pixels) in r.canvas.read_snapshot(&r.gpu, &mut snapshot, true) {
            let TileCoord { x, y } = id.coord;
            assert_eq!(pixels[..4], pattern(x as i32 * 256, y as i32 * 256));
            seen += 1;
        }
    }
    r.canvas.drop_snapshot(snapshot);
    assert_eq!(seen, 6);
}

type Whole = (CanvasSize, Option<Selection>, Vec<(LayerId, Vec<[u8; 4]>)>);

/// Everything that undo has to bring back.
fn whole(r: &mut Renderer) -> Whole {
    let ids: Vec<_> = r.canvas.layers().layers().iter().map(|l| l.id).collect();
    let layers = ids.into_iter().map(|id| (id, read(r, id))).collect();
    let selection = r.canvas.selection().map(|s| (**s).clone());
    assert!(
        selection
            .as_ref()
            .is_none_or(|s| s.size() == r.canvas.size())
    );
    (r.canvas.size(), selection, layers)
}

#[test]
fn any_order_of_steps_can_be_undone() {
    let (mut refused, mut done) = (0, 0);
    for seed in 0..12u64 {
        let mut state = seed * 7919 + 1;
        let mut random = |below: i32| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((state >> 33) % below as u64) as i32
        };
        // Some have hardly any room.
        let mut r = renderer_of(SIZE, 26 + 12 * (seed as u32 % 4), 4);
        let first = active(&r);
        put(&mut r, first, pattern);
        let mut states = vec![whole(&mut r)];
        let mut now = 0;
        for step in 0..45 {
            let before = r.canvas.memory_use().undo_steps;
            let CanvasSize { width, height } = r.canvas.size();
            let (w, h) = (width as i32, height as i32);
            let what = random(14);
            let ok = match what {
                0 | 1 => {
                    let origin = ivec2(random(w + 300) - 300, random(h + 300) - 300);
                    let size = CanvasSize::new(1 + random(800) as u32, 1 + random(500) as u32);
                    r.canvas.crop(&r.gpu, origin, size).is_ok()
                }
                2 => {
                    let size = CanvasSize::new(1 + random(800) as u32, 1 + random(500) as u32);
                    r.canvas.resize(&r.gpu, size).is_ok()
                }
                3 => r.canvas.flip(&r.gpu, random(2) == 0).is_ok(),
                4 => r.canvas.add_layer(&r.gpu).is_some(),
                5 => {
                    let id = active(&r);
                    r.canvas.duplicate_layer(&r.gpu, id).is_some()
                }
                6 => {
                    let id = active(&r);
                    r.canvas.merge_down(&r.gpu, id).is_ok()
                }
                7 => {
                    let id = active(&r);
                    r.canvas.remove_layer(&r.gpu, id)
                }
                8 => {
                    let from = vec2(random(w) as f32, random(h) as f32);
                    let some = Selection::rectangle(r.canvas.size(), from, from + 200.0);
                    r.canvas.select(&r.gpu, some);
                    true
                }
                9 => {
                    let all = Selection::all(r.canvas.size());
                    r.canvas.fill(&r.gpu, &RED, all).is_ok()
                }
                10 | 11 => {
                    let at = |a: i32, b: i32| vec2(a as f32, b as f32);
                    let (from, to) = (at(random(w), random(h)), at(random(w), random(h)));
                    stroke(&mut r, from, to);
                    // Whatever could be painted is there.
                    r.canvas.take_ran_out();
                    true
                }
                _ => {
                    let redo = what == 13;
                    let worked = if redo {
                        r.canvas.redo(&r.gpu)
                    } else {
                        r.canvas.undo(&r.gpu)
                    };
                    if worked {
                        now = if redo { now + 1 } else { now - 1 };
                    }
                    assert!(
                        whole(&mut r) == states[now],
                        "{seed}: step {step}, redo: {redo}, worked: {worked}"
                    );
                    continue;
                }
            };
            let here = whole(&mut r);
            let steps = r.canvas.memory_use().undo_steps;
            if !ok {
                refused += 1;
                assert!(
                    here == states[now],
                    "{seed}: step {step}, {what} was refused"
                );
                assert_eq!(steps, before);
            } else if steps > before {
                done += 1;
                now += 1;
                states.truncate(now);
                states.push(here);
            } else {
                assert!(
                    here == states[now],
                    "{seed}: step {step}, {what} is no step"
                );
            }
            while r.canvas.maintain(&r.gpu) {
                std::thread::yield_now();
            }
        }
        while now > 0 {
            assert!(r.canvas.undo(&r.gpu), "{seed}: back to {}", now - 1);
            now -= 1;
            assert!(whole(&mut r) == states[now], "{seed}: back to {now}");
        }
        for (i, wanted) in states.iter().enumerate().skip(1) {
            assert!(r.canvas.redo(&r.gpu), "{seed}: {i} again");
            assert!(whole(&mut r) == *wanted, "{seed}: {i} again");
        }
    }
    println!("{done} steps, {refused} refused");
    assert!(refused > 5 && done > 100);
}

#[test]
fn mirroring_says_where_everything_went() {
    let mut r = renderer(64);
    let across = Affine2::from_scale_angle_translation(vec2(-1.0, 1.0), 0.0, vec2(600.0, 0.0));
    let over = Affine2::from_scale_angle_translation(vec2(1.0, -1.0), 0.0, vec2(0.0, 300.0));
    assert_eq!(SIZE, CanvasSize::new(600, 300));
    for (vertical, change) in [(false, across), (true, over)] {
        r.canvas.flip(&r.gpu, vertical).unwrap();
        assert_eq!(r.canvas.take_reshaped(), Some(change));
        assert!(r.canvas.undo(&r.gpu));
        assert_eq!(r.canvas.take_reshaped(), Some(change));
        assert!(r.canvas.redo(&r.gpu));
        assert_eq!(r.canvas.take_reshaped(), Some(change));
    }
    // Several at once are one change.
    r.canvas.flip(&r.gpu, false).unwrap();
    r.canvas
        .crop(&r.gpu, ivec2(10, 20), CanvasSize::new(100, 100))
        .unwrap();
    let both = Affine2::from_translation(vec2(-10.0, -20.0)) * across;
    assert_eq!(r.canvas.take_reshaped(), Some(both));
}
