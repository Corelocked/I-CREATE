//! Pictures from outside as new layers.

use core_engine::{CanvasSize, LayerStack, Selection, TILE_SIZE, TileId};
use glam::{Affine2, Vec2, vec2};
use gpu_renderer::{GpuContext, LoadedPicture, PictureError, Renderer, TileBudget, wgpu};

/// Not a whole number of tiles, on purpose.
const SIZE: CanvasSize = CanvasSize {
    width: 600,
    height: 300,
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
    width: u32,
    height: u32,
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
    r.picture((SIZE.width, SIZE.height), true).wait(&r.gpu)
}

fn at(pixels: &[u8], x: u32, y: u32) -> [u8; 4] {
    let i = (y * SIZE.width + x) as usize * 4;
    pixels[i..i + 4].try_into().unwrap()
}

fn names(r: &Renderer) -> Vec<String> {
    let layers = r.canvas.layers().layers();
    layers.iter().map(|l| l.name.clone()).collect()
}

#[test]
fn a_picture_is_one_step_or_none() {
    let mut r = renderer(64);
    let layer = r.canvas.layers().active().id;
    let half = Selection::rectangle(SIZE, Vec2::ZERO, vec2(300.0, 300.0));
    r.canvas.select(&r.gpu, half);
    let (layers, revision) = (r.canvas.layers().clone(), r.canvas.revision());
    let steps = r.canvas.memory_use().undo_steps;
    let used = r.canvas.memory_use().gpu_tiles;
    let noise = |x: u32, y: u32| [(x * 7) as u8, (y * 5) as u8, (x + y) as u8, 255];
    let place = Affine2::from_translation(vec2(250.0, 100.0));

    for change in [None, Some(Affine2::from_translation(vec2(10.0, 7.0)))] {
        let p = picture(&r, 101, 103, noise);
        r.canvas.begin_picture(&r.gpu, &p, "Cat", place).unwrap();
        change.into_iter().for_each(|c| r.canvas.set_move(c));
        r.canvas.flush_move(&r.gpu);
        assert_eq!(names(&r), ["Layer 1", "Cat"]);
        r.canvas.end_move(&r.gpu, false);
        assert_eq!(r.canvas.layers(), &layers);
        assert_eq!(r.canvas.layers().active().id, layer);
        assert_eq!(r.canvas.tile_count(), 0);
        assert_eq!(r.canvas.revision(), revision, "nothing happened");
        assert_eq!(r.canvas.memory_use().undo_steps, steps);
    }
    assert_eq!(r.canvas.memory_use().gpu_tiles, used);

    let p = picture(&r, 101, 103, noise);
    r.canvas.begin_picture(&r.gpu, &p, "Cat", place).unwrap();
    // Something that has nothing to do with moving puts it down as well.
    let pixels = flat(&mut r);
    assert!(!r.canvas.is_moving() && r.canvas.revision() > revision);
    assert_eq!(r.canvas.memory_use().undo_steps, steps + 1);
    // Not cut by the selection, which is still there, and exactly as it was in the file.
    assert!(r.canvas.selection().is_some());
    for (x, y) in [(0, 0), (49, 50), (50, 50), (100, 102)] {
        assert_eq!(at(&pixels, 250 + x, 100 + y), noise(x, y), "{x} {y}");
    }
    assert_eq!(at(&pixels, 249, 100), WHITE);
    assert_eq!(at(&pixels, 351, 202), WHITE);
    assert!(r.canvas.undo(&r.gpu));
    assert_eq!(r.canvas.layers(), &layers);
    assert!(flat(&mut r).iter().all(|&v| v == 255));
    assert!(r.canvas.redo(&r.gpu));
    assert_eq!(flat(&mut r), pixels);
    assert_eq!(r.canvas.layers().active().name, "Cat");
}

#[test]
fn a_picture_that_is_made_small_and_large_again_stays_sharp() {
    let mut r = renderer(64);
    let stripes = |x: u32, _: u32| {
        if x.is_multiple_of(2) {
            [0, 0, 0, 255]
        } else {
            [255, 0, 0, 255]
        }
    };
    let p = picture(&r, 2400, 1200, stripes);
    let small = Affine2::from_scale(Vec2::splat(0.01));
    r.canvas.begin_picture(&r.gpu, &p, "a", small).unwrap();
    r.canvas.flush_move(&r.gpu);
    r.canvas.set_move(Affine2::IDENTITY);
    r.canvas.end_move(&r.gpu, true);
    let pixels = flat(&mut r);
    for x in [0, 1, 300, 599] {
        assert_eq!(at(&pixels, x, 150), stripes(x, 0), "{x}");
    }
    assert_eq!(r.canvas.memory_use().undo_steps, 1);
}

