//! Strokes, the provisional tail, and undo, checked pixel by pixel.

use brush_engine::{Brush, Dab, Effects, Paint, Stroke, StrokePoint};
use core_engine::{CanvasSize, ViewTransform};
use glam::Vec2;
use gpu_renderer::{GpuContext, Renderer, TileBudget, wgpu};
use std::time::{Duration, Instant};

const SIZE: CanvasSize = CanvasSize {
    width: 1024,
    height: 768,
};
const INK: Paint = Paint {
    // Exact in 8 bits, so results are not down to rounding.
    color: [0.2, 0.4, 0.8],
    opacity: 1.0,
    erase: false,
    tip: None,
    grain: None,
    sheet: None,
    effects: Effects::NONE,
};

fn renderer(gpu_tiles: u32, undo_gpu_tiles: usize, undo_ram_bytes: usize) -> Renderer {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let gpu = GpuContext::new(instance, None).expect("these tests need a GPU adapter");
    let budget = TileBudget {
        gpu_tiles,
        undo_gpu_tiles,
        undo_ram_bytes,
    };
    Renderer::new(gpu, SIZE, budget)
}

/// The canvas at 100%, on white paper.
fn pixels(r: &mut Renderer) -> Vec<u8> {
    let view = ViewTransform {
        pan: Vec2::ZERO,
        zoom: 1.0,
        rotation: 0.0,
        mirrored: false,
    };
    r.render_to_pixels((SIZE.width, SIZE.height), &view, false)
}

fn at(pixels: &[u8], x: u32, y: u32) -> [u8; 3] {
    let i = ((y * SIZE.width + x) * 4) as usize;
    [pixels[i], pixels[i + 1], pixels[i + 2]]
}

fn preset(name: &str) -> Brush {
    let mut presets = Brush::presets().into_iter();
    presets.find(|b| b.name == name).unwrap()
}

