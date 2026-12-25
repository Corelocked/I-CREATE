//! Paint and pictures in perspective, or pulled like cloth.

use core_engine::{CanvasSize, Change, Distortion, Selection, TILE_SIZE, TileId};
use glam::{Affine2, Vec2, Vec2Swizzles, vec2};
use gpu_renderer::{GpuContext, LoadedPicture, Renderer, TileBudget, wgpu};

/// Not a whole number of tiles, on purpose.
const SIZE: CanvasSize = CanvasSize {
    width: 700,
    height: 600,
};
const WHITE: [u8; 4] = [255; 4];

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

fn picture(
    r: &Renderer,
    (width, height): (u32, u32),
    color: impl Fn(u32, u32) -> [u8; 4],
) -> LoadedPicture {
    let pixels: Vec<u8> = (0..width * height)
        .flat_map(|i| color(i % width, i / width))
        .collect();
    LoadedPicture::new(&r.gpu, width, height, &pixels).unwrap()
}

fn flat(r: &mut Renderer) -> Vec<u8> {
    r.canvas.flat_pixels(&r.gpu).unwrap()
}

/// What is in the picture while it is still being placed.
fn shown(r: &mut Renderer) -> Vec<u8> {
    let mut pixels = r.picture((SIZE.width, SIZE.height), true).wait(&r.gpu);
    // The edge of the canvas is a little soft.
    for (i, pixel) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = (i as u32 % SIZE.width, i as u32 / SIZE.width);
        if x == 0 || y == 0 || x + 1 == SIZE.width || y + 1 == SIZE.height {
            *pixel = WHITE;
        }
    }
    pixels
}

fn at(pixels: &[u8], x: u32, y: u32) -> [u8; 4] {
    let i = (y * SIZE.width + x) as usize * 4;
    pixels[i..i + 4].try_into().unwrap()
}

fn quad(corners: [(f32, f32); 4]) -> Distortion {
    Distortion::new(corners.map(Vec2::from)).unwrap()
}

/// The place that is shown at a position, looking for it from the nearest of many.
fn place_at(d: &Distortion, pos: Vec2) -> Option<Vec2> {
    let places = (0..=40 * 40).map(|i| vec2((i % 41) as f32, (i / 41) as f32) / 40.0);
    let mut place = places.min_by(|a, b| {
        let off = |p: &Vec2| d.at(*p).distance_squared(pos);
        off(a).total_cmp(&off(b))
    })?;
    let step = 1e-3;
    for _ in 0..40 {
        let here = d.at(place);
        if here.distance(pos) < 0.02 {
            break;
        }
        let across = (d.at(place + vec2(step, 0.0)) - here) / step;
        let down = (d.at(place + vec2(0.0, step)) - here) / step;
        let off = pos - here;
        let by = vec2(off.perp_dot(down), across.perp_dot(off)) / across.perp_dot(down);
        // Straight on from there may be far too much.
        let less = (0..12).map(|i| place + by * 0.5f32.powi(i));
        let less = less.map(|p| p.clamp(Vec2::splat(-0.01), Vec2::splat(1.01)));
        place = less
            .min_by(|a, b| d.at(*a).distance(pos).total_cmp(&d.at(*b).distance(pos)))
            .unwrap();
    }
    let inside = place.cmpge(Vec2::ZERO).all() && place.cmple(Vec2::ONE).all();
    (inside && d.at(place).distance(pos) < 0.05).then_some(place)
}

fn shapes() -> Vec<(&'static str, Distortion)> {
    // Across the borders of tiles, off the canvas, mirrored, and nearly at the horizon.
    let near = quad([
        (-90.0, 40.0),
        (640.0, 130.0),
        (560.0, 400.0),
        (100.0, 660.0),
    ]);
    let mirrored = quad([(600.0, 60.0), (90.0, 20.0), (40.0, 580.0), (400.0, 500.0)]);
    let deep = quad([(320.0, 60.0), (350.0, 60.0), (690.0, 590.0), (10.0, 590.0)]);
    let mut cloth = quad([(60.0, 60.0), (640.0, 60.0), (640.0, 540.0), (60.0, 540.0)]);
    for (point, by) in [
        (5, vec2(40.0, 30.0)),
        (3, vec2(-60.0, 50.0)),
        (14, vec2(0.0, -70.0)),
        (8, vec2(35.0, 0.0)),
    ] {
        cloth.pull(point, by);
    }
    let mut both = near;
    both.pull(6, vec2(-30.0, 25.0));
    both.pull(12, vec2(60.0, -60.0));
    vec![
        ("near", near),
        ("mirrored", mirrored),
        ("deep", deep),
        ("cloth", cloth),
        ("both", both),
    ]
}

