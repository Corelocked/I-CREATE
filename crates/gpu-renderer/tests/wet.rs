//! Brushes inside of brushes, wet edges, and paint that mixes with what is there already.

use brush_engine::{
    Brush, Dab, DabKind, DualMode, Follow, Second, Stroke, StrokePoint, TipImage, mix_colors,
    sample_tips,
};
use core_engine::{CanvasSize, Selection, TileId, ViewTransform};
use glam::{Affine2, Vec2, vec2};
use gpu_renderer::{GpuContext, Renderer, TileBudget, wgpu};
use std::sync::Arc;
use std::time::{Duration, Instant};

const SIZE: CanvasSize = CanvasSize {
    width: 600,
    height: 300,
};
const BLUE: [f32; 3] = [0.2, 0.4, 0.8];

fn renderer_of(size: CanvasSize, gpu_tiles: u32) -> Renderer {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let gpu = GpuContext::new(instance, None).expect("these tests need a GPU adapter");
    let budget = TileBudget {
        gpu_tiles,
        undo_gpu_tiles: 16,
        undo_ram_bytes: 64 << 20,
    };
    let mut r = Renderer::new(gpu, size, budget);
    r.canvas
        .edit_layers(&r.gpu, |layers| layers.background.visible = false);
    r.canvas.commit_edit();
    r
}

fn renderer() -> Renderer {
    renderer_of(SIZE, 64)
}

fn flat(r: &mut Renderer) -> Vec<u8> {
    r.canvas.flat_pixels(&r.gpu).unwrap()
}

fn at(pixels: &[u8], x: u32, y: u32) -> [u8; 4] {
    let i = ((y * SIZE.width + x) * 4) as usize;
    pixels[i..i + 4].try_into().unwrap()
}

/// What each pixel of the layer is, premultiplied.
fn put(r: &mut Renderer, pixel: impl Fn(u32, u32) -> [u8; 4]) {
    let layer = r.canvas.layers().active().id;
    for coord in r.canvas.size().tiles() {
        let [left, top] = coord.origin();
        let pixels: Vec<u8> = (0..256 * 256)
            .flat_map(|i| pixel(left + i % 256, top + i / 256))
            .collect();
        if pixels.iter().any(|v| *v != 0) {
            let id = TileId { layer, coord };
            r.canvas.write_tile(&r.gpu, id, &pixels).unwrap();
        }
    }
}

/// Strong colours next to each other, half covered in places, and holes without a tile.
fn motley(x: u32, y: u32) -> [u8; 4] {
    if x > 512 || (x / 30 + y / 50).is_multiple_of(5) {
        return [0; 4];
    }
    let a = if y.is_multiple_of(80) { 128 } else { 255 };
    match (x / 20 + y / 35) % 4 {
        0 => [a, 0, 0, a],
        1 => [0, a / 2, 0, a],
        2 => [a, a, 0, a],
        _ => [0, 0, a / 3, a],
    }
}

fn points(count: usize) -> Vec<StrokePoint> {
    (0..=count)
        .map(|i| {
            let t = i as f32 / count as f32;
            StrokePoint {
                pos: vec2(40.0 + 500.0 * t, 150.0 + (t * 11.0).sin() * 90.0),
                pressure: 0.5 + 0.5 * (t * 7.0).sin(),
                tilt: 0.2,
                azimuth: t,
                time: i as f64 * 0.008,
                speed: 0.0,
            }
        })
        .collect()
}

fn dabs(brush: &Brush, points: &[StrokePoint]) -> Vec<Dab> {
    let mut stroke = Stroke::new(brush.clone(), 3);
    let mut dabs = Vec::new();
    points.iter().for_each(|p| stroke.push(*p, &mut dabs));
    stroke.finish(&mut dabs);
    dabs
}

fn line(brush: &Brush, from: Vec2, to: Vec2) -> Vec<Dab> {
    let points: Vec<_> = (0..=20)
        .map(|i| StrokePoint {
            pos: from.lerp(to, i as f32 / 20.0),
            pressure: 1.0,
            tilt: 0.0,
            azimuth: 0.0,
            time: i as f64 * 0.01,
            speed: 0.0,
        })
        .collect();
    dabs(brush, &points)
}

