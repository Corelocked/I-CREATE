//! Shared application layer: app state, navigation, HUD, and the render thread that both
//! platforms drive through [`EngineHandle`].

mod app;
mod demo;
mod engine;
mod hud;
mod stats;

pub use core_engine::CanvasSize;

pub use app::{Action, App, CanvasOp, InputEvent, PenStatus};
pub use demo::fill_test_pattern;
pub use engine::{BenchReport, BenchScene, EngineConfig, EngineHandle, InputSender, SurfaceInfo};
pub use hud::{Hud, HudInfo};
pub use stats::{FrameStats, Summary};
