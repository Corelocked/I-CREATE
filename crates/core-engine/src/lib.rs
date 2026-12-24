//! Platform- and GPU-independent core: tile geometry, view transform, input types.

mod input;
mod tile;
mod view;

pub use input::{InputSample, Phase, PointerButton, Tool};
pub use tile::{CanvasSize, TILE_SIZE, TileCoord};
pub use view::{MAX_ZOOM, MIN_ZOOM, ViewTransform};
