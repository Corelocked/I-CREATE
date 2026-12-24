//! Renders offscreen on a real adapter (WARP or lavapipe is fine).

use core_engine::{CanvasSize, TILE_SIZE, TileCoord, TileId, ViewTransform};
use glam::Vec2;
use gpu_renderer::{GpuContext, PoolFull, Renderer, TileBudget, wgpu};

const VIEWPORT: (u32, u32) = (900, 700);

fn renderer(size: CanvasSize, max_tiles: u32) -> Renderer {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let gpu = GpuContext::new(instance, None).expect("these tests need a GPU adapter");
    let budget = TileBudget {
        gpu_tiles: max_tiles,
        undo_gpu_tiles: 0,
        undo_ram_bytes: 0,
    };
    Renderer::new(gpu, size, budget)
}

/// In the layer that every document starts with.
fn id(r: &Renderer, coord: TileCoord) -> TileId {
    let layer = r.canvas.layers().active().id;
    TileId { layer, coord }
}

fn solid(rgba: [u8; 4]) -> Vec<u8> {
    rgba.repeat((TILE_SIZE * TILE_SIZE) as usize)
}

/// Pixels that lie at least `margin` screen pixels inside the canvas.
fn interior<'a>(
    pixels: &'a [u8],
    view: &'a ViewTransform,
    size: CanvasSize,
    margin: f32,
) -> impl Iterator<Item = (Vec2, [u8; 4])> + 'a {
    let max = Vec2::new(size.width as f32, size.height as f32) - margin / view.zoom;
    pixels
        .as_chunks::<4>()
        .0
        .iter()
        .enumerate()
        .filter_map(move |(i, p)| {
            let screen = Vec2::new(
                (i as u32 % VIEWPORT.0) as f32 + 0.5,
                (i as u32 / VIEWPORT.0) as f32 + 0.5,
            );
            let c = view.to_canvas(screen);
            (c.cmpgt(Vec2::splat(margin / view.zoom)).all() && c.cmplt(max).all())
                .then(|| (c, [p[0], p[1], p[2], p[3]]))
        })
}

#[test]
fn no_seams_between_tiles_at_any_angle_or_zoom() {
    let size = CanvasSize::new(1024, 1024);
    let mut r = renderer(size, 16);
    let color = [40, 90, 200, 255];
    for tile in size.tiles() {
        r.canvas
            .write_tile(&r.gpu, id(&r, tile), &solid(color))
            .unwrap();
    }
    for zoom in [0.1, 0.37, 0.7, 1.0, 1.9, 7.3] {
        for step in 0..8 {
            let mut view = ViewTransform::fit(size, Vec2::new(900.0, 700.0));
            let scale = zoom / view.zoom;
            view.apply_gesture(
                Vec2::new(450.0, 350.0),
                Vec2::ZERO,
                scale,
                step as f32 * 0.41,
            );
            let pixels = r.render_to_pixels(VIEWPORT, &view, false);
            let mut checked = 0;
            for (at, got) in interior(&pixels, &view, size, 2.0) {
                assert_eq!(got, color, "seam at canvas {at}, zoom {zoom}, step {step}");
                checked += 1;
            }
            assert!(checked > 5_000, "only {checked} pixels checked");
        }
    }
}

#[test]
fn each_canvas_pixel_lands_where_the_view_says() {
    // Not a multiple of the tile size, and more tiles than fit in one slab.
    let size = CanvasSize::new(2500, 2200);
    let mut r = renderer(size, 200);
    let color_of = |t: TileCoord| [(t.x * 20) as u8, (t.y * 25) as u8, 128, 255];
    for tile in size.tiles() {
        r.canvas
            .write_tile(&r.gpu, id(&r, tile), &solid(color_of(tile)))
            .unwrap();
    }
    let mut view = ViewTransform::fit(size, Vec2::new(900.0, 700.0));
    // Shrunk so the rotated corners stay on screen.
    view.apply_gesture(Vec2::new(450.0, 350.0), Vec2::ZERO, 0.7, 0.6);
    let pixels = r.render_to_pixels(VIEWPORT, &view, false);
    let mut seen = std::collections::HashSet::new();
    for (c, got) in interior(&pixels, &view, size, 2.0) {
        // Stay clear of tile borders, where pixels are legitimately either colour.
        let local = c % TILE_SIZE as f32;
        if (local * view.zoom).min_element() < 1.0
            || ((TILE_SIZE as f32 - local) * view.zoom).min_element() < 1.0
        {
            continue;
        }
        let tile = TileCoord {
            x: c.x as u32 / TILE_SIZE,
            y: c.y as u32 / TILE_SIZE,
        };
        assert_eq!(got, color_of(tile), "wrong tile at canvas {c}");
        seen.insert(tile);
    }
    assert_eq!(
        seen.len(),
        size.tiles().count(),
        "some tiles were not visible"
    );
}

#[test]
fn mips_average_fine_detail_instead_of_aliasing() {
    let size = CanvasSize::new(1024, 1024);
    let mut r = renderer(size, 16);
    // One-pixel black/white checker: aliases badly without mips, averages to mid grey with them.
    let checker: Vec<u8> = (0..TILE_SIZE * TILE_SIZE)
        .flat_map(|i| {
            let v = if (i % TILE_SIZE + i / TILE_SIZE).is_multiple_of(2) {
                0
            } else {
                255
            };
            [v, v, v, 255]
        })
        .collect();
    for tile in size.tiles() {
        r.canvas.write_tile(&r.gpu, id(&r, tile), &checker).unwrap();
    }
    for zoom in [0.5, 0.25, 0.125] {
        let view = ViewTransform {
            pan: Vec2::new(10.0, 10.0),
            zoom,
            rotation: 0.3,
            mirrored: false,
        };
        let pixels = r.render_to_pixels(VIEWPORT, &view, false);
        for (at, got) in interior(&pixels, &view, size, 2.0) {
            assert!(
                (126..=129).contains(&got[0]),
                "{got:?} at {at}, zoom {zoom}"
            );
        }
    }
}

#[test]
fn unwritten_tiles_show_paper_and_cost_nothing() {
    let size = CanvasSize::new(1024, 1024);
    let mut r = renderer(size, 1);
    let red = solid([255, 0, 0, 255]);
    let at = |x, y| TileCoord { x, y };
    r.canvas.write_tile(&r.gpu, id(&r, at(1, 1)), &red).unwrap();
    // Rewriting an existing tile must not need a second slot, a new one must fail cleanly.
    r.canvas.write_tile(&r.gpu, id(&r, at(1, 1)), &red).unwrap();
    assert_eq!(
        r.canvas.write_tile(&r.gpu, id(&r, at(0, 0)), &red),
        Err(PoolFull)
    );
    assert_eq!(r.canvas.tile_count(), 1);

    let view = ViewTransform {
        pan: Vec2::ZERO,
        zoom: 0.5,
        rotation: 0.0,
        mirrored: false,
    };
    let pixels = r.render_to_pixels(VIEWPORT, &view, false);
    let pixel = |x: usize, y: usize| {
        let i = (y * VIEWPORT.0 as usize + x) * 4;
        [pixels[i], pixels[i + 1], pixels[i + 2]]
    };
    assert_eq!(pixel(64, 64), [255, 255, 255]);
    assert_eq!(pixel(192, 192), [255, 0, 0]);
    assert_eq!(pixel(600, 600), [28, 28, 31]);
}