#[test]
fn every_pixel_shows_what_belongs_there() {
    let mut r = renderer(64);
    // The colour says which place it is.
    let p = picture(&r, (256, 256), |x, y| [x as u8, y as u8, 255, 255]);
    let start = Affine2::from_scale(Vec2::splat(0.5));
    r.canvas.begin_picture(&r.gpu, &p, "a", start).unwrap();
    for (name, d) in shapes() {
        r.canvas.set_move(Change::Distorted(d));
        r.canvas.flush_move(&r.gpu);
        let pixels = shown(&mut r);
        let (mut inside, mut outside) = (0, 0);
        for y in (1..SIZE.height).step_by(7) {
            for x in (1..SIZE.width).step_by(7) {
                let pos = vec2(x as f32 + 0.5, y as f32 + 0.5);
                let [red, green, _, _] = at(&pixels, x, y);
                let places = [-1.5, 0.0, 1.5]
                    .into_iter()
                    .flat_map(|x| [-1.5, 0.0, 1.5].map(|y| place_at(&d, pos + vec2(x, y))));
                let places: Vec<_> = places.collect();
                if let Some(place) = places[4].filter(|_| places.iter().all(Option::is_some)) {
                    let wanted = place * 256.0 - 0.5;
                    // As far as the picture goes in half a pixel, and rounding.
                    let slack = 1.6;
                    let off = (vec2(red as f32, green as f32) - wanted).abs();
                    assert!(
                        off.max_element() <= slack,
                        "{name} {pos}: {red} {green}, not {wanted}"
                    );
                    inside += 1;
                } else if places.iter().all(Option::is_none) {
                    assert_eq!(at(&pixels, x, y), WHITE, "{name} {pos}");
                    outside += 1;
                }
            }
        }
        println!("{name}: {inside} inside, {outside} outside");
        assert!(inside > 1000 && outside > 400, "{name}: {inside} {outside}");
    }
}

#[test]
fn there_are_no_cracks_and_edges_are_soft() {
    let mut r = renderer(64);
    let p = picture(&r, (300, 200), |_, _| [0, 0, 0, 255]);
    let start = Affine2::from_scale(Vec2::splat(0.5));
    r.canvas.begin_picture(&r.gpu, &p, "a", start).unwrap();
    for (name, d) in shapes() {
        r.canvas.set_move(Change::Distorted(d));
        r.canvas.flush_move(&r.gpu);
        let pixels = shown(&mut r);
        let mut levels = [false; 256];
        let mut sum = 0.0;
        for y in 0..SIZE.height {
            for x in 0..SIZE.width {
                let gray = at(&pixels, x, y)[0];
                levels[gray as usize] = true;
                sum += 1.0 - gray as f64 / 255.0;
                let near = |i: i32| {
                    let pos = vec2(x as f32 + 0.5, y as f32 + 0.5);
                    pos + vec2((i % 3 - 1) as f32, (i / 3 - 1) as f32) * 1.5
                };
                // Any crack would be a little lighter.
                if gray > 0 && gray < 255 && x % 3 == 0 {
                    assert!(
                        (0..9).any(|i| place_at(&d, near(i)).is_none()),
                        "{name}: a hole at {x} {y}: {gray}"
                    );
                }
            }
        }
        let count = levels.iter().filter(|l| **l).count();
        assert!(count >= 12, "{name}: only {count} levels at the edges");
        assert!(sum > 10_000.0, "{name}: {sum}");
    }
    // As much of it as there should be, for one that is all on the canvas.
    let corners = [(50.3, 40.7), (600.1, 90.2), (520.6, 500.9), (120.4, 400.5)];
    r.canvas.set_move(Change::Distorted(quad(corners)));
    r.canvas.flush_move(&r.gpu);
    let pixels = shown(&mut r);
    let sum: f64 = pixels.chunks(4).map(|p| 1.0 - p[0] as f64 / 255.0).sum();
    let c = corners.map(Vec2::from);
    let area = (c[2] - c[0]).perp_dot(c[3] - c[1]) as f64 * 0.5;
    assert!((sum - area).abs() < area * 0.0005, "{sum}, not {area}");
}

