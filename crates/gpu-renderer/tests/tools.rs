//! Selecting, filling, moving and mirroring.

use brush_engine::{Brush, Dab, Effects, Paint, Stroke, StrokePoint};
use core_engine::{CanvasSize, Combine, Selection, TileCoord, TileId, ViewTransform};
use glam::{Affine2, Vec2, vec2};
use gpu_renderer::{GpuContext, LiftError, Mark, Renderer, TileBudget, wgpu};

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

fn flat(r: &mut Renderer) -> Vec<u8> {
    r.canvas.flat_pixels(&r.gpu).unwrap()
}

fn at(pixels: &[u8], x: usize, y: usize) -> [u8; 3] {
    let i = (y * SIZE.width as usize + x) * 4;
    [pixels[i], pixels[i + 1], pixels[i + 2]]
}

const WHITE: [u8; 3] = [255; 3];

fn boxed(left: f32, top: f32, right: f32, bottom: f32) -> Selection {
    Selection::rectangle(SIZE, vec2(left, top), vec2(right, bottom)).unwrap()
}

/// Different everywhere, with partly covered pixels, and nothing in the middle column of tiles'
/// lower row.
fn paint_all(r: &mut Renderer) {
    let layer = r.canvas.layers().active().id;
    for coord in SIZE.tiles().filter(|c| (c.x, c.y) != (1, 1)) {
        let pixels: Vec<u8> = (0..256 * 256u32)
            .flat_map(|i| {
                let (x, y) = (i % 256 + coord.x * 256, i / 256 + coord.y * 256);
                let a = if x / 40 % 3 == 0 { 100 } else { 255 };
                let c = |v: u32| (v % 256 * a / 255) as u8;
                [c(x), c(y * 2), c(x / 3 + y), a as u8]
            })
            .collect();
        let id = TileId { layer, coord };
        r.canvas.write_tile(&r.gpu, id, &pixels).unwrap();
    }
}

fn line(from: Vec2, to: Vec2) -> Vec<Dab> {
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
    dabs
}

#[test]
fn strokes_stay_inside_the_selection() {
    let mut r = renderer(64);
    r.canvas
        .select(&r.gpu, Some(boxed(100.0, 0.0, 280.0, 300.0)));
    r.canvas.begin_stroke(&r.gpu, RED);
    r.canvas
        .add_dabs(&line(vec2(20.0, 150.0), vec2(580.0, 150.0)));
    r.canvas.end_stroke(&r.gpu);
    let p = flat(&mut r);
    assert_eq!([at(&p, 99, 150), at(&p, 280, 150)], [WHITE; 2]);
    assert_eq!([at(&p, 100, 150), at(&p, 279, 150)], [[255, 0, 0]; 2]);
    // The last column of tiles was not even touched.
    assert_eq!(r.canvas.tile_count(), 2);
    // Selecting is a step of its own.
    assert!(r.canvas.undo(&r.gpu) && r.canvas.selection().is_some());
    assert!(r.canvas.undo(&r.gpu) && r.canvas.selection().is_none());
    assert!(r.canvas.redo(&r.gpu) && r.canvas.selection().is_some());
    assert!(r.canvas.redo(&r.gpu));
    assert_eq!(flat(&mut r), p);
}

#[test]
fn a_fill_stops_at_lines_and_the_selection() {
    let mut r = renderer(64);
    r.canvas.begin_stroke(&r.gpu, RED);
    r.canvas
        .add_dabs(&line(vec2(300.0, -50.0), vec2(300.0, 350.0)));
    r.canvas.end_stroke(&r.gpu);
    let blue = Paint {
        color: [0.0, 0.0, 1.0],
        ..RED
    };
    let area = r.canvas.flood(&r.gpu, vec2(50.0, 50.0), 0.1).unwrap();
    r.canvas.add_layer(&r.gpu);
    r.canvas.select(&r.gpu, Some(boxed(0.0, 0.0, 600.0, 200.0)));
    r.canvas.fill(&r.gpu, &blue, area.unwrap()).unwrap();
    let p = flat(&mut r);
    assert_eq!([at(&p, 0, 0), at(&p, 270, 199)], [[0, 0, 255]; 2]);
    assert_eq!([at(&p, 340, 50), at(&p, 50, 200)], [WHITE; 2]);
    assert_eq!(at(&p, 300, 50), [255, 0, 0]);
    // No white is left between the fill and the line.
    for x in 270..300 {
        assert!(at(&p, x, 100)[1] < 40, "{:?} at {x}", at(&p, x, 100));
    }
    assert_eq!(r.canvas.flood(&r.gpu, vec2(700.0, 5.0), 0.1).unwrap(), None);
}