fn draw(r: &mut Renderer, brush: &Brush, dabs: &[Dab]) {
    r.canvas.begin_stroke(&r.gpu, brush.paint(BLUE, false));
    r.canvas.add_dabs(dabs);
    r.canvas.end_stroke(&r.gpu);
}

fn soft() -> Brush {
    Brush {
        size: 60.0,
        hardness: 0.3,
        flow: 0.4,
        min_size: 1.0,
        ..Brush::default()
    }
}

/// Everything that is new, on its own and together.
fn brushes() -> Vec<Brush> {
    let tip = Some(Arc::new(sample_tips().remove(2).1));
    let mut all = Brush::presets().split_off(Brush::FIRST_PRESETS);
    all.push(Brush {
        name: "all at once".into(),
        mixing: 0.8,
        wet_edges: 0.6,
        drying: 0.6,
        scatter: 0.5,
        count: 2,
        taper_start: 1.0,
        taper_end: 2.0,
        opacity: 0.8,
        second: Some(Second {
            mode: DualMode::Darken,
            tip,
            size: 0.4,
            follow: Follow::Stroke,
            ..Second::default()
        }),
        ..soft()
    });
    all.push(Brush {
        name: "edges".into(),
        wet_edges: 1.0,
        ..soft()
    });
    all.push(Brush {
        name: "burn".into(),
        second: Some(Second {
            mode: DualMode::Burn,
            size: 2.0,
            ..Second::default()
        }),
        taper_end: 3.0,
        ..soft()
    });
    all
}

/// With a mirror image, as with symmetry.
fn mirrored(dabs: &[Dab]) -> Vec<Dab> {
    let mirror = Affine2::from_scale_angle_translation(vec2(-1.0, 1.0), 0.0, vec2(600.0, 0.0));
    let both = |dab: &Dab| {
        [
            *dab,
            Dab {
                copy: 1,
                ..dab.moved(&mirror)
            },
        ]
    };
    dabs.iter().flat_map(both).collect()
}

#[test]
fn frames_make_no_difference() {
    let points = points(50);
    for brush in brushes() {
        let mut results = Vec::new();
        for (every, copies) in [
            (1, false),
            (7, false),
            (1000, false),
            (3, true),
            (1000, true),
        ] {
            let mut r = renderer();
            put(&mut r, motley);
            r.canvas.begin_stroke(&r.gpu, brush.paint(BLUE, false));
            let mut stroke = Stroke::new(brush.clone(), 3);
            let repeat = |dabs: Vec<Dab>| if copies { mirrored(&dabs) } else { dabs };
            for part in points.chunks(every) {
                let mut dabs = Vec::new();
                part.iter().for_each(|p| stroke.push(*p, &mut dabs));
                r.canvas.add_dabs(&repeat(dabs));
                let mut tail = Vec::new();
                stroke.clone().finish(&mut tail);
                r.canvas.set_tail(repeat(tail));
                r.canvas.flush_stroke(&r.gpu);
            }
            let mut dabs = Vec::new();
            stroke.finish(&mut dabs);
            r.canvas.add_dabs(&repeat(dabs));
            r.canvas.end_stroke(&r.gpu);
            results.push((copies, flat(&mut r)));
        }
        for pair in results.windows(2).filter(|p| p[0].0 == p[1].0) {
            assert!(pair[0].1 == pair[1].1, "{}", brush.name);
        }
        assert!(results[0].1 != results[4].1, "{}", brush.name);
    }
}

#[test]
fn the_tail_looks_real_and_leaves_no_trace() {
    let points = points(50);
    for brush in brushes() {
        let all = dabs(&brush, &points);
        // Not in the middle of what belongs together.
        let cut = all.len() / 2;
        let mut r = renderer();
        put(&mut r, motley);
        draw(&mut r, &brush, &all[..cut]);
        let half = flat(&mut r);
        r.canvas.undo(&r.gpu);
        draw(&mut r, &brush, &all);
        let whole = flat(&mut r);
        r.canvas.undo(&r.gpu);

        r.canvas.begin_stroke(&r.gpu, brush.paint(BLUE, false));
        r.canvas.add_dabs(&all[..cut]);
        r.canvas.set_tail(all[cut..].to_vec());
        r.canvas.flush_stroke(&r.gpu);
        let view = ViewTransform {
            pan: Vec2::ZERO,
            zoom: 1.0,
            rotation: 0.0,
            mirrored: false,
        };
        let shown = r.render_to_pixels((600, 300), &view, false);
        r.canvas.end_stroke(&r.gpu);
        assert!(
            flat(&mut r) == half,
            "{}: the tail left a trace",
            brush.name
        );
        r.canvas.undo(&r.gpu);
        draw(&mut r, &brush, &all);
        assert!(flat(&mut r) == whole);
        let real = r.render_to_pixels((600, 300), &view, false);
        let worst = shown.iter().zip(&real).map(|(a, b)| a.abs_diff(*b)).max();
        assert!(worst <= Some(3), "{}: off by {worst:?}", brush.name);
    }
}