#[test]
fn parts_that_stay_in_place_stay_sharp() {
    let mut r = renderer(64);
    let noise = |x: u32, y: u32| {
        let v = x.wrapping_mul(7919) ^ y.wrapping_mul(104_729);
        [
            (v % 256) as u8,
            (v / 7 % 256) as u8,
            (v / 13 % 256) as u8,
            255,
        ]
    };
    let p = picture(&r, (600, 500), noise);
    let place = Affine2::from_translation(vec2(20.0, 30.0));
    r.canvas.begin_picture(&r.gpu, &p, "a", place).unwrap();
    r.canvas.flush_move(&r.gpu);
    let before = shown(&mut r);
    let corners = Distortion::CORNERS.map(|c| c * vec2(600.0, 500.0) + vec2(20.0, 30.0));
    let mut d = Distortion::new(corners).unwrap();
    // The corner at the bottom right, which has no say about the other end.
    d.pull(15, vec2(20.0, 20.0));
    r.canvas.set_move(Change::Distorted(d));
    r.canvas.flush_move(&r.gpu);
    let after = shown(&mut r);
    for y in 31..190 {
        for x in 21..210 {
            for (a, b) in at(&before, x, y).into_iter().zip(at(&after, x, y)) {
                assert!(a.abs_diff(b) <= 2, "{x} {y}: {a} {b}");
            }
        }
    }
    assert_ne!(at(&before, 560, 480), at(&after, 560, 480));
    // Going back leaves nothing of it.
    r.canvas.set_move(place);
    r.canvas.flush_move(&r.gpu);
    assert!(shown(&mut r) == before);
}

#[test]
fn fine_patterns_stay_even_far_away() {
    let mut r = renderer(64);
    // Any pixel that is left out, or counted twice, would show.
    let checks = |x: u32, y: u32| {
        if (x + y).is_multiple_of(2) {
            [0, 0, 0, 255]
        } else {
            WHITE
        }
    };
    let p = picture(&r, (3000, 3000), checks);
    let start = Affine2::from_scale(Vec2::splat(0.1));
    r.canvas.begin_picture(&r.gpu, &p, "a", start).unwrap();
    for (name, d) in shapes() {
        r.canvas.set_move(Change::Distorted(d));
        r.canvas.flush_move(&r.gpu);
        let pixels = shown(&mut r);
        let mut count = 0;
        for y in (1..SIZE.height).step_by(5) {
            for x in (1..SIZE.width).step_by(9) {
                let pos = vec2(x as f32 + 0.5, y as f32 + 0.5);
                let around = [(-2.0, 0.0), (2.0, 0.0), (0.0, -2.0), (0.0, 2.0)];
                if around
                    .iter()
                    .all(|&(x, y)| place_at(&d, pos + vec2(x, y)).is_some())
                {
                    count += 1;
                    let gray = at(&pixels, x, y)[0];
                    assert!((100..=156).contains(&gray), "{name}: {gray} at {x} {y}");
                }
            }
        }
        assert!(count > 900, "{name}: {count}");
    }
}

fn paint_all(r: &mut Renderer) {
    let layer = r.canvas.layers().active().id;
    for coord in SIZE.tiles() {
        let [left, top] = coord.origin();
        let pixels: Vec<u8> = (0..TILE_SIZE * TILE_SIZE)
            .flat_map(|i| {
                let (x, y) = (left + i % TILE_SIZE, top + i / TILE_SIZE);
                [(x / 3) as u8, (y / 3) as u8, 90, 255]
            })
            .collect();
        let id = TileId { layer, coord };
        r.canvas.write_tile(&r.gpu, id, &pixels).unwrap();
    }
}

