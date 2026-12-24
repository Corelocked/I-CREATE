//! All `wgpu` code. Long-lived device state ([`GpuContext`], [`Renderer`]) is kept separate
//! from [`WindowSurface`], which the platform may destroy at any time.

mod canvas;
mod context;
mod history;
mod renderer;
mod stroke;
mod surface;
mod tile_pool;
mod ui_layer;

pub use canvas::{GpuCanvas, MemoryUse, TileBudget};
pub use context::GpuContext;
pub use renderer::Renderer;
pub use surface::{Acquired, PresentPreference, WindowSurface};
pub use tile_pool::PoolFull;
pub use ui_layer::UiFrame;
pub use wgpu;