#[test]
fn long_shapes_can_be_all_tail() {
    let size = CanvasSize::new(2000, 400);
    let brush = Brush {
        size: 8.0,
        mixing: 0.6,
        ..Brush::default()
    };
    // Far more places to pick up paint than fit at once, for each of 24 copies.
    let row = |y: f32| line(&brush, vec2(10.0, y), vec2(1990.0, y));
    let copies = |dabs: Vec<Dab>| -> Vec<Dab> {
        let copy = |dab: &Dab, copy: u32| Dab {
            pos: dab.pos + Vec2::Y * 9.0 * copy as f32,
            copy,
            ..*dab
        };
        let all = dabs.iter().flat_map(|d| (0..24).map(move |i| copy(d, i)));
        all.collect()
    };
    let (first, last) = (copies(row(20.0)), copies(row(250.0)));
    let pattern = |x: u32, _: u32| {
        if (x / 100).is_multiple_of(2) {
            [255, 0, 0, 255]
        } else {
            [0; 4]
        }
    };
    let mut results = Vec::new();
    for with_tail in [false, true] {
        let mut r = renderer_of(size, 64);
        put(&mut r, pattern);
        r.canvas.begin_stroke(&r.gpu, brush.paint(BLUE, false));
        let (before, after) = first.split_at(first.len() / 2);
        r.canvas.add_dabs(before);
        if with_tail {
            r.canvas.set_tail([after, &last].concat());
            r.canvas.flush_stroke(&r.gpu);
        }
        r.canvas.add_dabs(after);
        r.canvas.end_stroke(&r.gpu);
        results.push(flat(&mut r));
    }
    assert!(results[0] == results[1]);
}

#[test]
fn a_second_brush_does_what_its_mode_says() {
    let second = Second {
        tip: Some(Arc::new(sample_tips().remove(1).1)),
        size: 0.6,
        ..Second::default()
    };
    let points = points(30);
    for mode in DualMode::ALL {
        let brush = Brush {
            second: Some(Second {
                mode,
                ..second.clone()
            }),
            ..soft()
        };
        let all = dabs(&brush, &points);
        let alone = |kind| -> Vec<Dab> {
            let of_kind = all.iter().filter(|d| d.kind == kind);
            let dab = |d: &Dab| Dab {
                kind: DabKind::Paint,
                ..*d
            };
            of_kind.map(dab).collect()
        };
        let mut r = renderer();
        let mut alpha = |brush: &Brush, dabs: &[Dab]| -> Vec<f32> {
            draw(&mut r, brush, dabs);
            let pixels = flat(&mut r);
            r.canvas.undo(&r.gpu);
            let alphas = pixels.iter().skip(3).step_by(4);
            alphas.map(|a| *a as f32 / 255.0).collect()
        };
        let first = alpha(&soft(), &alone(DabKind::Paint));
        let tip = Brush {
            tip: second.tip.clone(),
            ..Brush::default()
        };
        let other = alpha(&tip, &alone(DabKind::Second));
        let both = alpha(&brush, &all);
        let mut textured = 0;
        for (i, c) in both.iter().enumerate() {
            let wanted = mode.combine(first[i], other[i]);
            assert!((c - wanted).abs() < 0.02, "{mode:?}: {c}, not {wanted}");
            textured += ((c - first[i]).abs() > 0.2) as usize;
        }
        assert!(textured > 1000, "{mode:?}: {textured}");
    }
}

