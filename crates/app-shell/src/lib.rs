//! Shared application layer: app state, navigation, interface, and the render thread that both
//! platforms drive through [`EngineHandle`].

mod app;
mod demo;
mod engine;
mod files;
mod icons;
mod import;
mod shelf;
mod stats;
mod ui;

pub use brush_io::EXTENSION as BRUSHES_EXTENSION;
pub use core_engine::CanvasSize;
pub use document_io::EXTENSION as DOCUMENT_EXTENSION;

pub use app::{Action, App, CanvasOp, EditKey, InputEvent, KeyPress, LayerOp, PenStatus, ToolMode};
pub use demo::fill_test_layers;
pub use engine::{BenchReport, BenchScene, EngineConfig, EngineHandle, InputSender, SurfaceInfo};
pub use files::{FileCommand, FileRequest, Leave, ShellRequest};
pub use shelf::Shelf;
pub use stats::{FrameStats, Summary};
pub use ui::{AppUi, StatsInfo, UiInfo};
