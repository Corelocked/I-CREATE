use crate::{Brush, Follow, TipImage};
use std::sync::Arc;

/// How the coverage of a second brush changes that of the first. None of them paints where the
/// first one does not.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DualMode {
    /// Only where both of them paint.
    #[default]
    Multiply,
    /// As much as the one of them that covers less.
    Darken,
    /// The second one takes paint away.
    Subtract,
    /// Solid parts stay, soft ones get the pattern.
    Overlay,
    /// Only where both of them cover a lot, with hard edges.
    Burn,
}

impl DualMode {
    pub const ALL: [Self; 5] = [
        Self::Multiply,
        Self::Darken,
        Self::Subtract,
        Self::Overlay,
        Self::Burn,
    ];

    /// What is left of the coverage `first`. The same as in `composite_rich.wgsl`.
    pub fn combine(self, first: f32, second: f32) -> f32 {
        match self {
            Self::Multiply => first * second,
            Self::Darken => first.min(second),
            Self::Subtract => (first - second).max(0.0),
            Self::Overlay if first < 0.5 => 2.0 * first * second,
            Self::Overlay => 1.0 - 2.0 * (1.0 - first) * (1.0 - second),
            Self::Burn => (first + second - 1.0).max(0.0),
        }
    }
}

/// A brush inside of another one, whose dabs along the same stroke give the first one texture.
#[derive(Clone, Debug, PartialEq)]
pub struct Second {
    pub mode: DualMode,
    /// Round if there is none.
    pub tip: Option<Arc<TipImage>>,
    pub hardness: f32,
    /// Diameter, as a multiple of that of the first brush at full pressure.
    pub size: f32,
    pub size_jitter: f32,
    /// This and the others are as in [`Brush`].
    pub spacing: f32,
    pub scatter: f32,
    pub count: u32,
    pub count_jitter: f32,
    pub roundness: f32,
    pub angle: f32,
    pub angle_jitter: f32,
    pub follow: Follow,
    pub flip_x: bool,
    pub flip_y: bool,
}

impl Default for Second {
    fn default() -> Self {
        Self {
            mode: DualMode::Multiply,
            tip: None,
            hardness: 0.5,
            size: 0.5,
            size_jitter: 0.0,
            spacing: 0.4,
            scatter: 0.5,
            count: 2,
            count_jitter: 0.0,
            roundness: 1.0,
            angle: 0.0,
            angle_jitter: 0.0,
            follow: Follow::Nothing,
            flip_x: false,
            flip_y: false,
        }
    }
}

impl Second {
    pub const SIZES: std::ops::RangeInclusive<f32> = 0.02..=5.0;

    /// As a brush of its own, inside of one of this size.
    pub(crate) fn brush(&self, size: f32) -> Brush {
        Brush {
            name: String::new(),
            tip: self.tip.clone(),
            hardness: self.hardness,
            size: (size * self.size).clamp(Brush::MIN_SIZE, Brush::MAX_SIZE),
            min_size: 1.0,
            size_jitter: self.size_jitter,
            spacing: self.spacing,
            scatter: self.scatter,
            count: self.count,
            count_jitter: self.count_jitter,
            roundness: self.roundness,
            angle: self.angle,
            angle_jitter: self.angle_jitter,
            follow: self.follow,
            flip_x: self.flip_x,
            flip_y: self.flip_y,
            ..Brush::default()
        }
    }

    /// See [`Brush::in_range`].
    pub(crate) fn in_range(self) -> Self {
        let size = if self.size.is_nan() { 0.5 } else { self.size };
        let safe = self.brush(1.0).in_range();
        Self {
            hardness: safe.hardness,
            size: size.clamp(*Self::SIZES.start(), *Self::SIZES.end()),
            size_jitter: safe.size_jitter,
            spacing: safe.spacing,
            scatter: safe.scatter,
            count: safe.count,
            count_jitter: safe.count_jitter,
            roundness: safe.roundness,
            angle: safe.angle,
            angle_jitter: safe.angle_jitter,
            ..self
        }
    }
}

/// What a stroke does besides covering the canvas with one colour. Nothing by default.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Effects {
    /// The tip of the second brush, and what its dabs do.
    pub second: Option<(Option<Arc<TipImage>>, DualMode)>,
    /// How much denser the rims of the stroke are than its inside, 0..=1.
    pub wet_edges: f32,
    /// How much of the colour is picked up from the layer, 0..=1.
    pub mixing: f32,
    /// How much of what was picked up is still there at the next station, 0..=1.
    pub keep: f32,
}

impl Effects {
    pub const NONE: Self = Self {
        second: None,
        wet_edges: 0.0,
        mixing: 0.0,
        keep: 0.0,
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_brush_never_adds_paint_elsewhere() {
        for mode in DualMode::ALL {
            for b in 0..=10 {
                let b = b as f32 / 10.0;
                assert_eq!(mode.combine(0.0, b), 0.0, "{mode:?}");
                for a in 0..=10 {
                    let c = mode.combine(a as f32 / 10.0, b);
                    assert!((0.0..=1.0).contains(&c), "{mode:?}: {c}");
                }
            }
        }
    }
}
