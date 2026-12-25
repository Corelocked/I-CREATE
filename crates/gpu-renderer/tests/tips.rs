//! Brushes with an image as their tip.

use brush_engine::{Brush, Follow, Paint, Stroke, StrokePoint, TipImage};
use core_engine::{CanvasSize, ViewTransform};
use glam::Vec2;
use gpu_renderer::{GpuContext, Renderer, TileBudget, wgpu};
use std::f32::consts::FRAC_PI_2;
use std::sync::Arc;

const SIDE: u32 = 512;

/// The letter F: the same neither mirrored nor turned.
fn is_letter(x: f32, y: f32) -> bool {
    let stem = (0.25..0.4).contains(&x) && (0.1..0.9).contains(&y);
    let top = (0.25..0.8).contains(&x) && (0.1..0.25).contains(&y);
    let middle = (0.25..0.65).contains(&x) && (0.45..0.6).contains(&y);
    stem || top || middle
}

/// One tap in the middle, where four tiles meet, in black on white.
fn tap(size: f32, angle: f32, tip: &Arc<TipImage>) -> Vec<u8> {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let gpu = GpuContext::new(instance, None).expect("these tests need a GPU adapter");
    let budget = TileBudget {
        gpu_tiles: 64,
        undo_gpu_tiles: 8,
        undo_ram_bytes: 1 << 20,
    };
    let mut r = Renderer::new(gpu, CanvasSize::new(SIDE, SIDE), budget);
    let brush = Brush {
        size,
        angle,
        tip: Some(tip.clone()),
        follow: Follow::Nothing,
        ..Brush::presets().swap_remove(0)
    };
    let mut dabs = Vec::new();
    let mut stroke = Stroke::new(brush, 1);
    let point = StrokePoint {
        pos: Vec2::splat(SIDE as f32 / 2.0),
        pressure: 1.0,
        tilt: 0.0,
        azimuth: 0.0,
        time: 0.0,
        speed: 0.0,
    };
    stroke.push(point, &mut dabs);
    stroke.finish(&mut dabs);
    let paint = Paint {
        color: [0.0; 3],
        opacity: 1.0,
        erase: false,
        tip: Some(tip.clone()),
        grain: None,
        sheet: None,
        effects: Default::default(),
    };
    r.canvas.begin_stroke(&r.gpu, paint);
    r.canvas.add_dabs(&dabs);
    r.canvas.end_stroke(&r.gpu);
    let view = ViewTransform {
        pan: Vec2::ZERO,
        zoom: 1.0,
        rotation: 0.0,
        mirrored: false,
    };
    let pixels = r.render_to_pixels((SIDE, SIDE), &view, false);
    // The outermost pixels blend the canvas with what surrounds it.
    let inside =
        |i: u32| (1..SIDE - 1).contains(&(i % SIDE)) && (1..SIDE - 1).contains(&(i / SIDE));
    let values = pixels.chunks(4).zip(0..);
    values
        .map(|(p, i)| if inside(i) { 255 - p[0] } else { 0 })
        .collect()
}

fn letter() -> Arc<TipImage> {
    let pixels: Vec<u8> = (0..256 * 256)
        .map(|i| [(i % 256) as f32, (i / 256) as f32].map(|v| (v + 0.5) / 256.0))
        .map(|[x, y]| if is_letter(x, y) { 255 } else { 0 })
        .collect();
    Arc::new(TipImage::new(256, 256, &pixels).unwrap())
}

#[test]
fn the_image_appears_upright_and_turns_clockwise() {
    let tip = letter();
    for (size, angle) in [(300.0, 0.0), (300.0, FRAC_PI_2), (90.0, 0.0), (90.0, -0.7)] {
        let got = tap(size, angle, &tip);
        let mut wrong = 0;
        for (i, &value) in got.iter().enumerate() {
            let at = Vec2::new((i as u32 % SIDE) as f32, (i as u32 / SIDE) as f32) + 0.5;
            // Undo the turn, which is clockwise because y points down.
            let from_center = at - Vec2::splat(SIDE as f32 / 2.0);
            let local = Vec2::from_angle(-angle).rotate(from_center) / size + 0.5;
            wrong += ((value > 127) != is_letter(local.x, local.y)) as u32;
        }
        // Only along the edges.
        let allowed = (size * 2.0) as u32;
        assert!(wrong < allowed, "{size} px at {angle}: {wrong} pixels");
    }
}

#[test]
fn small_dabs_keep_their_share_of_paint() {
    let tip = letter();
    let paint = |size| {
        let pixels = tap(size, 0.3, &tip);
        pixels.iter().map(|&v| v as f32).sum::<f32>() / (size * size)
    };
    let large = paint(256.0);
    for size in [6.0, 17.0, 60.0] {
        let share = paint(size) / large;
        assert!((0.9..1.1).contains(&share), "{share} at {size} px");
    }
}

#[test]
fn an_image_that_fills_its_square_has_smooth_edges() {
    let full = Arc::new(TipImage::new(4, 4, &[255; 16]).unwrap());
    let pixels = tap(100.0, 0.4, &full);
    let area = pixels.iter().map(|&v| v as f32 / 255.0).sum::<f32>();
    assert!((area - 10_000.0).abs() < 60.0, "{area}");
    let partial = pixels.iter().filter(|v| (10..245).contains(*v)).count();
    assert!((200..1000).contains(&partial), "{partial} soft pixels");
}
