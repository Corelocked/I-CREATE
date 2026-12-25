//! Layers of text, with boxes instead of letters.

use brush_engine::{Dab, Paint, Warp, WarpKind};
use core_engine::{
    Adjustment, CanvasSize, Distortion, Gradient, GradientKind, GradientStop, LayerId, Selection,
    TextBlock, TileCoord, TileId, ViewTransform,
};
use glam::{Affine2, Vec2, ivec2, vec2};
use gpu_renderer::{GpuContext, PictureError, Renderer, TileBudget, wgpu};
use std::sync::Arc;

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
    effects: brush_engine::Effects::NONE,
};

fn renderer(gpu_tiles: u32) -> Renderer {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let gpu = GpuContext::new(instance, None).expect("these tests need a GPU adapter");
    let budget = TileBudget {
        gpu_tiles,
        undo_gpu_tiles: 64,
        undo_ram_bytes: 512 << 20,
    };
    Renderer::new(gpu, SIZE, budget)
}

/// 200 by 100 pixels from here on.
fn text(pos: Vec2) -> TextBlock {
    TextBlock {
        content: "Hello".into(),
        size: 100.0,
        pos,
        bounds: [Vec2::ZERO, vec2(2.0, 1.0)],
        ..Default::default()
    }
}

/// A blue box exactly where the text is, as long as it is not turned.
fn letters(text: &TextBlock, size: CanvasSize) -> Vec<(TileCoord, Vec<u8>)> {
    let [a, b] = text.frame().map(|p| text.place().transform_point2(p));
    let size = vec2(size.width as f32, size.height as f32);
    let (lo, hi) = (a.min(b).max(Vec2::ZERO), a.max(b).min(size));
    let canvas = CanvasSize::new(size.x as u32, size.y as u32);
    let tile = |coord: TileCoord| {
        let [left, top] = coord.origin().map(|v| v as f32);
        let inside = |i: usize| {
            let p = vec2(left + (i % 256) as f32, top + (i / 256) as f32) + 0.5;
            p.cmpgt(lo).all() && p.cmplt(hi).all()
        };
        let any = (0..256 * 256).any(inside);
        let pixel = |i| {
            if inside(i) { [0, 0, 255, 255] } else { [0; 4] }
        };
        any.then(|| (coord, (0..256 * 256).flat_map(pixel).collect()))
    };
    canvas.tiles().filter_map(tile).collect()
}

fn write(r: &mut Renderer, layer: Option<LayerId>, text: &TextBlock) -> LayerId {
    let tiles = letters(text, r.canvas.size());
    let text = Some(Arc::new(text.clone()));
    let id = r.canvas.set_text(&r.gpu, layer, None, text, &tiles);
    let id = id.unwrap();
    r.canvas.end_text(&r.gpu, true);
    id
}

fn text_of(r: &Renderer, id: LayerId) -> Option<Arc<TextBlock>> {
    r.canvas.layers().get(id).unwrap().text.clone()
}

/// The first and last pixel of a layer that is covered at least half, and how many are.
fn box_of(r: &mut Renderer, layer: LayerId) -> ([i32; 4], usize) {
    let mut snapshot = r.canvas.snapshot(&r.gpu);
    let (mut out, mut count) = ([i32::MAX, i32::MAX, 0, 0], 0);
    while snapshot.tiles_left() > 0 {
        for (id, pixels) in r.canvas.read_snapshot(&r.gpu, &mut snapshot, true) {
            if id.layer != layer {
                continue;
            }
            let [left, top] = id.coord.origin().map(|v| v as i32);
            for (i, p) in pixels.as_chunks::<4>().0.iter().enumerate() {
                let (x, y) = (left + i as i32 % 256, top + i as i32 / 256);
                let size = r.canvas.size();
                if p[3] >= 128 && x < size.width as i32 && y < size.height as i32 {
                    let [x0, y0, x1, y1] = out;
                    out = [x0.min(x), y0.min(y), x1.max(x + 1), y1.max(y + 1)];
                    count += 1;
                }
            }
        }
    }
    r.canvas.drop_snapshot(snapshot);
    (out, count)
}

