//! Shared application layer: app state, navigation, interface, and the render thread that both
//! platforms drive through [`EngineHandle`].

mod adding;
mod adjust_view;
mod app;
mod brush_preview;
mod brush_view;
mod crop;
mod demo;
mod engine;
mod files;
mod film;
mod film_view;
mod gallery;
mod gallery_view;
mod icons;
mod import;
mod layer_pictures;
mod maker;
mod new_canvas;
mod pad;
mod photo;
mod resize_view;
mod shelf;
mod stats;
mod symmetry;
mod tablet;
mod tool_view;
mod tools;
mod ui;
mod video;

pub use brush_io::EXTENSION as BRUSHES_EXTENSION;
pub use core_engine::CanvasSize;
pub use document_io::EXTENSION as DOCUMENT_EXTENSION;

pub use adjust_view::Adjusting;
pub use app::{
    Action, App, CanvasOp, EditKey, FingerPaint, InputEvent, KeyPress, LayerOp, PenStatus,
};
pub use brush_preview::BrushPreviews;
pub use crop::{Crop, CropShape};
pub use demo::fill_test_layers;
pub use engine::{BenchReport, BenchScene, EngineConfig, EngineHandle, InputSender, SurfaceInfo};
pub use files::{FileCommand, FileRequest, Leave, ShellRequest};
pub use gallery::{Artwork, Gallery, GalleryOp, Orientation, PictureKey};
pub use gallery_view::GalleryInfo;
pub use new_canvas::NewCanvas;
pub use shelf::{OwnBrush, Shelf};
pub use stats::{FrameStats, Summary};
pub use symmetry::{Symmetry, SymmetryKind};
pub use tablet::{Hand, StripHeight, TabletSettings};
pub use tools::{Placement, SelectionOp, ToolMode};
pub use ui::{AppUi, Interface, StatsInfo, UiInfo};
pub use video::{Length as VideoLength, VideoMaker, VideoPlan, VideoWriter};
