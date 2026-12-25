//! All `wgpu` code. Long-lived device state ([`GpuContext`], [`Renderer`]) is kept separate
//! from [`WindowSurface`], which the platform may destroy at any time.

mod adjust;
mod canvas;
mod compositor;
mod context;
mod distort;
mod gradient;
mod history;
mod layer_previews;
mod layer_tiles;
mod marks;
mod masks;
mod picture;
mod renderer;
mod resample;
mod smear;
mod snapshot;
mod stroke;
mod surface;
mod tile_pool;
mod tips;
mod transform;
mod ui_layer;
mod warp;

pub use adjust::AdjustError;
pub use canvas::{Cutout, GpuCanvas, MemoryUse, PictureError, TileBudget};
pub use context::GpuContext;
pub use gradient::GradientError;
pub use layer_previews::PreviewProgress;
pub use marks::Mark;
pub use picture::LoadedPicture;
pub use renderer::{Inset, PendingPixels, Renderer};
pub use snapshot::Snapshot;
pub use surface::{Acquired, PresentPreference, WindowSurface};
pub use tile_pool::PoolFull;
pub use transform::LiftError;
pub use ui_layer::UiFrame;
pub use wgpu;
