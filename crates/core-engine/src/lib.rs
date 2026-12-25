//! Platform- and GPU-independent core: tile geometry, layers and blending, view transform,
//! input types.

mod adjust;
mod blend;
mod color;
mod distortion;
mod gradient;
mod input;
mod layer;
mod selection;
mod text;
mod tile;
mod view;

pub use adjust::{AdjustFactors, Adjustment};
pub use blend::{BlendMode, brightness};
pub use color::Hsv;
pub use distortion::{Change, Distortion};
pub use gradient::{Gradient, GradientKind, GradientStop};
pub use input::{InputSample, Phase, PointerButton, Tool};
pub use layer::{
    Background, Layer, LayerId, LayerKind, LayerNode, LayerStack, Mask, Spot, Surface, TileId,
};
pub use selection::{Combine, Coverage, Selection, flood};
pub use text::{FontRef, TextAlign, TextBlock, TextOutline};
pub use tile::{CanvasSize, TILE_SIZE, TileCoord};
pub use view::{MAX_ZOOM, MIN_ZOOM, ViewTransform};