/// The words are where the paint is.
fn expect_together(r: &mut Renderer, id: LayerId) {
    let text = text_of(r, id).expect("it is still text");
    let [a, b] = text.frame().map(|p| text.place().transform_point2(p));
    let size = r.canvas.size();
    let size = vec2(size.width as f32, size.height as f32);
    let (lo, hi) = (a.min(b).max(Vec2::ZERO), a.max(b).min(size));
    let (seen, _) = box_of(r, id);
    for (seen, wanted) in seen.into_iter().zip([lo.x, lo.y, hi.x, hi.y]) {
        assert!((seen as f32 - wanted).abs() <= 1.0, "{seen}, not {wanted}");
    }
}

#[test]
fn writing_is_one_step() {
    let mut r = renderer(200);
    let first = r.canvas.layers().active().id;
    let mut block = text(vec2(10.0, 10.0));
    let mut id = None;
    for i in 0..5 {
        block.pos = vec2(i as f32 * 90.0, 20.0);
        let tiles = letters(&block, SIZE);
        let shared = Some(Arc::new(block.clone()));
        let shown = r.canvas.set_text(&r.gpu, id, Some("Hello"), shared, &tiles);
        id = Some(shown.unwrap());
        r.render_to_pixels(
            (300, 200),
            &core_engine::ViewTransform::fit(SIZE, vec2(300.0, 200.0)),
            false,
        );
    }
    assert!(r.canvas.is_texting());
    assert_eq!(r.canvas.memory_use().undo_steps, 0);
    r.canvas.end_text(&r.gpu, true);
    let id = id.unwrap();
    assert_eq!(r.canvas.memory_use().undo_steps, 1);
    assert_eq!(r.canvas.layers().active().name, "Hello");
    expect_together(&mut r, id);
    assert_eq!(r.canvas.text_at(vec2(400.0, 50.0)), Some(id));
    assert_eq!(r.canvas.text_at(vec2(20.0, 50.0)), None);

    // Changing it is another one, and changing nothing or going back is none.
    let new = TextBlock {
        content: "Bye".into(),
        size: 150.0,
        ..block.clone()
    };
    write(&mut r, Some(id), &new);
    assert_eq!(r.canvas.memory_use().undo_steps, 2);
    write(&mut r, Some(id), &new);
    let tiles = letters(&block, SIZE);
    let shared = Some(Arc::new(block.clone()));
    let shown = r.canvas.set_text(&r.gpu, Some(id), None, shared, &tiles);
    shown.unwrap();
    r.canvas.end_text(&r.gpu, false);
    assert_eq!(r.canvas.memory_use().undo_steps, 2);
    expect_together(&mut r, id);
    assert_eq!(text_of(&r, id).unwrap().content, "Bye");

    assert!(r.canvas.undo(&r.gpu));
    assert_eq!(*text_of(&r, id).unwrap(), block);
    expect_together(&mut r, id);
    assert!(r.canvas.undo(&r.gpu));
    assert_eq!(r.canvas.layers().layers().len(), 1);
    assert_eq!(r.canvas.layers().active().id, first);
    assert_eq!(r.canvas.tile_count(), 0);
    assert!(r.canvas.redo(&r.gpu) && r.canvas.redo(&r.gpu));
    assert_eq!(*text_of(&r, id).unwrap(), new);
    expect_together(&mut r, id);
}

