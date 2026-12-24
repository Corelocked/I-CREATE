use core_engine::{TILE_SIZE, TileCoord, TileId};
use gpu_renderer::{PoolFull, Renderer};

/// Stack up `count` full layers, all but the lowest translucent, and select the middle one.
pub fn fill_test_layers(renderer: &mut Renderer, count: usize) -> Result<(), PoolFull> {
    if count == 0 {
        return Ok(());
    }
    fill_test_pattern(renderer)?;
    let (gpu, canvas) = (&renderer.gpu, &mut renderer.canvas);
    for _ in 1..count {
        let below = canvas.layers().active().id;
        if let Some(copy) = canvas.duplicate_layer(gpu, below) {
            canvas.edit_layers(gpu, |layers| {
                layers.get_mut(copy).expect("just added").opacity = 0.3;
            });
        }
    }
    let middle = canvas.layers().layers()[count / 2].id;
    canvas.select_layer(gpu, middle);
    Ok(())
}

/// Fill every tile with a checkerboard that makes seams, blur and misplacement visible. For benchmarks.
fn fill_test_pattern(renderer: &mut Renderer) -> Result<(), PoolFull> {
    let mut rgba = vec![0; (TILE_SIZE * TILE_SIZE * 4) as usize];
    let size = renderer.canvas.size();
    let (cols, rows) = size.tile_counts();
    let layer = renderer.canvas.layers().active().id;
    for coord in size.tiles() {
        paint(coord, (cols, rows), &mut rgba);
        let id = TileId { layer, coord };
        renderer.canvas.write_tile(&renderer.gpu, id, &rgba)?;
    }
    Ok(())
}

fn paint(tile: TileCoord, (cols, rows): (u32, u32), rgba: &mut [u8]) {
    let light = [
        150 + (tile.x * 90 / cols) as u8,
        200,
        150 + (tile.y * 90 / rows) as u8,
    ];
    for (i, px) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = (i as u32 % TILE_SIZE, i as u32 / TILE_SIZE);
        let rgb = if x == 0 || y == 0 {
            [70, 70, 80]
        } else if x < 32 && y < 32 && (x + y) % 2 == 0 {
            // Single-pixel detail, to judge sharpness at 100% and mips when zoomed out.
            [20, 20, 20]
        } else if (x / 64 + y / 64) % 2 == 0 {
            light
        } else {
            [245, 245, 245]
        };
        px.copy_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
    }
}