#[test]
fn a_selection_is_distorted_in_one_step_and_leaves_a_hole() {
    let mut r = renderer(128);
    paint_all(&mut r);
    let before = flat(&mut r);
    let boxed = Selection::rectangle(SIZE, vec2(100.0, 100.0), vec2(300.0, 300.0));
    r.canvas.select(&r.gpu, boxed);
    let steps = r.canvas.memory_use().undo_steps;
    let tiles = r.canvas.memory_use().gpu_tiles;
    let mut d = quad([(400.0, 50.0), (650.0, 90.0), (600.0, 260.0), (420.0, 280.0)]);
    d.pull(5, vec2(10.0, -20.0));
    for keep in [false, true] {
        r.canvas.begin_move(&r.gpu).unwrap();
        // Places on the way there leave nothing behind.
        for (_, other) in shapes() {
            r.canvas.set_move(Change::Distorted(other));
            r.canvas.flush_move(&r.gpu);
        }
        r.canvas
            .set_move(Affine2::from_translation(vec2(50.0, 200.0)));
        r.canvas.flush_move(&r.gpu);
        r.canvas.set_move(Change::Distorted(d));
        r.canvas.end_move(&r.gpu, keep);
        if !keep {
            assert!(flat(&mut r) == before);
            assert_eq!(r.canvas.memory_use().undo_steps, steps);
            assert!(r.canvas.selection().is_some());
        }
    }
    assert_eq!(r.canvas.memory_use().undo_steps, steps + 1);
    let after = flat(&mut r);
    assert!(r.canvas.selection().is_none());
    for y in (0..SIZE.height).step_by(9) {
        for x in (0..SIZE.width).step_by(9) {
            let pos = vec2(x as f32 + 0.5, y as f32 + 0.5);
            let around = [(-2.0, 0.0), (2.0, 0.0), (0.0, -2.0), (0.0, 2.0)];
            let on = around.map(|(x, y)| place_at(&d, pos + vec2(x, y)).is_some());
            if on.iter().all(|on| *on) {
                let from = place_at(&d, pos).unwrap() * 200.0 + 100.0;
                let got = at(&after, x, y);
                let off = vec2(got[0] as f32 - from.x / 3.0, got[1] as f32 - from.y / 3.0);
                assert!(off.abs().max_element() < 2.0, "{x} {y}: {off}");
            } else if on.iter().all(|on| !on) {
                let hole = (100..300).contains(&x) && (100..300).contains(&y);
                let wanted = if hole { WHITE } else { at(&before, x, y) };
                assert_eq!(at(&after, x, y), wanted, "{x} {y}");
            }
        }
    }
    assert!(r.canvas.undo(&r.gpu));
    assert!(flat(&mut r) == before && r.canvas.selection().is_some());
    assert!(r.canvas.redo(&r.gpu));
    assert!(flat(&mut r) == after);
    while r.canvas.undo(&r.gpu) {}
    // Only what the picture on the screen takes may be left besides.
    let used = r.canvas.memory_use();
    assert!(used.gpu_tiles <= tiles + used.undo_gpu_tiles, "{used:?}");
}

#[test]
fn folds_and_extreme_shapes_are_always_the_same() {
    let mut r = renderer(64);
    let clear = |x: u32, y: u32| [x as u8 / 2, y as u8 / 2, 60, 128];
    let p = picture(&r, (250, 250), clear);
    let start = Affine2::from_scale(Vec2::splat(0.5));
    r.canvas.begin_picture(&r.gpu, &p, "a", start).unwrap();
    let square = quad([
        (100.0, 100.0),
        (500.0, 100.0),
        (500.0, 500.0),
        (100.0, 500.0),
    ]);
    let mut folded = square;
    // The left side goes over the right one.
    for point in [0, 4, 8, 12] {
        folded.pull(point, vec2(550.0, 0.0));
    }
    let mut knot = square;
    let mut lost = square;
    let mut gone = square;
    for i in 0..Distortion::POINTS {
        let place = Distortion::place(i) * 400.0;
        knot.pull(
            i,
            vec2(place.y - place.x, place.x * (i % 3) as f32 - place.y),
        );
        lost.pull(i, vec2(1e9, -1e8) * (i % 2) as f32);
        gone.pull(i, vec2(300.0, 300.0) - place);
    }
    let huge = quad([(-9e4, -8e4), (9e4, -9e4), (8e4, 9e4), (-9e4, 7e4)]);
    let sliver = quad([(10.0, 10.0), (690.0, 590.0), (690.0, 590.4), (10.0, 10.4)]);
    let far = quad([
        (9000.0, 0.0),
        (9100.0, 0.0),
        (9100.0, 90.0),
        (9000.0, 100.0),
    ]);
    for d in [folded, knot, lost, gone, huge, sliver, far] {
        let mut first = None;
        for _ in 0..2 {
            r.canvas.set_move(Change::Distorted(d));
            r.canvas.flush_move(&r.gpu);
            let pixels = shown(&mut r);
            assert!(*first.get_or_insert_with(|| pixels.clone()) == pixels);
            r.canvas.set_move(start);
            r.canvas.flush_move(&r.gpu);
        }
        let first = first.unwrap();
        let painted = first.chunks(4).filter(|p| **p != WHITE).count();
        if d == folded {
            // Twice as much paint where it is on top of itself.
            let [once, twice] = [580, 330].map(|x| at(&first, x, 300)[2]);
            assert!(painted > 30_000 && twice < once);
        }
        // Pulled together to a point, or apart to threads, there is nothing to see.
        let hidden = [far, gone, lost].contains(&d);
        assert!(painted > 0 || hidden, "{painted}");
        assert!(painted == 0 || d != far, "{painted}");
        assert_eq!(painted == 698 * 598, d == huge, "{painted}");
    }
    // Something that is nowhere at all is not even tried.
    let nowhere = square.moved(Affine2::from_scale(Vec2::splat(f32::INFINITY)));
    let before = shown(&mut r);
    r.canvas.set_move(Change::Distorted(nowhere));
    r.canvas.flush_move(&r.gpu);
    assert!(shown(&mut r) == before);
    r.canvas.set_move(Change::Distorted(far));
    r.canvas.end_move(&r.gpu, true);
    assert_eq!(r.canvas.tile_count(), 0, "it is not on the canvas");
}