#[test]
fn fine_patterns_do_not_flicker_when_shrunk() {
    let mut r = renderer(64);
    // Any pixel that is left out, or counted twice, would show.
    let checks = |x: u32, y: u32| {
        if (x + y).is_multiple_of(2) {
            [0, 0, 0, 255]
        } else {
            WHITE
        }
    };
    let p = picture(&r, 3000, 1500, checks);
    let first = Affine2::from_scale(Vec2::splat(0.2));
    r.canvas.begin_picture(&r.gpu, &p, "a", first).unwrap();
    for (scale, angle) in [
        (vec2(0.2, 0.2), 0.0),
        (vec2(0.123, 0.123), 0.3),
        (vec2(0.04, 0.04), 0.0),
        (vec2(0.017, 0.017), 1.0),
        (vec2(0.4, 0.02), 0.2),
    ] {
        let size = vec2(3000.0, 1500.0);
        let place = Affine2::from_scale_angle_translation(scale, angle, vec2(300.0, 150.0))
            * Affine2::from_translation(-size * 0.5);
        r.canvas.set_move(place);
        r.canvas.flush_move(&r.gpu);
        let pixels = shown(&mut r);
        let back = place.inverse();
        // One canvas pixel in the picture.
        let margin = 1.5 / scale;
        let mut count = 0;
        for y in 0..SIZE.height {
            for x in 0..SIZE.width {
                let p = back.transform_point2(vec2(x as f32 + 0.5, y as f32 + 0.5));
                if p.cmplt(margin).any() || p.cmpgt(size - margin).any() {
                    continue;
                }
                count += 1;
                let gray = at(&pixels, x, y)[0];
                assert!((108..=148).contains(&gray), "{gray} at {x} {y}, {scale}");
            }
        }
        assert!(count > 200, "{count} at {scale}");
    }
}

#[test]
fn transparent_parts_and_turned_corners_take_nothing() {
    let mut r = renderer(64);
    // Clear on the left, half there on the right.
    let half = |x: u32, _: u32| if x < 200 { [0; 4] } else { [0, 0, 128, 128] };
    let p = picture(&r, 400, 40, half);
    let place = Affine2::from_translation(vec2(100.0, 100.0));
    r.canvas.begin_picture(&r.gpu, &p, "a", place).unwrap();
    r.canvas.end_move(&r.gpu, true);
    let pixels = flat(&mut r);
    assert_eq!(at(&pixels, 200, 120), WHITE);
    let [red, _, blue, _] = at(&pixels, 400, 120);
    assert!(red.abs_diff(127) <= 1 && blue == 255);
    r.canvas.undo(&r.gpu);

    // Along the diagonal, so that two corners of the canvas stay empty.
    let p = picture(&r, 800, 20, |_, _| [255, 0, 0, 255]);
    let place = Affine2::from_angle_translation((300f32).atan2(600.0), vec2(4.0, -9.0));
    r.canvas.begin_picture(&r.gpu, &p, "a", place).unwrap();
    r.canvas.end_move(&r.gpu, true);
    assert!(r.canvas.tile_count() < SIZE.tiles().count());
    let pixels = flat(&mut r);
    for x in (20..580).step_by(20) {
        assert_eq!(at(&pixels, x, x / 2), [255, 0, 0, 255], "a hole at {x}");
    }
}

