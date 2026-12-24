use crate::TipImage;
use std::sync::Arc;

/// What the tip turns with, on top of its own angle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Follow {
    Nothing,
    /// The way the pen points.
    Pen,
    /// The way the stroke goes.
    Stroke,
}

/// How a pen position becomes a mark. Sizes are in canvas pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct Brush {
    pub name: String,
    /// Round if there is none.
    pub tip: Option<Arc<TipImage>>,
    /// Identifies the tip this brush had in another app, if that did not come along.
    pub missing_tip: Option<String>,
    /// Diameter at full pressure.
    pub size: f32,
    /// Fraction of `size` left at zero pressure.
    pub min_size: f32,
    /// Exponent on pressure; above 1 needs a firmer hand.
    pub pressure_gamma: f32,
    /// Fraction of the radius that is solid before the edge falls off. Only for round tips.
    pub hardness: f32,
    /// Coverage each dab adds.
    pub flow: f32,
    /// Fraction of `flow` left at zero pressure.
    pub min_flow: f32,
    /// Most coverage one stroke can reach, however often it crosses itself.
    pub opacity: f32,
    /// Distance between dabs, as a fraction of the current diameter.
    pub spacing: f32,
    /// How strongly the paper grain shows, 0..=1.
    pub grain: f32,
    /// How much a fully tilted pen widens the mark, like the side of a pencil lead.
    pub tilt_widening: f32,
    /// Height of the tip relative to its width, 0..=1.
    pub roundness: f32,
    /// Radians, clockwise.
    pub angle: f32,
    pub follow: Follow,
    /// Random turns, where 1 is any angle at all.
    pub angle_jitter: f32,
    /// How much smaller some dabs get at random, 0..=1.
    pub size_jitter: f32,
    /// The same for the flow.
    pub flow_jitter: f32,
    /// How far dabs stray from the line, as a multiple of the diameter.
    pub scatter: f32,
    /// Dabs in each place.
    pub count: u32,
    /// Smooths out a shaky hand, 0..=1.
    pub stabilizer: f32,
    /// How long the stroke takes to reach its full width, as a multiple of `size`.
    pub taper_start: f32,
    /// And to thin out again at the end.
    pub taper_end: f32,
}

impl Brush {
    pub const MIN_SIZE: f32 = 1.0;
    pub const MAX_SIZE: f32 = 1000.0;
    pub const MAX_COUNT: u32 = 16;
    /// More dabs than this on top of each other look the same but take forever.
    const MAX_OVERLAP: f32 = 400.0;
    /// Pixels all dabs of a thin end may cover together.
    const MAX_TAPER_AREA: f32 = 2e7;

    /// A plain pen, to start from.
    fn ink() -> Brush {
        Brush {
            name: "Ink".into(),
            tip: None,
            missing_tip: None,
            size: 24.0,
            min_size: 0.1,
            pressure_gamma: 1.2,
            hardness: 0.95,
            flow: 1.0,
            min_flow: 1.0,
            opacity: 1.0,
            spacing: 0.06,
            grain: 0.0,
            tilt_widening: 0.0,
            roundness: 1.0,
            angle: 0.0,
            follow: Follow::Pen,
            angle_jitter: 0.0,
            size_jitter: 0.0,
            flow_jitter: 0.0,
            scatter: 0.0,
            count: 1,
            stabilizer: 0.0,
            taper_start: 0.0,
            taper_end: 0.0,
        }
    }

    /// `spacing`, closer together for flat tips so that no gaps open up, and kept within what
    /// can be drawn in time.
    pub(crate) fn safe_spacing(&self) -> f32 {
        let thickness = if self.follow == Follow::Stroke && self.angle_jitter == 0.0 {
            let (across, along) = self.angle.sin_cos();
            along.hypot(across * self.roundness)
        } else {
            // The stroke may well cross the tip where it is thinnest.
            self.roundness
        };
        (self.spacing * thickness).max(self.copies() / Self::MAX_OVERLAP)
    }

    fn copies(&self) -> f32 {
        self.count.clamp(1, Self::MAX_COUNT) as f32
    }

    /// Length of the thin end in pixels. All of it is drawn anew whenever the pen moves, so it
    /// gets shorter where that would take too long.
    pub(crate) fn taper_end_length(&self) -> f32 {
        let area_per_pixel = self.copies() * self.size / self.safe_spacing();
        (self.taper_end * self.size).min(Self::MAX_TAPER_AREA / area_per_pixel)
    }