#[test]
fn on_an_empty_layer_it_is_just_the_colour() {
    for mixing in [0.3, 1.0] {
        let brush = Brush { mixing, ..soft() };
        let mut r = renderer();
        let path = line(&brush, vec2(-20.0, 100.0), vec2(620.0, 200.0));
        draw(&mut r, &brush, &path);
        let wet = flat(&mut r);
        r.canvas.undo(&r.gpu);
        draw(
            &mut r,
            &soft(),
            &line(&soft(), vec2(-20.0, 100.0), vec2(620.0, 200.0)),
        );
        let dry = flat(&mut r);
        // No grey or dark rims, however little paint there is.
        for (a, b) in wet.chunks(4).zip(dry.chunks(4)) {
            assert!(a[3].abs_diff(b[3]) <= 1, "{a:?} {b:?}");
            // Colours of faint pixels are less exact.
            let most = 2 + 255 / a[3].max(1) as u16;
            let off = a.iter().zip(b).map(|(a, b)| a.abs_diff(*b) as u16).max();
            assert!(off <= Some(most), "{a:?}, not {b:?}");
        }
        let middle = at(&wet, 300, 150);
        let near = middle.iter().zip([51u8, 102, 204, 255]);
        assert!(
            near.map(|(a, b)| a.abs_diff(b)).all(|off| off <= 1),
            "{middle:?}"
        );
    }
}

#[test]
fn rims_next_to_nothing_stay_clean() {
    // Yellow up to the middle. Its edge must not turn anything dark.
    let mut r = renderer();
    put(
        &mut r,
        |x, _| if x < 300 { [255, 255, 0, 255] } else { [0; 4] },
    );
    let brush = Brush {
        mixing: 1.0,
        flow: 1.0,
        hardness: 0.9,
        ..soft()
    };
    let path = line(&brush, vec2(200.0, 150.0), vec2(500.0, 150.0));
    r.canvas
        .begin_stroke(&r.gpu, brush.paint([1.0, 0.9, 0.9], false));
    r.canvas.add_dabs(&path);
    r.canvas.end_stroke(&r.gpu);
    let pixels = flat(&mut r);
    // It is dragged along, and slowly gives way to the colour of the brush.
    let blue: Vec<_> = (230..480).map(|x| at(&pixels, x, 150)[2]).collect();
    assert!(blue[0] < 10 && blue[90] > 20 && blue[240] > 215, "{blue:?}");
    assert!(blue.is_sorted_by(|a, b| *b + 2 >= *a), "{blue:?}");
    for pixel in pixels.chunks(4).filter(|p| p[3] > 0) {
        let most = 2 + 255 / pixel[3] as i32;
        let (red, green) = (pixel[0] as i32, pixel[1] as i32);
        assert!(red > 252 - most && green > 226 - most, "{pixel:?}");
    }
}

#[test]
fn colours_mix_as_much_as_they_are_told() {
    let there = [230u8, 180, 26];
    for mixing in [0.25, 0.5, 1.0] {
        let mut r = renderer();
        put(&mut r, |_, _| [there[0], there[1], there[2], 255]);
        let brush = Brush {
            mixing,
            flow: 1.0,
            ..soft()
        };
        draw(
            &mut r,
            &brush,
            &line(&brush, vec2(100.0, 150.0), vec2(500.0, 150.0)),
        );
        let wanted = mix_colors(BLUE, there.map(|v| v as f32 / 255.0), mixing);
        let got = at(&flat(&mut r), 300, 150);
        for (got, wanted) in got.iter().zip(wanted) {
            let off = (*got as f32 - wanted * 255.0).abs();
            assert!(off < 2.0, "{mixing}: {got}, not {}", wanted * 255.0);
        }
    }
}

#[test]
fn each_side_of_the_brush_has_its_own_colours() {
    // Along the line where red and green meet.
    for turned in [false, true] {
        let mut r = renderer();
        put(&mut r, |_, y| {
            if y < 150 {
                [255, 0, 0, 255]
            } else {
                [0, 255, 0, 255]
            }
        });
        let brush = Brush {
            mixing: 1.0,
            flow: 1.0,
            ..soft()
        };
        let (mut from, mut to) = (vec2(100.0, 150.0), vec2(500.0, 150.0));
        if turned {
            (from, to) = (to, from);
        }
        draw(&mut r, &brush, &line(&brush, from, to));
        let pixels = flat(&mut r);
        let (above, below) = (at(&pixels, 300, 135), at(&pixels, 300, 165));
        assert!(above[0] > 240 && above[1] < 15, "{above:?}");
        assert!(below[0] < 15 && below[1] > 240, "{below:?}");
    }
}

