//! All `wgpu` code. Long-lived device state ([`GpuContext`], [`Renderer`]) is kept separate
//! from [`WindowSurface`], which the platform may destroy at any time.

mod canvas;
mod compositor;
mod context;
mod history;
mod layer_tiles;
mod marks;
mod masks;
mod renderer;
mod smear;
mod snapshot;
mod stroke;
mod surface;
mod tile_pool;
mod tips;
mod transform;
mod ui_layer;
mod warp;

pub use canvas::{GpuCanvas, MemoryUse, TileBudget};
pub use context::GpuContext;
pub use marks::Mark;
pub use renderer::{Inset, PendingPixels, Renderer};
pub use snapshot::Snapshot;
pub use surface::{Acquired, PresentPreference, WindowSurface};
pub use tile_pool::PoolFull;
pub use transform::LiftError;
pub use ui_layer::UiFrame;
pub use wgpu;