#[test]
fn selected_paint_can_be_deleted_copied_and_cut() {
    let mut r = renderer(128);
    paint_all(&mut r);
    let before = flat(&mut r);
    let circle: Vec<_> = (0..64)
        .map(|i| {
            vec2(280.0, 140.0) + Vec2::from_angle(i as f32 / 64.0 * std::f32::consts::TAU) * 130.0
        })
        .collect();
    let circle = Selection::polygon(SIZE, &circle).unwrap();
    r.canvas.select(&r.gpu, Some(circle.clone()));

    r.canvas.erase_selected(&r.gpu).unwrap();
    let deleted = flat(&mut r);
    assert_eq!(at(&deleted, 280, 140), WHITE);
    assert_eq!(at(&deleted, 20, 20), at(&before, 20, 20));
    assert!(r.canvas.undo(&r.gpu));
    assert_eq!(flat(&mut r), before);

    // What was cut is what is missing below.
    assert_eq!(r.canvas.copy_selected(&r.gpu, true), Ok(true));
    let below = r.canvas.layers().layers()[0].id;
    r.canvas
        .edit_layers(&r.gpu, |s| s.get_mut(below).unwrap().visible = false);
    let only_cut = flat(&mut r);
    for (x, y) in [(20, 20), (280, 140), (500, 100)] {
        let inside = circle.at(x, y) == 255;
        let (x, y) = (x as usize, y as usize);
        let expected = if inside { at(&before, x, y) } else { WHITE };
        assert_eq!(at(&only_cut, x, y), expected, "{x} {y}");
    }
    assert!(r.canvas.undo(&r.gpu) && r.canvas.undo(&r.gpu));
    assert_eq!(flat(&mut r), before);
    assert_eq!(r.canvas.copy_selected(&r.gpu, false), Ok(true));
    r.canvas
        .edit_layers(&r.gpu, |s| s.get_mut(below).unwrap().visible = false);
    assert_eq!(flat(&mut r), only_cut);

    // An empty layer has nothing to copy.
    r.canvas.add_layer(&r.gpu);
    assert_eq!(r.canvas.copy_selected(&r.gpu, true), Ok(false));
}

/// The copy lies between a layer and what is clipped to it.
#[test]
fn a_copy_of_a_part_changes_nothing_around_it() {
    let mut r = renderer(128);
    paint_all(&mut r);
    let base = r.canvas.layers().active().id;
    r.canvas.add_layer(&r.gpu);
    let shade = r.canvas.layers().active().id;
    r.canvas
        .edit_layers(&r.gpu, |s| s.get_mut(shade).unwrap().clip = true);
    let everywhere = boxed(0.0, 0.0, 600.0, 300.0);
    let paint = Brush::default().paint([0.0, 0.6, 0.1], false);
    r.canvas.fill(&r.gpu, &paint, everywhere).unwrap();
    let before = flat(&mut r);
    r.canvas.edit_layers(&r.gpu, |s| s.select(base));
    r.canvas
        .select(&r.gpu, Some(boxed(30.0, 40.0, 130.0, 90.0)));
    assert_eq!(r.canvas.copy_selected(&r.gpu, false), Ok(true));
    let copied = flat(&mut r);
    for (x, y) in [(20, 60), (135, 60), (80, 30), (80, 95), (550, 250)] {
        assert_eq!(at(&copied, x, y), at(&before, x, y), "{x} {y}");
    }
    assert!(r.canvas.undo(&r.gpu));
    assert!(flat(&mut r) == before);
}

