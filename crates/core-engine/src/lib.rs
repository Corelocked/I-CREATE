//! Platform- and GPU-independent core: tile geometry, layers and blending, view transform,
//! input types.

mod adjust;
mod blend;
mod color;
mod input;
mod layer;
mod selection;
mod tile;
mod view;

pub use adjust::{AdjustFactors, Adjustment};
pub use blend::BlendMode;
pub use color::Hsv;
pub use input::{InputSample, Phase, PointerButton, Tool};
pub use layer::{Background, ClipGroup, Layer, LayerId, LayerStack, TileId};
pub use selection::{Combine, Coverage, Selection, flood};
pub use tile::{CanvasSize, TILE_SIZE, TileCoord};
pub use view::{MAX_ZOOM, MIN_ZOOM, ViewTransform};