#[test]
fn colours_stay_on_their_side_from_the_start_and_when_turning_back() {
    let brush = Brush {
        mixing: 1.0,
        flow: 1.0,
        ..soft()
    };
    let (middle, right) = (vec2(300.0, 150.0), vec2(500.0, 150.0));
    let path = |corners: &[Vec2]| -> Vec<StrokePoint> {
        let legs = corners.windows(2);
        let spots = legs.flat_map(|leg| (0..20).map(move |i| leg[0].lerp(leg[1], i as f32 / 20.0)));
        let point = |(i, pos)| StrokePoint {
            pos,
            pressure: 1.0,
            tilt: 0.0,
            azimuth: 0.0,
            time: i as f64 * 0.01,
            speed: 0.0,
        };
        spots.enumerate().map(point).collect()
    };
    // Along the line where red and green meet, which is upright for the ones that go down.
    let down = [vec2(300.0, 50.0), vec2(300.0, 250.0)];
    for (name, corners, upright) in [
        ("left", vec![middle, vec2(100.0, 150.0)], false),
        ("down", down.to_vec(), true),
        ("back", vec![middle, right, middle, right, middle], false),
    ] {
        let mut r = renderer();
        put(&mut r, |x, y| {
            if (upright && x < 300) || (!upright && y < 150) {
                [255, 0, 0, 255]
            } else {
                [0, 255, 0, 255]
            }
        });
        draw(&mut r, &brush, &dabs(&brush, &path(&corners)));
        let pixels = flat(&mut r);
        for (i, pixel) in pixels.chunks(4).enumerate() {
            let (x, y) = (i as u32 % SIZE.width, i as u32 / SIZE.width);
            let side = if upright {
                x as i32 - 300
            } else {
                y as i32 - 150
            };
            if side.abs() < 12 {
                continue;
            }
            let (own, other) = if side < 0 { (0, 1) } else { (1, 0) };
            let clean = pixel[own] > 235 && pixel[other] < 40;
            assert!(clean, "{name}: {pixel:?} at {x}, {y}");
        }
    }
}

#[test]
fn dry_brushes_only_move_what_is_there() {
    let brush = Brush {
        mixing: 0.8,
        drying: 1.0,
        flow: 1.0,
        size: 40.0,
        ..soft()
    };
    let path = line(&brush, vec2(20.0, 150.0), vec2(580.0, 150.0));
    let mut r = renderer();
    draw(&mut r, &brush, &path);
    let pixels = flat(&mut r);
    assert_eq!(at(&pixels, 40, 150), [51, 102, 204, 255]);
    assert_eq!(at(&pixels, 300, 150)[3], 0, "nothing is left by then");
    r.canvas.undo(&r.gpu);
    put(
        &mut r,
        |x, _| if x > 400 { [255, 0, 0, 255] } else { [0; 4] },
    );
    draw(&mut r, &brush, &path);
    let [red, _, blue, alpha] = at(&flat(&mut r), 520, 150);
    assert!(red > 250 && blue < 5 && alpha == 255, "{red} {blue}");
}

#[test]
fn wet_edges_are_denser_than_what_is_between() {
    let brush = Brush {
        wet_edges: 1.0,
        ..soft()
    };
    let mut r = renderer();
    draw(
        &mut r,
        &brush,
        &line(&brush, vec2(100.0, 150.0), vec2(500.0, 150.0)),
    );
    let pixels = flat(&mut r);
    let across: Vec<_> = (118..=182).map(|y| at(&pixels, 300, y)[3]).collect();
    let (middle, rim) = (across[32], *across.iter().max().unwrap());
    assert!(middle < 120 && rim > 230, "{across:?}");
    assert!(across[0] == 0 && across[64] == 0);
}

