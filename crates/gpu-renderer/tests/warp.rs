//! Liquify.

use brush_engine::{Dab, Paint, Warp, WarpKind};
use core_engine::{CanvasSize, Selection, TileId};
use glam::{Vec2, vec2};
use gpu_renderer::{GpuContext, Renderer, TileBudget, wgpu};

const SIZE: CanvasSize = CanvasSize {
    width: 600,
    height: 300,
};

/// A red square from 200 to 320 on a layer that is empty elsewhere.
fn renderer() -> Renderer {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let gpu = GpuContext::new(instance, None).expect("these tests need a GPU adapter");
    let budget = TileBudget {
        gpu_tiles: 64,
        undo_gpu_tiles: 16,
        undo_ram_bytes: 64 << 20,
    };
    let mut r = Renderer::new(gpu, SIZE, budget);
    r.canvas
        .edit_layers(&r.gpu, |layers| layers.background.visible = false);
    r.canvas.commit_edit();
    let layer = r.canvas.layers().active().id;
    for coord in SIZE.tiles().filter(|c| c.x < 2 && c.y == 0) {
        let pixels: Vec<u8> = (0..256 * 256u32)
            .flat_map(|i| {
                let (x, y) = (i % 256 + coord.x * 256, i / 256);
                let inside = (200..320).contains(&x) && (80..200).contains(&y);
                if inside { [255, 0, 0, 255] } else { [0; 4] }
            })
            .collect();
        let id = TileId { layer, coord };
        r.canvas.write_tile(&r.gpu, id, &pixels).unwrap();
    }
    r
}

fn flat(r: &mut Renderer) -> Vec<u8> {
    r.canvas.flat_pixels(&r.gpu).unwrap()
}

fn alpha(pixels: &[u8], x: usize, y: usize) -> u8 {
    pixels[(y * SIZE.width as usize + x) * 4 + 3]
}

fn amount(pixels: &[u8]) -> f32 {
    pixels.chunks(4).map(|p| p[3] as f32 / 255.0).sum()
}

fn dab(pos: Vec2, shift: Vec2, flow: f32) -> Dab {
    Dab {
        pos,
        shift,
        flow,
        radii: Vec2::splat(60.0),
        ..Dab::default()
    }
}

/// To the right along the middle, from `from` to `to`.
fn push(from: f32, to: f32) -> Vec<Dab> {
    let count = ((to - from).abs() / 5.0) as usize;
    let step = vec2((to - from) / count as f32, 0.0);
    (0..=count)
        .map(|i| dab(vec2(from, 140.0) + step * i as f32, step, 1.0))
        .collect()
}

fn hold(pos: Vec2, seconds: f32) -> Vec<Dab> {
    vec![dab(pos, Vec2::ZERO, 1.0 / 60.0); (seconds * 60.0) as usize]
}

fn warp(r: &mut Renderer, kind: WarpKind, dabs: &[Dab]) {
    let strength = 1.0;
    r.canvas.begin_warp(&r.gpu, Warp { kind, strength });
    for part in dabs.chunks(7) {
        r.canvas.add_dabs(part);
        r.canvas.flush_stroke(&r.gpu);
    }
}

fn stroke(r: &mut Renderer, kind: WarpKind, dabs: &[Dab]) -> Vec<u8> {
    warp(r, kind, dabs);
    r.canvas.end_stroke(&r.gpu);
    flat(r)
}

#[test]
fn pushing_moves_the_edge() {
    let mut r = renderer();
    let before = flat(&mut r);
    // The edge at 320 goes along, past where tiles meet at 512.
    let after = stroke(&mut r, WarpKind::Push, &push(300.0, 540.0));
    assert!(alpha(&after, 530, 140) > 250, "{}", alpha(&after, 530, 140));
    assert_eq!(alpha(&after, 530, 210), 0);
    assert_eq!(alpha(&after, 210, 90), 255);
    // Never a mix with other colours, and sharp however many dabs there were.
    assert!(after.chunks(4).all(|p| p[1] == 0 && p[2] == 0));
    let soft = |pixels: &[u8]| {
        let row = (450..600).map(|x| alpha(pixels, x, 140));
        row.filter(|a| (1..255).contains(a)).count()
    };
    assert!(soft(&after) <= 4, "{} soft pixels", soft(&after));
    assert!(r.canvas.undo(&r.gpu));
    assert_eq!(flat(&mut r), before);
    assert!(r.canvas.redo(&r.gpu));
    assert_eq!(flat(&mut r), after);
    // And cancelling leaves no trace, now or later.
    r.canvas.undo(&r.gpu);
    warp(&mut r, WarpKind::Push, &push(300.0, 200.0));
    r.canvas.cancel_stroke();
    assert_eq!(flat(&mut r), before);
    let again = stroke(&mut r, WarpKind::Push, &push(300.0, 540.0));
    assert_eq!(again, after);
}