#[test]
fn nothing_changes_without_room() {
    // Enough for the picture on its own, but not with a full layer below.
    let mut r = renderer(9);
    let layer = r.canvas.layers().active().id;
    let solid = [0, 0, 255, 255].repeat((TILE_SIZE * TILE_SIZE) as usize);
    for coord in SIZE.tiles() {
        let id = TileId { layer, coord };
        r.canvas.write_tile(&r.gpu, id, &solid).unwrap();
    }
    let (layers, revision) = (r.canvas.layers().clone(), r.canvas.revision());
    let red = |_: u32, _: u32| [255, 0, 0, 255];
    let p = picture(&r, 600, 300, red);
    let result = r.canvas.begin_picture(&r.gpu, &p, "a", Affine2::IDENTITY);
    assert_eq!(result, Err(PictureError::OutOfMemory));
    assert!(!r.canvas.is_moving());
    assert_eq!(r.canvas.layers(), &layers);
    assert_eq!(r.canvas.tile_count(), 6);
    assert_eq!(r.canvas.revision(), revision);
    assert_eq!(r.canvas.memory_use().undo_steps, 0);

    // A small one fits, but not once it is made larger. All of it goes then.
    let p = picture(&r, 100, 100, red);
    r.canvas
        .begin_picture(&r.gpu, &p, "a", Affine2::IDENTITY)
        .unwrap();
    r.canvas.flush_move(&r.gpu);
    r.canvas.set_move(Affine2::from_scale(Vec2::splat(9.0)));
    r.canvas.flush_move(&r.gpu);
    r.canvas.end_move(&r.gpu, true);
    assert!(r.canvas.take_ran_out());
    assert_eq!(r.canvas.layers(), &layers);
    assert_eq!(r.canvas.memory_use().gpu_tiles, 6);
    assert_eq!(at(&flat(&mut r), 50, 50), [0, 0, 255, 255]);

    let mut r = renderer(64);
    while r.canvas.add_layer(&r.gpu).is_some() {}
    let layers = r.canvas.layers().clone();
    assert_eq!(layers.layers().len(), LayerStack::MAX_LAYERS);
    let p = picture(&r, 100, 100, red);
    let result = r.canvas.begin_picture(&r.gpu, &p, "a", Affine2::IDENTITY);
    assert_eq!(result, Err(PictureError::TooManyLayers));
    assert_eq!(r.canvas.layers(), &layers);
}

#[test]
fn a_cutout_is_as_small_as_its_paint_and_goes_back_exactly() {
    let mut r = renderer(64);
    assert_eq!(r.canvas.cutout(&r.gpu), None);
    // Over the edge of the canvas and across tiles, with all kinds of transparency.
    let noise = |x: u32, y: u32| {
        let a = (x * 3 % 256).max(1);
        [x * 7 % (a + 1), y * 5 % (a + 1), (x + y) % (a + 1), a].map(|v| v as u8)
    };
    let p = picture(&r, 200, 150, noise);
    let place = Affine2::from_translation(vec2(430.0, 170.0));
    r.canvas.begin_picture(&r.gpu, &p, "Cat", place).unwrap();
    let whole = r.canvas.cutout(&r.gpu).unwrap();
    assert_eq!((whole.origin.x, whole.origin.y), (430, 170));
    assert_eq!((whole.width, whole.height), (170, 130));
    for (i, pixel) in whole.rgba.as_chunks::<4>().0.iter().enumerate() {
        let i = i as u32;
        assert_eq!(*pixel, noise(i % 170, i / 170), "{i}");
    }

    let half = Selection::rectangle(SIZE, vec2(500.0, 200.0), vec2(520.5, 600.0));
    r.canvas.select(&r.gpu, half);
    let steps = r.canvas.memory_use().undo_steps;
    let part = r.canvas.cutout(&r.gpu).unwrap();
    assert_eq!((part.origin.x, part.origin.y), (500, 200));
    assert_eq!((part.width, part.height), (21, 100));
    // The last column is only half selected.
    let [soft, full] = [(20, 128), (3, 255)].map(|(x, inside): (u32, u32)| {
        let wanted = noise(70 + x, 30).map(|v| (v as u32 * inside / 255) as u8);
        let seen = part.rgba.as_chunks::<4>().0[x as usize];
        seen.iter().zip(wanted).all(|(a, b)| a.abs_diff(b) <= 1)
    });
    assert!(soft && full);
    assert_eq!(r.canvas.memory_use().undo_steps, steps, "nothing changed");

    r.canvas.select(&r.gpu, None);
    let p = LoadedPicture::new(&r.gpu, whole.width, whole.height, &whole.rgba).unwrap();
    let place = Affine2::from_translation(whole.origin.as_vec2());
    r.canvas.begin_picture(&r.gpu, &p, "Again", place).unwrap();
    r.canvas.end_move(&r.gpu, true);
    assert_eq!(r.canvas.cutout(&r.gpu), Some(whole));
}
