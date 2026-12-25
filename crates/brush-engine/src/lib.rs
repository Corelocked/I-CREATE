//! Turns pointer samples into dabs: spline smoothing, pressure and tilt response, spacing,
//! and prediction. Pure CPU code with no GPU or platform dependencies.

mod brush;
mod pigment;
mod predict;
mod random;
mod second;
mod stroke;
mod tip;
mod track;

pub use brush::{
    Brush, Follow, Paint, Sheet, Smear, SmearKind, Warp, WarpKind, plain_grain, sample_grains,
    sample_tips,
};
pub use pigment::mix_colors;
pub use predict::predict;
pub use second::{DualMode, Effects, Second};
pub use stroke::{Dab, DabKind, STATIONS_KEPT, Stroke, StrokePoint};
pub use tip::TipImage;
pub use track::Track;