#[test]
fn moving_takes_the_pixels_along_exactly() {
    let mut r = renderer(128);
    paint_all(&mut r);
    let before = flat(&mut r);
    r.canvas
        .select(&r.gpu, Some(boxed(30.0, 40.0, 130.0, 90.0)));
    assert_eq!(
        r.canvas.begin_move(&r.gpu),
        Ok([vec2(30.0, 40.0), vec2(130.0, 90.0)])
    );
    // Places on the way there leave nothing behind.
    for offset in [vec2(400.0, 200.0), vec2(0.3, 7.7), vec2(230.0, 60.0)] {
        r.canvas.set_move(Affine2::from_translation(offset));
        r.canvas.flush_move(&r.gpu);
    }
    r.canvas.end_move(&r.gpu, true);
    assert!(r.canvas.selection().is_none());
    let moved = flat(&mut r);
    for y in (0..300).step_by(7) {
        for x in (0..600).step_by(7) {
            let inside = |l, t| (l..l + 100).contains(&x) && (t..t + 50).contains(&y);
            // Partly covered paint shows what is below it, so only look at the rest.
            if inside(260, 100) && (x - 230) / 40 % 3 != 0 {
                let got = at(&moved, x, y);
                assert_eq!(got, at(&before, x - 230, y - 60), "{x} {y}");
            } else if inside(30, 40) {
                assert_eq!(at(&moved, x, y), WHITE, "{x} {y}");
            } else if !inside(260, 100) {
                assert_eq!(at(&moved, x, y), at(&before, x, y), "{x} {y}");
            }
        }
    }
    assert!(r.canvas.undo(&r.gpu) && r.canvas.selection().is_some());
    assert_eq!(flat(&mut r), before);
    assert!(r.canvas.redo(&r.gpu) && r.canvas.selection().is_none());
    assert_eq!(flat(&mut r), moved);
}

#[test]
fn moves_can_be_taken_back_and_scale_and_turn() {
    let mut r = renderer(128);
    assert_eq!(r.canvas.begin_move(&r.gpu), Err(LiftError::Empty));
    r.canvas
        .fill(&r.gpu, &RED, boxed(100.0, 100.0, 140.0, 120.0))
        .unwrap();
    let before = flat(&mut r);
    let steps = r.canvas.memory_use().undo_steps;
    let center = vec2(120.0, 110.0);
    let around = |a: Affine2| {
        Affine2::from_translation(vec2(300.0, 150.0)) * a * Affine2::from_translation(-center)
    };
    let quarter = std::f32::consts::FRAC_PI_2;
    for keep in [false, true] {
        assert_eq!(
            r.canvas.begin_move(&r.gpu),
            Ok([vec2(100.0, 100.0), vec2(140.0, 120.0)])
        );
        let change = Affine2::from_scale_angle_translation(Vec2::splat(4.0), quarter, Vec2::ZERO);
        r.canvas.set_move(around(change));
        r.canvas.flush_move(&r.gpu);
        r.canvas.end_move(&r.gpu, keep);
        assert_eq!(flat(&mut r) == before, !keep);
    }
    assert_eq!(r.canvas.memory_use().undo_steps, steps + 1);
    // 160 x 80, standing upright now.
    let p = flat(&mut r);
    let red = [255, 0, 0];
    assert_eq!([at(&p, 262, 72), at(&p, 337, 227)], [red; 2]);
    assert_eq!([at(&p, 257, 150), at(&p, 300, 67)], [WHITE; 2]);
    assert_eq!(at(&p, 120, 110), WHITE);

    // Shrinking averages, instead of leaving out pixels.
    r.canvas.begin_move(&r.gpu).unwrap();
    let small = Affine2::from_scale(Vec2::splat(0.1));
    r.canvas.set_move(
        Affine2::from_translation(vec2(300.0, 150.0))
            * small
            * Affine2::from_translation(vec2(-300.0, -150.0)),
    );
    r.canvas.end_move(&r.gpu, true);
    let p = flat(&mut r);
    let sum: u32 = (0..300 * 600)
        .map(|i| 255 - at(&p, i % 600, i / 600)[1] as u32)
        .sum();
    assert!((sum as f32 / 255.0 - 128.0).abs() < 3.0, "{sum}");
}

#[test]
fn painting_puts_down_what_is_being_moved() {
    let mut r = renderer(128);
    r.canvas
        .fill(&r.gpu, &RED, boxed(10.0, 10.0, 60.0, 60.0))
        .unwrap();
    r.canvas.begin_move(&r.gpu).unwrap();
    r.canvas
        .set_move(Affine2::from_translation(vec2(300.0, 0.0)));
    let p = flat(&mut r);
    assert!(!r.canvas.is_moving());
    assert_eq!([at(&p, 30, 30), at(&p, 330, 30)], [WHITE, [255, 0, 0]]);
}