#[test]
fn only_tiles_that_show_something_take_memory() {
    let mut r = renderer(64);
    let p = picture(&r, (200, 200), |_, _| [255, 0, 0, 255]);
    let start = Affine2::from_scale(Vec2::splat(0.1));
    r.canvas.begin_picture(&r.gpu, &p, "a", start).unwrap();
    // Along the diagonal: the box around it is the whole canvas.
    let d = quad([(20.0, 5.0), (695.0, 580.0), (690.0, 590.0), (5.0, 20.0)]);
    r.canvas.set_move(Change::Distorted(d));
    r.canvas.end_move(&r.gpu, true);
    let count = r.canvas.tile_count();
    assert!((3..=7).contains(&count), "{count}");
    assert!(count < SIZE.tiles().count());
}

#[test]
fn without_room_nothing_of_a_picture_is_left() {
    // Enough for the layer below, and a small picture.
    let mut r = renderer(12);
    paint_all(&mut r);
    let before = flat(&mut r);
    let layers = r.canvas.layers().clone();
    let p = picture(&r, (200, 200), |_, _| [255, 0, 0, 255]);
    let small = Affine2::from_scale(Vec2::splat(0.5));
    let all = quad([(5.0, 0.0), (700.0, 0.0), (690.0, 600.0), (0.0, 600.0)]);
    r.canvas.begin_picture(&r.gpu, &p, "a", small).unwrap();
    r.canvas.flush_move(&r.gpu);
    r.canvas.set_move(Change::Distorted(all));
    r.canvas.flush_move(&r.gpu);
    r.canvas.end_move(&r.gpu, true);
    assert!(r.canvas.take_ran_out());
    assert_eq!(r.canvas.layers(), &layers);
    assert_eq!(r.canvas.memory_use().gpu_tiles, 9);
    assert!(flat(&mut r) == before);
    // Making it small again in time is enough.
    r.canvas.begin_picture(&r.gpu, &p, "a", small).unwrap();
    r.canvas.set_move(Change::Distorted(all));
    r.canvas.flush_move(&r.gpu);
    let corners = Distortion::CORNERS.map(|c| c * 120.0 + c.yx() * 9.0);
    r.canvas
        .set_move(Change::Distorted(Distortion::new(corners).unwrap()));
    r.canvas.end_move(&r.gpu, true);
    assert_eq!(r.canvas.layers().layers().len(), 2);
    assert_eq!(at(&flat(&mut r), 50, 50), [255, 0, 0, 255]);
}

#[test]
fn paint_comes_back_even_if_there_was_no_room_for_it() {
    let mut r = renderer(14);
    paint_all(&mut r);
    let before = flat(&mut r);
    let boxed = Selection::rectangle(SIZE, vec2(10.0, 10.0), vec2(200.0, 200.0));
    for keep in [false, true] {
        r.canvas.select(&r.gpu, boxed.clone());
        r.canvas.begin_move(&r.gpu).unwrap();
        for (_, d) in shapes() {
            r.canvas.set_move(Change::Distorted(d));
            r.canvas.flush_move(&r.gpu);
        }
        r.canvas.end_move(&r.gpu, keep);
        if keep {
            assert!(r.canvas.undo(&r.gpu));
        }
        assert!(flat(&mut r) == before, "{keep}");
    }
}