#[test]
fn it_keeps_to_locked_paint_selections_and_masks() {
    let mut r = renderer();
    put(&mut r, motley);
    let before = flat(&mut r);
    let layer = r.canvas.layers().active().id;
    let path = |brush: &Brush| line(brush, vec2(-20.0, 150.0), vec2(620.0, 150.0));
    let alphas = |p: &[u8]| p.iter().skip(3).step_by(4).copied().collect::<Vec<_>>();
    for brush in brushes() {
        r.canvas.select(
            &r.gpu,
            Selection::rectangle(SIZE, vec2(300.0, 0.0), vec2(600.0, 300.0)),
        );
        draw(&mut r, &brush, &path(&brush));
        let after = flat(&mut r);
        assert!((0..300).all(|y| at(&after, 299, y) == at(&before, 299, y)));
        assert!(after != before, "{}", brush.name);
        assert!(r.canvas.undo(&r.gpu));
        r.canvas.select(&r.gpu, None);
        assert!(flat(&mut r) == before);

        r.canvas.edit_layers(&r.gpu, |layers| {
            layers.get_mut(layer).unwrap().lock_alpha = true;
        });
        draw(&mut r, &brush, &path(&brush));
        let after = flat(&mut r);
        assert!(alphas(&after) == alphas(&before) && after != before);
        r.canvas.undo(&r.gpu);
        r.canvas.undo(&r.gpu);

        // Black hides, whatever the colours are. There is nothing to mix it with.
        r.canvas.add_mask(&r.gpu, layer).unwrap();
        r.canvas.begin_stroke(&r.gpu, brush.paint([0.0; 3], false));
        r.canvas.add_dabs(&path(&brush));
        r.canvas.end_stroke(&r.gpu);
        let hidden = flat(&mut r);
        let less = alphas(&hidden)
            .iter()
            .zip(alphas(&before))
            .all(|(a, b)| *a <= b);
        assert!(less && hidden != before, "{}", brush.name);
        r.canvas.undo(&r.gpu);
        r.canvas.undo(&r.gpu);
        r.canvas.select_layer(&r.gpu, layer);
        assert!(flat(&mut r) == before, "{}", brush.name);
    }
}

#[test]
fn erasers_have_no_colours_to_mix() {
    let mut r = renderer();
    put(&mut r, motley);
    let wet = Brush {
        mixing: 1.0,
        wet_edges: 1.0,
        drying: 1.0,
        ..soft()
    };
    let mut erase = |brush: &Brush| {
        let brush = brush.clone().for_erasing();
        r.canvas.begin_stroke(&r.gpu, brush.paint(BLUE, true));
        r.canvas
            .add_dabs(&line(&brush, vec2(50.0, 150.0), vec2(550.0, 150.0)));
        r.canvas.end_stroke(&r.gpu);
        let pixels = flat(&mut r);
        r.canvas.undo(&r.gpu);
        pixels
    };
    assert!(erase(&wet) == erase(&soft()));
}

#[test]
fn running_out_of_memory_leaves_the_rest_as_it_was() {
    let mut r = renderer_of(SIZE, 9);
    put(&mut r, |_, _| [255, 0, 0, 255]);
    let before = flat(&mut r);
    for brush in brushes() {
        // Six tiles are there, and six would be needed.
        draw(&mut r, &brush, &dabs(&brush, &points(40)));
        r.canvas.undo(&r.gpu);
        assert!(flat(&mut r) == before, "{}", brush.name);
    }
    assert!(r.canvas.take_ran_out());
    assert_eq!(r.canvas.tile_count(), 6);
}

/// What they need beside the tiles is not part of the budget, and tablets end apps that take too
/// much.
#[test]
fn colours_are_not_mixed_on_too_many_tiles_at_once() {
    // 289 tiles.
    let size = CanvasSize::new(17 * 256, 17 * 256);
    let mut r = renderer_of(size, 900);
    let brush = Brush {
        size: 1000.0,
        mixing: 0.5,
        ..soft()
    };
    let all = |brush: &Brush| {
        let mut dabs = Vec::new();
        for y in 0..9 {
            let y = y as f32 * 512.0;
            dabs.extend(line(brush, vec2(0.0, y), vec2(4352.0, y)));
        }
        dabs
    };
    draw(&mut r, &brush, &all(&brush));
    assert!(r.canvas.take_stroke_cut(), "nobody is told");
    assert!(!r.canvas.take_ran_out(), "there is memory");
    assert_eq!(r.canvas.tile_count(), 256);
    assert!(r.canvas.undo(&r.gpu));
    assert_eq!(r.canvas.tile_count(), 0);
    let dry = Brush {
        mixing: 0.0,
        ..brush
    };
    draw(&mut r, &dry, &all(&dry));
    assert!(!r.canvas.take_ran_out() && !r.canvas.take_stroke_cut());
    assert_eq!(r.canvas.tile_count(), 289);
}