fn line(brush: Brush, from: Vec2, to: Vec2) -> Vec<Dab> {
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

fn draw(r: &mut Renderer, paint: Paint, dabs: &[Dab]) {
    r.canvas.begin_stroke(&r.gpu, paint);
    r.canvas.add_dabs(dabs);
    r.canvas.end_stroke(&r.gpu);
}

#[test]
fn stroke_covers_its_path_across_tiles_and_nothing_else() {
    let mut r = renderer(64, 32, 1 << 20);
    let dabs = line(
        preset("Ink"),
        Vec2::new(100.0, 256.0),
        Vec2::new(900.0, 256.0),
    );
    draw(&mut r, INK, &dabs);
    let p = pixels(&mut r);
    for x in 100..900 {
        for y in [247, 255, 256, 264] {
            assert_eq!(at(&p, x, y), [51, 102, 204], "gap at {x},{y}");
        }
        for y in [240, 271] {
            assert_eq!(at(&p, x, y), [255, 255, 255], "spill at {x},{y}");
        }
    }
    // Only the two rows of tiles that the line runs along.
    assert_eq!(r.canvas.tile_count(), 8);
}

#[test]
fn opacity_caps_the_whole_stroke_not_each_dab() {
    let mut r = renderer(64, 32, 1 << 20);
    let half = Paint {
        color: [0.0; 3],
        opacity: 0.5,
        erase: false,
        tip: None,
        grain: None,
        sheet: None,
        effects: Default::default(),
    };
    let there = line(
        preset("Ink"),
        Vec2::new(100.0, 100.0),
        Vec2::new(500.0, 100.0),
    );
    // Over itself twice within one stroke, split over several frames.
    r.canvas.begin_stroke(&r.gpu, half.clone());
    for part in there.chunks(50).chain(there.chunks(70)) {
        r.canvas.add_dabs(part);
        r.canvas.flush_stroke(&r.gpu);
    }
    r.canvas.end_stroke(&r.gpu);
    assert!((127..=128).contains(&at(&pixels(&mut r), 300, 100)[0]));
    // A second stroke does build up.
    draw(&mut r, half, &there);
    assert!((63..=65).contains(&at(&pixels(&mut r), 300, 100)[0]));
}

#[test]
fn the_tail_looks_real_and_leaves_no_trace() {
    let brush = preset("Pencil");
    let start = line(
        brush.clone(),
        Vec2::new(60.0, 60.0),
        Vec2::new(300.0, 200.0),
    );
    let rest = line(brush, Vec2::new(300.0, 200.0), Vec2::new(700.0, 600.0));

    let mut plain = renderer(64, 32, 1 << 20);
    draw(&mut plain, INK, &start);
    let without = pixels(&mut plain);
    let mut full = renderer(64, 32, 1 << 20);
    draw(&mut full, INK, &[start.clone(), rest.clone()].concat());
    let with = pixels(&mut full);

    let mut r = renderer(64, 32, 1 << 20);
    r.canvas.begin_stroke(&r.gpu, INK);
    r.canvas.add_dabs(&start);
    r.canvas.set_tail(rest.clone());
    r.canvas.flush_stroke(&r.gpu);
    let shown = pixels(&mut r);
    // Rounding differs by where the coverage is summed, nothing else may.
    let worst = shown.iter().zip(&with).map(|(a, b)| a.abs_diff(*b)).max();
    assert!(worst <= Some(1), "tail is off by {worst:?}");

    r.canvas.end_stroke(&r.gpu);
    assert!(pixels(&mut r) == without, "the tail left something behind");
    assert_eq!(
        r.canvas.memory_use().gpu_tiles,
        plain.canvas.memory_use().gpu_tiles
    );
}

#[test]
fn eraser_removes_paint_and_ignores_empty_tiles() {
    let mut r = renderer(64, 32, 1 << 20);
    let blank = pixels(&mut r);
    let erase = Paint { erase: true, ..INK };
    let path = line(preset("Ink"), Vec2::new(50.0, 50.0), Vec2::new(200.0, 50.0));
    draw(&mut r, erase.clone(), &path);
    assert_eq!(
        r.canvas.memory_use().undo_steps,
        0,
        "erasing nothing is no step"
    );
    draw(&mut r, INK, &path);
    let wide = line(
        Brush::eraser(),
        Vec2::new(20.0, 50.0),
        Vec2::new(230.0, 50.0),
    );
    draw(&mut r, erase, &wide);
    assert!(pixels(&mut r) == blank);
    assert!(r.canvas.undo(&r.gpu));
    assert_eq!(at(&pixels(&mut r), 120, 50), [51, 102, 204]);
}

#[test]
fn a_cancelled_stroke_never_happened() {
    let mut r = renderer(64, 32, 1 << 20);
    draw(
        &mut r,
        INK,
        &line(preset("Ink"), Vec2::splat(50.0), Vec2::splat(400.0)),
    );
    let (before, memory) = (pixels(&mut r), r.canvas.memory_use());
    r.canvas.begin_stroke(&r.gpu, INK);
    r.canvas.add_dabs(&line(
        preset("Airbrush"),
        Vec2::splat(400.0),
        Vec2::splat(20.0),
    ));
    r.canvas.flush_stroke(&r.gpu);
    assert!(pixels(&mut r) != before);
    r.canvas.cancel_stroke();
    assert!(pixels(&mut r) == before);
    assert_eq!(r.canvas.memory_use(), memory);
}

#[test]
fn two_hundred_undo_steps_within_budget() {
    // Room for the canvas and little else, so nearly all of undo has to live in RAM.
    let (gpu_tiles, undo_tiles, ram) = (40, 16, 32 << 20);
    let mut r = renderer(gpu_tiles, undo_tiles, ram);
    let mut states = vec![hash(&pixels(&mut r))];
    let mut seed = 7u32;
    let mut random = |max: u32| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        ((seed >> 8) % max) as f32
    };
    let presets = Brush::presets();
    for i in 0..200 {
        let mut brush = presets[i % presets.len()].clone();
        brush.size = brush.size.min(60.0);
        let from = Vec2::new(random(SIZE.width), random(SIZE.height));
        let to = from + Vec2::new(random(400) - 200.0, random(400) - 200.0);
        let paint = Paint {
            color: [
                random(256) / 255.0,
                random(256) / 255.0,
                random(256) / 255.0,
            ],
            opacity: 0.8,
            erase: i % 7 == 6,
            tip: None,
            grain: None,
            sheet: None,
            effects: Default::default(),
        };
        draw(&mut r, paint, &line(brush, from, to));
        // The background path in most steps, the forced one whenever that falls behind.
        r.canvas.maintain(&r.gpu);
        // Erasing where there is nothing is not a step.
        let steps = r.canvas.memory_use().undo_steps;
        assert!(steps >= states.len() - 1);
        if steps == states.len() {
            states.push(hash(&pixels(&mut r)));
        }
    }
    let settle = Instant::now();
    while r.canvas.maintain(&r.gpu) {
        assert!(settle.elapsed() < Duration::from_secs(10), "eviction hangs");
        std::thread::sleep(Duration::from_millis(1));
    }
    let memory = r.canvas.memory_use();
    assert!(memory.undo_steps >= 190, "{memory:?}");
    assert!(memory.gpu_tiles <= gpu_tiles as usize, "{memory:?}");
    assert!(memory.undo_gpu_tiles <= undo_tiles, "{memory:?}");
    assert!((1..=ram).contains(&memory.undo_ram_bytes), "{memory:?}");
    println!("200 strokes: {memory:?}");

    for expected in states.iter().rev().skip(1).take(memory.undo_steps) {
        assert!(r.canvas.undo(&r.gpu));
        assert_eq!(hash(&pixels(&mut r)), *expected);
        r.canvas.maintain(&r.gpu);
    }
    assert!(!r.canvas.undo(&r.gpu));
    for expected in &states[states.len() - memory.undo_steps..] {
        assert!(r.canvas.redo(&r.gpu));
        assert_eq!(hash(&pixels(&mut r)), *expected);
        r.canvas.maintain(&r.gpu);
    }
    assert!(!r.canvas.redo(&r.gpu));
}