#[test]
fn growing_shrinking_and_twirling() {
    let mut r = renderer();
    let before = amount(&flat(&mut r));
    let corner = vec2(320.0, 200.0);
    let grown = stroke(&mut r, WarpKind::Grow, &hold(vec2(260.0, 140.0), 0.5));
    // All of the square is inside, so nothing grows past its edge.
    assert!((amount(&grown) - before).abs() < 2.0);
    let small = dab(vec2(320.0, 140.0), Vec2::ZERO, 1.0 / 60.0);
    let pulled = stroke(&mut r, WarpKind::Shrink, &[small; 30]);
    assert_eq!(alpha(&pulled, 319, 90), 255);
    r.canvas.undo(&r.gpu);
    r.canvas.undo(&r.gpu);

    let right = stroke(&mut r, WarpKind::TwirlRight, &hold(corner, 0.3));
    r.canvas.undo(&r.gpu);
    let left = stroke(&mut r, WarpKind::TwirlLeft, &hold(corner, 0.3));
    // Clockwise, the upper side of the corner goes to the right.
    let place = (328, 182);
    assert!(alpha(&right, place.0, place.1) > 250);
    assert_eq!(alpha(&left, place.0, place.1), 0);
    r.canvas.undo(&r.gpu);
    // A mirrored copy turns the other way.
    let mirrored: Vec<_> = hold(corner, 0.3)
        .into_iter()
        .map(|d| Dab {
            flip: [false, true],
            ..d
        })
        .collect();
    assert_eq!(stroke(&mut r, WarpKind::TwirlRight, &mirrored), left);
}

#[test]
fn paint_can_be_put_back_after_many_strokes() {
    let mut r = renderer();
    let before = flat(&mut r);
    let first = stroke(&mut r, WarpKind::Push, &push(300.0, 360.0));
    let second = stroke(&mut r, WarpKind::TwirlLeft, &hold(vec2(320.0, 140.0), 0.4));
    assert_ne!(first, second);
    // The map follows undo and redo.
    r.canvas.undo(&r.gpu);
    r.canvas.undo(&r.gpu);
    r.canvas.redo(&r.gpu);
    assert_eq!(flat(&mut r), first);
    r.canvas.redo(&r.gpu);
    assert_eq!(flat(&mut r), second);
    let wide = Dab {
        radii: Vec2::splat(300.0),
        ..dab(vec2(320.0, 140.0), Vec2::ZERO, 1.0 / 60.0)
    };
    let everywhere = [wide; 300];
    // Not one pixel is different.
    assert!(stroke(&mut r, WarpKind::PutBack, &everywhere) == before);
    r.canvas.undo(&r.gpu);
    assert_eq!(flat(&mut r), second);

    // Painting in between makes that the new start.
    let paint = Paint {
        color: [0.0, 0.0, 1.0],
        opacity: 1.0,
        erase: false,
        tip: None,
        grain: None,
        sheet: None,
        effects: Default::default(),
    };
    let area = Selection::rectangle(SIZE, vec2(0.0, 0.0), vec2(50.0, 50.0)).unwrap();
    r.canvas.fill(&r.gpu, &paint, area).unwrap();
    let painted = flat(&mut r);
    assert!(stroke(&mut r, WarpKind::PutBack, &everywhere) == painted);
}

#[test]
fn only_what_is_selected_and_not_locked_changes() {
    let mut r = renderer();
    let before = flat(&mut r);
    let area = Selection::rectangle(SIZE, vec2(0.0, 0.0), vec2(600.0, 140.0)).unwrap();
    r.canvas.select(&r.gpu, Some(area));
    let after = stroke(&mut r, WarpKind::Push, &push(300.0, 400.0));
    assert!(alpha(&after, 380, 135) > 250);
    let below = 140 * SIZE.width as usize * 4;
    assert_eq!(after[below..], before[below..]);
    r.canvas.undo(&r.gpu);
    r.canvas.select(&r.gpu, None);
    let id = r.canvas.layers().active().id;
    r.canvas
        .edit_layers(&r.gpu, |l| l.get_mut(id).unwrap().lock_alpha = true);
    r.canvas.commit_edit();
    let locked = stroke(&mut r, WarpKind::Push, &push(300.0, 400.0));
    assert!(
        locked
            .chunks(4)
            .zip(before.chunks(4))
            .all(|(a, b)| a[3] == b[3])
    );
}

#[test]
fn edges_and_empty_places_are_safe() {
    let mut r = renderer();
    let before = flat(&mut r);
    // Nothing there, so there is no undo step either.
    let steps = r.canvas.memory_use().undo_steps;
    let nowhere = dab(vec2(590.0, 280.0), vec2(5.0, 0.0), 1.0);
    r.canvas.begin_warp(
        &r.gpu,
        Warp {
            kind: WarpKind::Push,
            strength: 1.0,
        },
    );
    r.canvas.add_dabs(&[nowhere]);
    r.canvas.end_stroke(&r.gpu);
    assert_eq!(flat(&mut r), before);
    assert_eq!(r.canvas.memory_use().undo_steps, steps);
    // Outside, on the edge, larger than the canvas.
    let huge = Dab {
        radii: Vec2::splat(500.0),
        ..dab(vec2(-20.0, 310.0), vec2(9.0, -9.0), 1.0)
    };
    let far = dab(vec2(-900.0, 2000.0), vec2(9.0, -9.0), 1.0);
    for kind in [
        WarpKind::Push,
        WarpKind::Grow,
        WarpKind::Shrink,
        WarpKind::PutBack,
    ] {
        stroke(&mut r, kind, &[far, huge, huge]);
    }
    while r.canvas.undo(&r.gpu) {}
    r.canvas.end_warp();
}