/// A shape is drawn again and again while it is pulled out, and only the last one counts.
#[test]
fn shapes_that_are_pulled_over_the_canvas_are_drawn_completely() {
    // 289 tiles. A stroke with colours can cover 256 of them, and there is no room for more than
    // 270 for the others.
    let size = CanvasSize::new(17 * 256, 17 * 256);
    for (mixing, gpu_tiles) in [(0.5, 900), (0.0, 270)] {
        let mut r = renderer_of(size, gpu_tiles);
        let brush = Brush {
            size: 300.0,
            mixing,
            ..soft()
        };
        let end = |y: f32| line(&brush, vec2(100.0, 100.0), vec2(4250.0, y));
        draw(&mut r, &brush, &end(4250.0));
        let direct = flat(&mut r);
        r.canvas.undo(&r.gpu);

        r.canvas.begin_stroke(&r.gpu, brush.paint(BLUE, false));
        for i in 0..9 {
            let y = 100.0 + 500.0 * i as f32;
            r.canvas
                .set_tail(line(&brush, vec2(100.0, y), vec2(4250.0, y)));
            r.canvas.flush_stroke(&r.gpu);
        }
        r.canvas.set_tail(Vec::new());
        r.canvas.add_dabs(&end(4250.0));
        r.canvas.end_stroke(&r.gpu);
        let warned = r.canvas.take_ran_out() || r.canvas.take_stroke_cut();
        assert!(!warned, "a false alarm with {mixing}");
        assert!(flat(&mut r) == direct, "a part is missing with {mixing}");
    }
}

/// Prints how long large strokes take: `cargo test -p gpu-renderer --test wet large -- --nocapture`
#[test]
fn large_strokes_are_fast_enough() {
    let size = CanvasSize::new(3000, 3000);
    let mut r = renderer_of(size, 700);
    // A processor that stands in for a GPU, as on hosted runners, says nothing about speed.
    if r.gpu.adapter.get_info().device_type == wgpu::DeviceType::Cpu {
        println!("skipped: there is no GPU to measure");
        return;
    }
    put(&mut r, motley);
    let plain = Brush {
        size: 600.0,
        spacing: 0.05,
        ..soft()
    };
    let wet = Brush {
        mixing: 0.6,
        wet_edges: 0.5,
        ..plain.clone()
    };
    let dual = Brush {
        second: Some(Second {
            tip: Some(Arc::new(TipImage::new(2, 2, &[255, 90, 30, 255]).unwrap())),
            ..Second::default()
        }),
        ..plain.clone()
    };
    let both = Brush {
        second: dual.second.clone(),
        ..wet.clone()
    };
    let brushes = [
        ("plain", plain),
        ("wet", wet),
        ("dual", dual),
        ("both", both),
    ];
    let mut best = [Duration::MAX; 4];
    for _ in 0..5 {
        for (i, (_, brush)) in brushes.iter().enumerate() {
            r.canvas.begin_stroke(&r.gpu, brush.paint(BLUE, false));
            let mut stroke = Stroke::new(brush.clone(), 3);
            r.gpu.wait_idle();
            let started = Instant::now();
            const FRAMES: u32 = 60;
            for i in 0..FRAMES {
                let t = i as f32 / FRAMES as f32;
                let mut dabs = Vec::new();
                let point = StrokePoint {
                    pos: vec2(300.0 + 2400.0 * t, 1500.0 + (t * 9.0).sin() * 900.0),
                    pressure: 1.0,
                    tilt: 0.0,
                    azimuth: 0.0,
                    time: i as f64 / 60.0,
                    speed: 0.0,
                };
                stroke.push(point, &mut dabs);
                r.canvas.add_dabs(&dabs);
                let mut tail = Vec::new();
                stroke.clone().finish(&mut tail);
                r.canvas.set_tail(tail);
                r.canvas.flush_stroke(&r.gpu);
                r.gpu.wait_idle();
            }
            best[i] = best[i].min(started.elapsed() / FRAMES);
            r.canvas.end_stroke(&r.gpu);
            r.canvas.undo(&r.gpu);
        }
    }
    for ((name, _), best) in brushes.iter().zip(best) {
        println!("{name}: {best:?} for each frame");
        assert!(best < Duration::from_millis(50), "{name}: {best:?}");
    }
}