/// A name for messages, and what to do.
type Change = (&'static str, Box<dyn Fn(&mut Renderer)>);

#[test]
fn whatever_paints_on_it_makes_it_paint() {
    let dabs = || {
        let dab = |i| Dab {
            pos: vec2(100.0 + i as f32 * 5.0, 60.0),
            shift: vec2(5.0, 0.0),
            flow: 1.0,
            radii: Vec2::splat(20.0),
            ..Dab::default()
        };
        (0..20).map(dab).collect::<Vec<_>>()
    };
    let half = || Selection::rectangle(SIZE, Vec2::ZERO, vec2(100.0, 300.0));
    let changes: Vec<Change> = vec![
        (
            "stroke",
            Box::new(move |r| {
                r.canvas.begin_stroke(&r.gpu, RED);
                r.canvas.add_dabs(&dabs());
                r.canvas.end_stroke(&r.gpu);
            }),
        ),
        (
            "liquify",
            Box::new(move |r| {
                let kind = WarpKind::Push;
                let strength = 1.0;
                r.canvas.begin_warp(&r.gpu, Warp { kind, strength });
                r.canvas.add_dabs(&dabs());
                r.canvas.end_stroke(&r.gpu);
            }),
        ),
        (
            "fill",
            Box::new(|r| r.canvas.fill(&r.gpu, &RED, Selection::all(SIZE)).unwrap()),
        ),
        (
            "adjust",
            Box::new(|r| {
                r.canvas.begin_adjust(&r.gpu).unwrap();
                let invert = Adjustment {
                    invert: true,
                    ..Default::default()
                };
                r.canvas.set_adjust(invert, false);
                r.canvas.end_adjust(&r.gpu, true);
            }),
        ),
        (
            "distort",
            Box::new(|r| {
                r.canvas.begin_move(&r.gpu).unwrap();
                let corners = Distortion::CORNERS.map(|c| c * vec2(200.0, 150.0));
                let mut new = Distortion::new(corners).unwrap();
                new.pull(5, vec2(30.0, 30.0));
                r.canvas.set_move(core_engine::Change::Distorted(new));
                r.canvas.end_move(&r.gpu, true);
            }),
        ),
        (
            "mask",
            Box::new(|r| {
                let id = r.canvas.layers().active().id;
                r.canvas.add_mask(&r.gpu, id).unwrap();
                r.canvas.invert_mask(&r.gpu, id).unwrap();
                assert!(text_of(r, id).is_some(), "a mask changes nothing");
                r.canvas.apply_mask(&r.gpu, id).unwrap();
                r.canvas.undo(&r.gpu);
                r.canvas.undo(&r.gpu);
                r.canvas.undo(&r.gpu);
                r.canvas.redo(&r.gpu);
                r.canvas.redo(&r.gpu);
                r.canvas.redo(&r.gpu);
            }),
        ),
        (
            "clear",
            Box::new(|r| {
                let id = r.canvas.layers().active().id;
                assert!(r.canvas.clear_layer(&r.gpu, id));
            }),
        ),
        (
            "part of it",
            Box::new(move |r| {
                r.canvas.select(&r.gpu, half());
                r.canvas.begin_move(&r.gpu).unwrap();
                r.canvas
                    .set_move(Affine2::from_translation(vec2(50.0, 0.0)));
                r.canvas.end_move(&r.gpu, true);
            }),
        ),
        (
            "cut",
            Box::new(move |r| {
                r.canvas.select(&r.gpu, half());
                let from = r.canvas.layers().active().id;
                assert_eq!(r.canvas.copy_selected(&r.gpu, true), Ok(true));
                assert_eq!(r.canvas.layers().active().text, None, "the copy");
                r.canvas.select_layer(&r.gpu, from);
            }),
        ),
    ];
    for (name, change) in changes {
        let mut r = renderer(200);
        let block = text(vec2(50.0, 20.0));
        let id = write(&mut r, None, &block);
        let before = box_of(&mut r, id);
        change(&mut r);
        assert_eq!(text_of(&r, id), None, "{name}");
        assert!(r.canvas.take_text_lost(), "{name}");
        while text_of(&r, id).is_none() {
            assert!(r.canvas.undo(&r.gpu), "{name}");
        }
        assert_eq!(*text_of(&r, id).unwrap(), block, "{name}");
        let is_same = box_of(&mut r, id) == before;
        assert!(is_same || name == "mask", "{name}");
        assert!(r.canvas.redo(&r.gpu));
        assert_eq!(text_of(&r, id), None, "{name}, again");
    }
}

#[test]
fn it_follows_the_canvas() {
    let mut r = renderer(300);
    let block = text(vec2(50.0, 20.0));
    let id = write(&mut r, None, &block);
    let redraw = |r: &mut Renderer| {
        let size = r.canvas.size();
        let texts = r.canvas.take_blurred_texts();
        for (id, text) in &texts {
            let tiles = letters(text, size);
            assert!(r.canvas.redraw_text(&r.gpu, *id, text, &tiles));
        }
        texts.len()
    };
    let mut states = vec![(text_of(&r, id).unwrap(), box_of(&mut r, id))];
    r.canvas.flip(&r.gpu, false).unwrap();
    assert_eq!(redraw(&mut r), 0);
    expect_together(&mut r, id);
    states.push((text_of(&r, id).unwrap(), box_of(&mut r, id)));
    // Cuts some of it off.
    let size = CanvasSize::new(400, 300);
    r.canvas.crop(&r.gpu, ivec2(0, 0), size).unwrap();
    assert_eq!(redraw(&mut r), 0);
    expect_together(&mut r, id);
    states.push((text_of(&r, id).unwrap(), box_of(&mut r, id)));
    // Which comes back, as the words are still there.
    r.canvas.crop(&r.gpu, ivec2(0, 0), SIZE).unwrap();
    assert_eq!(redraw(&mut r), 1);
    expect_together(&mut r, id);
    assert_eq!(box_of(&mut r, id).1, 200 * 100);
    states.push((text_of(&r, id).unwrap(), box_of(&mut r, id)));
    r.canvas.resize(&r.gpu, CanvasSize::new(1200, 600)).unwrap();
    assert_eq!(redraw(&mut r), 1);
    expect_together(&mut r, id);
    assert!((text_of(&r, id).unwrap().size - 200.0).abs() < 0.01);
    states.push((text_of(&r, id).unwrap(), box_of(&mut r, id)));
    r.canvas.begin_move(&r.gpu).unwrap();
    let change = Affine2::from_scale_angle_translation(Vec2::splat(0.5), 0.0, vec2(10.0, 20.0));
    r.canvas.set_move(change);
    r.canvas.end_move(&r.gpu, true);
    assert_eq!(redraw(&mut r), 1);
    expect_together(&mut r, id);
    states.push((text_of(&r, id).unwrap(), box_of(&mut r, id)));
    assert!(!r.canvas.take_text_lost());

    for (wanted, seen) in states.iter().rev().skip(1) {
        assert!(r.canvas.undo(&r.gpu));
        assert_eq!(text_of(&r, id).as_ref(), Some(wanted));
        assert_eq!(box_of(&mut r, id), *seen);
    }
    for (wanted, seen) in states.iter().skip(1) {
        assert!(r.canvas.redo(&r.gpu));
        assert_eq!(text_of(&r, id).as_ref(), Some(wanted));
        assert_eq!(box_of(&mut r, id), *seen);
    }
}

#[test]
fn letters_get_sharp_while_painting_goes_on() {
    let mut r = renderer(300);
    let id = write(&mut r, None, &text(vec2(50.0, 20.0)));
    r.canvas.resize(&r.gpu, CanvasSize::new(900, 450)).unwrap();
    let texts = r.canvas.take_blurred_texts();
    let (_, block) = &texts[0];
    let tiles = letters(block, r.canvas.size());
    let paint = r.canvas.add_layer(&r.gpu).unwrap();
    let everything = Selection::all(r.canvas.size());
    r.canvas.fill(&r.gpu, &RED, everything).unwrap();
    let painted = box_of(&mut r, paint);
    assert!(r.canvas.redraw_text(&r.gpu, id, block, &tiles));
    expect_together(&mut r, id);
    let sharp = box_of(&mut r, id);
    // It is part of the resizing, whatever is undone after that.
    for undone in 0..2 {
        assert!(r.canvas.undo(&r.gpu));
        assert_eq!(box_of(&mut r, id), sharp, "{undone}");
    }
    assert!(r.canvas.undo(&r.gpu));
    expect_together(&mut r, id);
    while r.canvas.redo(&r.gpu) {}
    assert_eq!(box_of(&mut r, id), sharp);
    assert_eq!(box_of(&mut r, paint), painted);
}

#[test]
fn nothing_is_drawn_anew_after_something_else() {
    let mut r = renderer(300);
    let id = write(&mut r, None, &text(vec2(50.0, 20.0)));
    r.canvas.resize(&r.gpu, CanvasSize::new(900, 450)).unwrap();
    let texts = r.canvas.take_blurred_texts();
    let (_, block) = &texts[0];
    let tiles = letters(block, r.canvas.size());
    r.canvas.clear_layer(&r.gpu, id);
    assert!(!r.canvas.redraw_text(&r.gpu, id, block, &tiles));
    r.canvas.undo(&r.gpu);
    r.canvas.begin_stroke(&r.gpu, RED);
    assert!(!r.canvas.redraw_text(&r.gpu, id, block, &tiles));
    r.canvas.cancel_stroke();
    r.canvas.undo(&r.gpu);
    assert!(!r.canvas.redraw_text(&r.gpu, id, block, &tiles));
    expect_together(&mut r, id);
}

#[test]
fn nothing_is_drawn_anew_under_a_gradient() {
    for keep in [false, true] {
        let mut r = renderer(300);
        let id = write(&mut r, None, &text(vec2(50.0, 20.0)));
        r.canvas.resize(&r.gpu, CanvasSize::new(900, 450)).unwrap();
        let texts = r.canvas.take_blurred_texts();
        let (_, block) = &texts[0];
        let size = r.canvas.size();
        // The app draws it on another thread, and in the meantime this can begin.
        r.canvas.begin_gradient(&r.gpu).unwrap();
        r.canvas.set_gradient(Gradient {
            kind: GradientKind::Straight,
            from: Vec2::ZERO,
            to: vec2(900.0, 0.0),
            stops: vec![GradientStop {
                at: 0.0,
                color: [0.0, 1.0, 0.0],
                strength: 1.0,
            }],
            strength: 0.5,
        });
        let view = ViewTransform::fit(size, vec2(90.0, 45.0));
        r.render_to_pixels((90, 45), &view, false);
        let tiles = letters(block, size);
        assert!(!r.canvas.redraw_text(&r.gpu, id, block, &tiles));
        r.canvas.end_gradient(&r.gpu, keep);
        if keep {
            assert_eq!(text_of(&r, id), None);
            assert!(r.canvas.undo(&r.gpu));
        }
        expect_together(&mut r, id);
    }
}

#[test]
fn copying_a_part_leaves_the_text_alone() {
    let mut r = renderer(200);
    let id = write(&mut r, None, &text(vec2(50.0, 20.0)));
    let half = Selection::rectangle(SIZE, Vec2::ZERO, vec2(100.0, 300.0));
    r.canvas.select(&r.gpu, half);
    assert_eq!(r.canvas.copy_selected(&r.gpu, false), Ok(true));
    assert_eq!(r.canvas.layers().active().text, None, "the copy");
    expect_together(&mut r, id);
    // Nobody has to be told that a text is gone.
    assert!(!r.canvas.take_text_lost());
}

#[test]
fn copies_are_texts_of_their_own() {
    let mut r = renderer(200);
    let id = write(&mut r, None, &text(vec2(50.0, 20.0)));
    let copy = r.canvas.duplicate_layer(&r.gpu, id).unwrap();
    write(&mut r, Some(copy), &text(vec2(300.0, 100.0)));
    expect_together(&mut r, id);
    expect_together(&mut r, copy);
    // Merged, there are two in one.
    assert_eq!(r.canvas.merge_down(&r.gpu, copy), Ok(true));
    assert_eq!(text_of(&r, id), None);
    assert!(r.canvas.undo(&r.gpu));
    expect_together(&mut r, id);
    expect_together(&mut r, copy);
    assert!(r.canvas.text_to_paint(&r.gpu, copy));
    assert_eq!(text_of(&r, copy), None);
    assert!(r.canvas.undo(&r.gpu));
    expect_together(&mut r, copy);
}

#[test]
fn without_memory_nothing_changes() {
    let mut r = renderer(10);
    let layer = r.canvas.layers().active().id;
    for coord in SIZE.tiles() {
        let id = TileId { layer, coord };
        r.canvas
            .write_tile(&r.gpu, id, &vec![255; 256 * 256 * 4])
            .unwrap();
    }
    let small = text(vec2(10.0, 10.0));
    let id = write(&mut r, None, &small);
    let large = TextBlock {
        size: 300.0,
        pos: Vec2::ZERO,
        ..small.clone()
    };
    let tiles = letters(&large, SIZE);
    let shared = Some(Arc::new(large));
    let shown = r.canvas.set_text(&r.gpu, Some(id), None, shared, &tiles);
    assert_eq!(shown, Err(PictureError::OutOfMemory));
    assert!(r.canvas.take_ran_out() && !r.canvas.is_texting());
    assert_eq!(*text_of(&r, id).unwrap(), small);
    expect_together(&mut r, id);
}
