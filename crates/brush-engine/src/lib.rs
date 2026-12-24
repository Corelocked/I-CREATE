//! Turns pointer samples into dabs: spline smoothing, pressure and tilt response, spacing,
//! and prediction. Pure CPU code with no GPU or platform dependencies.

mod brush;
mod predict;
mod random;
mod stroke;
mod tip;

pub use brush::{
    Brush, Follow, Paint, Sheet, Smear, SmearKind, Warp, WarpKind, plain_grain, sample_grains,
    sample_tips,
};
pub use predict::predict;
pub use stroke::{Dab, Stroke, StrokePoint};
pub use tip::TipImage;