#[test]
fn a_full_budget_forgets_the_oldest_steps_only() {
    let mut r = renderer(40, 0, 200_000);
    let mut states = vec![hash(&pixels(&mut r))];
    for i in 0..30 {
        let y = 20.0 + i as f32 * 20.0;
        let dabs = line(preset("Pencil"), Vec2::new(20.0, y), Vec2::new(230.0, y));
        draw(&mut r, INK, &dabs);
        while r.canvas.maintain(&r.gpu) {
            std::thread::sleep(Duration::from_millis(1));
        }
        states.push(hash(&pixels(&mut r)));
    }
    let memory = r.canvas.memory_use();
    assert!(memory.undo_ram_bytes <= 200_000, "{memory:?}");
    assert!((2..30).contains(&memory.undo_steps), "{memory:?}");
    for expected in states.iter().rev().skip(1).take(memory.undo_steps) {
        assert!(r.canvas.undo(&r.gpu));
        assert_eq!(hash(&pixels(&mut r)), *expected);
    }
    assert!(!r.canvas.undo(&r.gpu));
}

#[test]
fn drawing_after_undo_drops_redo_and_frees_its_tiles() {
    let mut r = renderer(64, 32, 1 << 20);
    let a = line(preset("Ink"), Vec2::splat(50.0), Vec2::splat(200.0));
    draw(&mut r, INK, &a);
    draw(
        &mut r,
        INK,
        &line(preset("Ink"), Vec2::splat(300.0), Vec2::splat(700.0)),
    );
    r.canvas.undo(&r.gpu);
    draw(&mut r, INK, &a);
    assert!(!r.canvas.redo(&r.gpu));
    // One tile on the canvas and its previous version.
    assert_eq!(r.canvas.memory_use().gpu_tiles, 2);
}

fn hash(pixels: &[u8]) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    pixels.hash(&mut hasher);
    hasher.finish()
}
