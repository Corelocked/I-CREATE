/// Tile edge length in canvas pixels.
pub const TILE_SIZE: u32 = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TileCoord {
    pub x: u32,
    pub y: u32,
}

impl TileCoord {
    /// Top-left canvas pixel of this tile.
    pub fn origin(self) -> [u32; 2] {
        [self.x * TILE_SIZE, self.y * TILE_SIZE]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CanvasSize {
    pub width: u32,
    pub height: u32,
}

impl CanvasSize {
    pub fn new(width: u32, height: u32) -> Self {
        assert!(width > 0 && height > 0, "canvas must not be empty");
        Self { width, height }
    }

    /// Tile columns and rows, counting partially covered edge tiles.
    pub fn tile_counts(self) -> (u32, u32) {
        (
            self.width.div_ceil(TILE_SIZE),
            self.height.div_ceil(TILE_SIZE),
        )
    }

    pub fn tiles(self) -> impl Iterator<Item = TileCoord> {
        let (cols, rows) = self.tile_counts();
        (0..rows).flat_map(move |y| (0..cols).map(move |x| TileCoord { x, y }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_edge_tiles_are_counted() {
        assert_eq!(CanvasSize::new(4096, 4096).tile_counts(), (16, 16));
        assert_eq!(CanvasSize::new(257, 256).tile_counts(), (2, 1));
        assert_eq!(CanvasSize::new(257, 256).tiles().count(), 2);
    }
}