    /// The same direction within half a turn either way.
    pub fn normal_angle(radians: f32) -> f32 {
        use std::f32::consts::{PI, TAU};
        if (-PI..=PI).contains(&radians) {
            return radians;
        }
        let turned = (radians.clamp(-1e6, 1e6) + PI).rem_euclid(TAU) - PI;
        turned.clamp(-PI, PI)
    }

    pub fn presets() -> Vec<Brush> {
        vec![
            Self::ink(),
            Brush {
                name: "Pencil".into(),
                size: 12.0,
                min_size: 0.5,
                pressure_gamma: 1.0,
                hardness: 0.6,
                flow: 0.55,
                min_flow: 0.08,
                opacity: 0.9,
                spacing: 0.12,
                grain: 0.85,
                tilt_widening: 5.0,
                ..Self::ink()
            },
            Brush {
                name: "Airbrush".into(),
                size: 220.0,
                min_size: 0.7,
                pressure_gamma: 1.0,
                hardness: 0.0,
                flow: 0.12,
                min_flow: 0.0,
                opacity: 1.0,
                spacing: 0.08,
                ..Self::ink()
            },
            Brush {
                name: "Lettering".into(),
                size: 40.0,
                spacing: 0.03,
                stabilizer: 0.5,
                taper_start: 2.0,
                taper_end: 3.0,
                ..Self::ink()
            },
            Brush {
                name: "Dry brush".into(),
                tip: Some(Arc::new(bristles())),
                size: 70.0,
                min_size: 0.6,
                flow: 0.7,
                min_flow: 0.3,
                spacing: 0.04,
                follow: Follow::Stroke,
                flow_jitter: 0.3,
                ..Self::ink()
            },
            Brush {
                name: "Leaves".into(),
                tip: Some(Arc::new(leaf())),
                size: 60.0,
                min_size: 0.4,
                spacing: 0.35,
                follow: Follow::Stroke,
                angle_jitter: 0.6,
                size_jitter: 0.6,
                scatter: 0.7,
                count: 2,
                ..Self::ink()
            },
        ]
    }

    pub fn eraser() -> Brush {
        Brush {
            name: "Eraser".into(),
            size: 60.0,
            min_size: 0.3,
            ..Self::ink()
        }
    }
}

/// What a stroke does with its coverage.
#[derive(Clone, Debug, PartialEq)]
pub struct Paint {
    /// sRGB-encoded, not premultiplied.
    pub color: [f32; 3],
    pub opacity: f32,
    pub erase: bool,
    /// Used by the dabs that are not round.
    pub tip: Option<Arc<TipImage>>,
}

/// Draw a tip from a function of the position, which goes from -1 to 1 both ways.
fn draw_tip(coverage: impl Fn(f32, f32) -> f32) -> TipImage {
    const SIDE: u32 = 256;
    let at = |i: u32| (i as f32 + 0.5) / SIDE as f32 * 2.0 - 1.0;
    let pixels: Vec<u8> = (0..SIDE * SIDE)
        .map(|i| (coverage(at(i % SIDE), at(i / SIDE)).clamp(0.0, 1.0) * 255.0) as u8)
        .collect();
    TipImage::new(SIDE, SIDE, &pixels).expect("there is something in it")
}

/// A row of bristles across the stroke, some of them without paint.
fn bristles() -> TipImage {
    draw_tip(|x, y| {
        let row = (y + 1.0) * 14.0;
        let noise = ((row.floor() * 12.9898).sin() * 43758.547).fract().abs();
        let across = 1.0 - ((row.fract() - 0.5).abs() * 2.6).powi(2);
        let along = 1.0 - (x.abs() * (1.5 + 2.0 * noise)).powi(2);
        let sides = ((1.0 - y.abs()) * 8.0).min(1.0);
        across.max(0.0) * along.max(0.0) * sides * if noise < 0.25 { 0.0 } else { noise }
    })
}

/// Pointed at both ends along the x axis, with a gap for the vein.
fn leaf() -> TipImage {
    draw_tip(|x, y| {
        let half_height = 0.42 * (1.0 - x * x) * (1.0 - 0.35 * x);
        let edge = ((half_height - y.abs()) * 60.0).clamp(0.0, 1.0);
        let vein = ((y.abs() - 0.015) * 60.0).clamp(0.25, 1.0);
        edge * if x < 0.7 { vein } else { 1.0 }
    })
}

impl Default for Brush {
    fn default() -> Self {
        Self::ink()
    }
}