#[test]
fn the_canvas_can_be_mirrored_both_ways() {
    for vertical in [false, true] {
        let mut r = renderer(128);
        paint_all(&mut r);
        // A second layer that shares its tiles, and a third with a single one.
        let id = r.canvas.layers().active().id;
        r.canvas.duplicate_layer(&r.gpu, id);
        let two_layers = flat(&mut r);
        r.canvas.add_layer(&r.gpu);
        r.canvas
            .fill(&r.gpu, &RED, boxed(590.0, 280.0, 600.0, 300.0))
            .unwrap();
        r.canvas.select(&r.gpu, Some(boxed(0.0, 0.0, 50.0, 60.0)));
        let before = flat(&mut r);
        r.canvas.flip(&r.gpu, vertical).unwrap();
        let after = flat(&mut r);
        for y in 0..300 {
            for x in 0..600 {
                let (fx, fy) = if vertical { (x, 299 - y) } else { (599 - x, y) };
                assert_eq!(at(&after, x, y), at(&before, fx, fy), "{x} {y}");
            }
        }
        let selection = r.canvas.selection().unwrap();
        let there = if vertical { (5, 295) } else { (595, 5) };
        assert_eq!(selection.at(there.0, there.1), 255);
        // Together with steps from before.
        assert!(r.canvas.undo(&r.gpu));
        assert_eq!(flat(&mut r), before);
        assert!(r.canvas.undo(&r.gpu) && r.canvas.undo(&r.gpu));
        assert_eq!(flat(&mut r), two_layers);
        for _ in 0..3 {
            assert!(r.canvas.redo(&r.gpu));
        }
        assert_eq!(flat(&mut r), after);
    }
}

#[test]
fn without_memory_nothing_is_mirrored() {
    let mut r = renderer(9);
    paint_all(&mut r);
    let id = r.canvas.layers().active().id;
    r.canvas.add_layer(&r.gpu);
    r.canvas
        .fill(&r.gpu, &RED, boxed(0.0, 0.0, 600.0, 200.0))
        .unwrap();
    r.canvas.select_layer(&r.gpu, id);
    let tiles = r.canvas.tile_count();
    let coord = TileCoord { x: 0, y: 0 };
    assert!(r.canvas.flip(&r.gpu, false).is_err());
    assert_eq!(r.canvas.tile_count(), tiles);
    assert!(r.canvas.take_ran_out());
    let blank = vec![0; 256 * 256 * 4];
    // The tile was not lost.
    r.canvas
        .write_tile(&r.gpu, TileId { layer: id, coord }, &blank)
        .unwrap();
    assert_eq!(r.canvas.tile_count(), tiles);
}

#[test]
fn the_edge_of_the_selection_and_marks_are_shown() {
    let mut r = renderer(64);
    let mut view = ViewTransform {
        pan: Vec2::ZERO,
        zoom: 1.0,
        rotation: 0.0,
        mirrored: false,
    };
    let screen = (SIZE.width, SIZE.height);
    let plain = r.render_to_pixels(screen, &view, false);
    let a = boxed(100.0, 50.0, 400.0, 250.0);
    let hole = boxed(150.0, 100.0, 300.0, 200.0);
    let ring = Selection::combine(Some(&a), Some(&hole), Combine::Subtract);
    r.canvas.select(&r.gpu, ring);
    let shown = r.render_to_pixels(screen, &view, false);
    let changed = |shown: &[u8]| {
        let pairs = shown.chunks(4).zip(plain.chunks(4));
        pairs.filter(|(a, b)| a != b).count()
    };
    // Every other stripe is as white as the paper.
    let count = changed(&shown);
    assert!((600..1700).contains(&count), "{count}");
    assert_ne!(shown, plain);
    // It does not become part of the picture.
    assert!(flat(&mut r).iter().all(|v| *v == 255));

    r.canvas.select(&r.gpu, None);
    let mark = Mark {
        from: vec2(100.0, 100.0),
        to: vec2(200.0, 100.0),
        width: 4.0,
        color: Some([0.0, 0.0, 1.0, 1.0]),
    };
    r.canvas.set_marks(&r.gpu, &[mark], 1.5);
    view.mirror(Vec2::new(600.0, 300.0));
    let shown = r.render_to_pixels(screen, &view, false);
    assert_eq!(at(&shown, 450, 100), [0, 0, 255]);
    assert_eq!(at(&shown, 150, 100), WHITE);
    assert_eq!(changed(&shown), 104 * 4);
    r.canvas.set_marks(&r.gpu, &[], 1.5);
    assert_eq!(changed(&r.render_to_pixels(screen, &view, false)), 0);
}
