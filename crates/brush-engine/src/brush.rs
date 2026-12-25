use crate::random::{Channel, random};
use crate::{DualMode, Effects, Second, TipImage};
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

/// Places to pick up paint along the longest thin end.
const STATIONS_HELD: f32 = 100.0;
/// After how many times its width a brush that hardly dries has run out of paint, and what is
/// left of that when it dries as fast as possible.
const SLOWEST_DRYING: f32 = 100.0;
const FASTEST_DRYING: f32 = 0.03;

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
    /// The paper, which repeats in both directions. A plain one if there is none.
    pub grain_image: Option<Arc<TipImage>>,
    /// Pixels after which the paper repeats.
    pub grain_scale: f32,
    /// The paper sticks to the dabs instead of the canvas.
    pub grain_moves: bool,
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
    /// How many of them are missing at random, 0..=1.
    pub count_jitter: f32,
    /// Mirror some dabs at random, along and across the tip.
    pub flip_x: bool,
    pub flip_y: bool,
    /// Above 0 thinner when fast, below 0 when slow, -1..=1.
    pub speed_size: f32,
    /// How far the colour strays from stroke to stroke, 0..=1.
    pub hue_jitter: f32,
    pub saturation_jitter: f32,
    pub value_jitter: f32,
    /// Smooths out a shaky hand, 0..=1.
    pub stabilizer: f32,
    /// How long the stroke takes to reach its full width, as a multiple of `size`.
    pub taper_start: f32,
    /// And to thin out again at the end.
    pub taper_end: f32,
    /// Another brush that gives this one texture.
    pub second: Option<Second>,
    /// How much of the colour is picked up from the layer, 0..=1.
    pub mixing: f32,
    /// How soon the brush runs out of paint, 0..=1. Never if it is 0.
    pub drying: f32,
    /// How much denser the rims of a stroke are than its inside, 0..=1.
    pub wet_edges: f32,
}

impl Brush {
    pub const MIN_SIZE: f32 = 1.0;
    pub const MAX_SIZE: f32 = 1000.0;
    pub const MAX_COUNT: u32 = 16;
    /// Of the paper, in pixels.
    pub const GRAIN_SCALES: std::ops::RangeInclusive<f32> = 16.0..=4096.0;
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
            grain_image: None,
            grain_scale: 256.0,
            grain_moves: false,
            tilt_widening: 0.0,
            roundness: 1.0,
            angle: 0.0,
            follow: Follow::Pen,
            angle_jitter: 0.0,
            size_jitter: 0.0,
            flow_jitter: 0.0,
            scatter: 0.0,
            count: 1,
            count_jitter: 0.0,
            flip_x: false,
            flip_y: false,
            speed_size: 0.0,
            hue_jitter: 0.0,
            saturation_jitter: 0.0,
            value_jitter: 0.0,
            stabilizer: 0.0,
            taper_start: 0.0,
            taper_end: 0.0,
            second: None,
            mixing: 0.0,
            drying: 0.0,
            wet_edges: 0.0,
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
        let length = (self.taper_end * self.size).min(Self::MAX_TAPER_AREA / area_per_pixel);
        if self.mixing > 0.0 {
            // What is picked up is not kept forever.
            length.min(self.station_spacing() * STATIONS_HELD)
        } else {
            length
        }
    }

    /// How far it is between the places where paint is picked up.
    pub(crate) fn station_spacing(&self) -> f32 {
        (self.size / 8.0).max(2.0)
    }

    /// How much of its own paint the brush has left after some way, 0..=1.
    pub(crate) fn paint_left(&self, travelled: f32) -> f32 {
        if self.drying <= 0.0 {
            return 1.0;
        }
        let end = self.size * SLOWEST_DRYING * FASTEST_DRYING.powf(self.drying);
        let t = ((travelled / end - 0.35) / 0.65).clamp(0.0, 1.0);
        // Overlapping dabs hide it at first, so it has to end gently.
        (1.0 - t * t * (3.0 - 2.0 * t)).powi(2)
    }

    /// The same brush for erasing, which has nothing to do with wet paint.
    pub fn for_erasing(self) -> Brush {
        Brush {
            mixing: 0.0,
            drying: 0.0,
            wet_edges: 0.0,
            ..self
        }
    }

    /// How far the hue, saturation and value of a stroke's colour are from the chosen one.
    pub fn color_shift(&self, seed: u64) -> [f32; 3] {
        [
            // Half a turn either way reaches all hues.
            (self.hue_jitter * 0.5, Channel::Hue),
            (self.saturation_jitter, Channel::Saturation),
            (self.value_jitter, Channel::Value),
        ]
        .map(|(by, channel)| by * (random(seed, 0, 0, channel) * 2.0 - 1.0))
    }

    /// With all settings brought to where they can be drawn with, wherever they come from.
    pub fn in_range(self) -> Brush {
        let plain = Self::ink();
        // Not all files keep to numbers.
        let fix = |v: f32, low: f32, high: f32, else_: f32| {
            if v.is_nan() {
                else_
            } else {
                v.clamp(low, high)
            }
        };
        let share = |v: f32, else_: f32| fix(v, 0.0, 1.0, else_);
        let (small, large) = (*Self::GRAIN_SCALES.start(), *Self::GRAIN_SCALES.end());
        Brush {
            size: fix(self.size, Self::MIN_SIZE, Self::MAX_SIZE, plain.size),
            min_size: share(self.min_size, plain.min_size),
            pressure_gamma: fix(self.pressure_gamma, 0.1, 10.0, 1.0),
            hardness: share(self.hardness, plain.hardness),
            flow: share(self.flow, 1.0),
            min_flow: share(self.min_flow, 1.0),
            opacity: share(self.opacity, 1.0),
            spacing: fix(self.spacing, 0.01, 10.0, plain.spacing),
            grain: share(self.grain, 0.0),
            grain_scale: fix(self.grain_scale, small, large, plain.grain_scale),
            tilt_widening: fix(self.tilt_widening, 0.0, 10.0, 0.0),
            roundness: fix(self.roundness, 0.01, 1.0, 1.0),
            angle: Self::normal_angle(if self.angle.is_nan() { 0.0 } else { self.angle }),
            angle_jitter: share(self.angle_jitter, 0.0),
            size_jitter: share(self.size_jitter, 0.0),
            flow_jitter: share(self.flow_jitter, 0.0),
            scatter: fix(self.scatter, 0.0, 10.0, 0.0),
            count: self.count.clamp(1, Self::MAX_COUNT),
            count_jitter: share(self.count_jitter, 0.0),
            speed_size: fix(self.speed_size, -1.0, 1.0, 0.0),
            hue_jitter: share(self.hue_jitter, 0.0),
            saturation_jitter: share(self.saturation_jitter, 0.0),
            value_jitter: share(self.value_jitter, 0.0),
            stabilizer: share(self.stabilizer, 0.0),
            taper_start: fix(self.taper_start, 0.0, 100.0, 0.0),
            taper_end: fix(self.taper_end, 0.0, 100.0, 0.0),
            mixing: share(self.mixing, 0.0),
            drying: share(self.drying, 0.0),
            wet_edges: share(self.wet_edges, 0.0),
            second: self.second.map(Second::in_range),
            ..self
        }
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
            // Libraries know how many of these they have, so new ones come last.
            Brush {
                name: "Watercolour".into(),
                size: 90.0,
                min_size: 0.35,
                pressure_gamma: 1.0,
                hardness: 0.55,
                flow: 0.5,
                min_flow: 0.5,
                opacity: 0.75,
                spacing: 0.06,
                grain: 0.35,
                grain_image: sample_grain("Clouds"),
                grain_scale: 420.0,
                mixing: 0.35,
                wet_edges: 0.7,
                ..Self::ink()
            },
            Brush {
                name: "Wet oil".into(),
                tip: Some(Arc::new(bristles())),
                size: 80.0,
                min_size: 0.6,
                flow: 0.8,
                min_flow: 0.4,
                spacing: 0.03,
                follow: Follow::Stroke,
                mixing: 0.7,
                drying: 0.3,
                ..Self::ink()
            },
            Brush {
                name: "Gouache".into(),
                size: 60.0,
                min_size: 0.5,
                hardness: 0.85,
                flow: 0.7,
                min_flow: 0.5,
                spacing: 0.05,
                mixing: 0.3,
                drying: 0.45,
                second: Some(Second {
                    mode: DualMode::Overlay,
                    tip: Some(Arc::new(bristles())),
                    size: 1.3,
                    spacing: 0.08,
                    count: 1,
                    scatter: 0.0,
                    follow: Follow::Stroke,
                    ..Second::default()
                }),
                ..Self::ink()
            },
            Brush {
                name: "Rough charcoal".into(),
                size: 55.0,
                min_size: 0.5,
                pressure_gamma: 1.0,
                hardness: 0.5,
                flow: 0.6,
                min_flow: 0.15,
                opacity: 0.95,
                spacing: 0.08,
                grain: 0.4,
                tilt_widening: 2.0,
                second: Some(Second {
                    mode: DualMode::Burn,
                    tip: sample_tip("Sponge"),
                    size: 1.2,
                    spacing: 0.3,
                    scatter: 0.4,
                    count: 2,
                    angle_jitter: 1.0,
                    ..Second::default()
                }),
                ..Self::ink()
            },
            Brush {
                name: "Textured ink".into(),
                size: 36.0,
                min_size: 0.2,
                second: Some(Second {
                    mode: DualMode::Subtract,
                    tip: sample_tip("Splatter"),
                    size: 1.4,
                    spacing: 0.7,
                    scatter: 0.4,
                    count: 1,
                    angle_jitter: 1.0,
                    ..Second::default()
                }),
                ..Self::ink()
            },
        ]
    }

    /// How many of the [`presets`](Self::presets) there were before there were more.
    pub const FIRST_PRESETS: usize = 6;

    /// What to paint with it.
    pub fn paint(&self, color: [f32; 3], erase: bool) -> Paint {
        let lies_still = self.grain_image.is_some() && !self.grain_moves;
        Paint {
            color,
            opacity: self.opacity,
            erase,
            tip: self.tip.clone(),
            grain: self.grain_image.clone(),
            sheet: lies_still.then_some(Sheet {
                strength: self.grain,
                scale: self.grain_scale,
            }),
            effects: Effects {
                second: self.second.as_ref().map(|s| (s.tip.clone(), s.mode)),
                wet_edges: if erase { 0.0 } else { self.wet_edges },
                mixing: if erase { 0.0 } else { self.mixing },
                keep: (-self.station_spacing() / (self.size * (0.35 + 1.2 * self.mixing))).exp(),
            },
        }
    }

    /// To smear paint that is there already.
    pub fn smudge() -> Brush {
        Brush {
            name: "Smudge".into(),
            size: 70.0,
            min_size: 0.6,
            hardness: 0.3,
            opacity: 0.8,
            ..Self::ink()
        }
    }

    pub fn blur() -> Brush {
        Brush {
            name: "Blur".into(),
            size: 90.0,
            hardness: 0.2,
            opacity: 0.6,
            ..Self::smudge()
        }
    }

    /// What is left of it for smearing paint: a trail of single dabs.
    pub fn for_smearing(&self) -> Brush {
        Brush {
            scatter: 0.0,
            count: 1,
            count_jitter: 0.0,
            size_jitter: 0.0,
            taper_start: 0.0,
            taper_end: 0.0,
            // Farther apart, copies of the paint would show. It moves by whole pixels.
            spacing: self.spacing.clamp(0.03, 0.08).max(1.5 / self.size),
            second: None,
            ..self.clone().for_erasing()
        }
    }

    /// Only its size and strength matter.
    pub fn liquify() -> Brush {
        Brush {
            name: "Liquify".into(),
            size: 200.0,
            min_size: 1.0,
            min_flow: 0.1,
            opacity: 0.8,
            ..Self::ink()
        }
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
    /// The paper, unless it is the plain one.
    pub grain: Option<Arc<TipImage>>,
    /// Otherwise each dab goes through the paper on its own, and many of them fill it.
    pub sheet: Option<Sheet>,
    pub effects: Effects,
}

/// Paper that lies over a stroke as a whole.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sheet {
    /// 0..=1
    pub strength: f32,
    /// The size after which it repeats, in canvas pixels.
    pub scale: f32,
}

/// What a stroke does with paint that is there already.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SmearKind {
    /// Drag it along, like a finger.
    Smudge,
    Blur,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Smear {
    pub kind: SmearKind,
    /// 0..=1
    pub strength: f32,
    pub tip: Option<Arc<TipImage>>,
    pub grain: Option<Arc<TipImage>>,
}

/// How to move paint that is there already.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum WarpKind {
    #[default]
    Push,
    /// Clockwise.
    TwirlRight,
    TwirlLeft,
    Grow,
    Shrink,
    /// To where it was at the start.
    PutBack,
}

impl WarpKind {
    /// Goes on for as long as the pen is down, moving or not. The flow of a dab is then the
    /// seconds it stands for.
    pub fn in_place(self) -> bool {
        self != Self::Push
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Warp {
    pub kind: WarpKind,
    /// 0..=1
    pub strength: f32,
}

/// Pictures to make brushes with that come with the app.
pub fn sample_tips() -> Vec<(&'static str, TipImage)> {
    use std::f32::consts::TAU;
    let noise =
        |x: f32, y: f32, cells: f32| smooth_noise((x + 1.0) * cells, (y + 1.0) * cells, 512);
    vec![
        ("Bristles", bristles()),
        ("Leaf", leaf()),
        (
            "Chalk",
            draw_tip(|x, y| {
                let edge = ((0.95 - x.hypot(y)) * 6.0).clamp(0.0, 1.0);
                let rough = 0.6 * noise(x, y, 22.0) + 0.4 * noise(x, y, 47.0);
                ((edge * 0.75 + rough - 0.85) * 5.0).clamp(0.0, 1.0)
            }),
        ),
        (
            "Sponge",
            draw_tip(|x, y| {
                let edge = ((0.95 - x.hypot(y)) * 3.0).clamp(0.0, 1.0);
                ((edge * noise(x, y, 9.0) - 0.42) * 7.0).clamp(0.0, 1.0)
            }),
        ),
        (
            "Splatter",
            draw_tip(|x, y| {
                let drop = |i: u32| {
                    let at = |k: u32| lattice(i, k, 77);
                    let far = at(1).sqrt() * 0.85;
                    let (sin, cos) = (at(2) * TAU).sin_cos();
                    let radius = 0.02 + 0.13 * (1.0 - far) * at(3);
                    (radius - (x - far * cos).hypot(y - far * sin)) * 60.0
                };
                (0..70).map(drop).fold(0.0, f32::max)
            }),
        ),
        (
            "Star",
            draw_tip(|x, y| {
                let turn = (y.atan2(x) / TAU * 5.0 + 0.25).rem_euclid(1.0);
                let ray = 1.0 - (turn - 0.5).abs() * 2.0;
                (0.38 + 0.57 * (1.0 - ray).powf(1.3) - x.hypot(y)) * 50.0
            }),
        ),
        (
            "Square",
            draw_tip(|x, y| (0.92 - x.abs().max(y.abs())) * 60.0),
        ),
        (
            "Slanted",
            draw_tip(|x, y| (0.16 - (x * 0.45 + y).abs()).min(0.85 - x.abs()) * 60.0),
        ),
        (
            "Hatching",
            draw_tip(|x, y| {
                let line = ((y * 5.0 + 0.5).rem_euclid(1.0) - 0.5).abs();
                (0.17 - line).min(0.9 - x.hypot(y)) * 12.0
            }),
        ),
        (
            "Cloud",
            draw_tip(|x, y| {
                let edge = (1.0 - x.hypot(y)).clamp(0.0, 1.0);
                let soft = 0.6 * noise(x, y, 3.0) + 0.4 * noise(x, y, 7.0);
                (edge * 1.6 * (soft - 0.15)).clamp(0.0, 1.0)
            }),
        ),
        (
            "Fur",
            draw_tip(|x, y| {
                let hair = |i: u32| {
                    let at = |k: u32| lattice(i, k, 5) * 2.0 - 1.0;
                    let from = (at(1) * 0.8, at(2) * 0.35);
                    let along = ((x - from.0) / 0.9 + 0.5).clamp(0.0, 1.0);
                    let bend = from.1 + at(3) * 0.35 * along * along;
                    let width = 0.025 * (1.0 - along);
                    if (0.02..0.98).contains(&along) {
                        (width - (y - bend).abs()) * 90.0
                    } else {
                        0.0
                    }
                };
                (0..28).map(hair).fold(0.0, f32::max)
            }),
        ),
        (
            "Ring",
            draw_tip(|x, y| (0.09 - (x.hypot(y) - 0.84).abs()) * 60.0),
        ),
    ]
}

fn sample_tip(name: &str) -> Option<Arc<TipImage>> {
    let found = sample_tips().into_iter().find(|(n, _)| *n == name);
    found.map(|(_, image)| Arc::new(image))
}

fn sample_grain(name: &str) -> Option<Arc<TipImage>> {
    let found = sample_grains().into_iter().find(|(n, _)| *n == name);
    found.map(|(_, image)| Arc::new(image))
}

/// Papers that come with the app besides the plain one.
pub fn sample_grains() -> Vec<(&'static str, TipImage)> {
    use std::f32::consts::TAU;
    // From 0 to 1 both ways, and the same again after that.
    let draw = |grain: &dyn Fn(f32, f32) -> f32| {
        const SIDE: u32 = 256;
        let at = |i: u32| i as f32 / SIDE as f32;
        let pixels: Vec<u8> = (0..SIDE * SIDE)
            .map(|i| (grain(at(i % SIDE), at(i / SIDE)).clamp(0.0, 1.0) * 255.0) as u8)
            .collect();
        TipImage::tile(SIDE, SIDE, &pixels).expect("there is something in it")
    };
    let noise =
        |x: f32, y: f32, cells: u32| smooth_noise(x * cells as f32, y * cells as f32, cells);
    vec![
        (
            "Rough",
            draw(&|x, y| {
                let v = 0.5 * noise(x, y, 32) + 0.3 * noise(x, y, 64) + 0.2 * noise(x, y, 128);
                (v - 0.3) * 2.6
            }),
        ),
        (
            "Canvas",
            draw(&|x, y| {
                let (u, v) = (x * 32.0, y * 32.0);
                let over = (u.floor() + v.floor()) % 2.0 == 0.0;
                let thread = if over { v } else { u };
                0.25 + 0.75 * (thread.fract() * TAU * 0.5).sin() * (0.7 + 0.3 * noise(x, y, 64))
            }),
        ),
        (
            "Clouds",
            draw(&|x, y| {
                let v = 0.5 * noise(x, y, 4) + 0.3 * noise(x, y, 8) + 0.2 * noise(x, y, 16);
                (v - 0.25) * 2.0
            }),
        ),
        (
            "Charcoal",
            draw(&|x, y| {
                let v = 0.6 * noise(x, y, 80) + 0.4 * noise(x, y, 20);
                (v - 0.42) * 6.0
            }),
        ),
        (
            "Wood",
            draw(&|x, y| {
                let v = 0.7 * smooth_noise_in(x * 4.0, y * 64.0, [4, 64]) + 0.3 * noise(x, y, 64);
                (v - 0.2) * 1.7
            }),
        ),
        (
            "Dots",
            draw(&|x, y| {
                let near = |v: f32| (v * 16.0).fract() - 0.5;
                (0.36 - near(x).hypot(near(y))) * 8.0
            }),
        ),
    ]
}

/// The paper of brushes that do not bring their own.
pub fn plain_grain() -> TipImage {
    const SIDE: u32 = 256;
    let pixels: Vec<u8> = (0..SIDE * SIDE)
        .map(|i| {
            let (x, y) = (i % SIDE, i / SIDE);
            let noise = |cell: u32| {
                let cells = SIDE / cell;
                let part = |v: u32| (v % cell) as f32 / cell as f32;
                let at = |dx, dy| lattice((x / cell + dx) % cells, (y / cell + dy) % cells, cell);
                let top = at(0, 0) * (1.0 - part(x)) + at(1, 0) * part(x);
                let bottom = at(0, 1) * (1.0 - part(x)) + at(1, 1) * part(x);
                top * (1.0 - part(y)) + bottom * part(y)
            };
            let v = 0.35 * noise(1) + 0.4 * noise(2) + 0.25 * noise(4);
            let t = ((v - 0.35) / 0.3).clamp(0.0, 1.0);
            (t * t * (3.0 - 2.0 * t) * 255.0).round() as u8
        })
        .collect();
    TipImage::tile(SIDE, SIDE, &pixels).expect("there is something in it")
}

/// Always the same number, 0..1, for the same arguments.
fn lattice(x: u32, y: u32, salt: u32) -> f32 {
    let mut h = x.wrapping_mul(0x9E37_79B1) ^ y.wrapping_mul(0x85EB_CA77) ^ (salt << 13);
    h = (h ^ (h >> 15)).wrapping_mul(0x2C1B_3C6D);
    h = (h ^ (h >> 12)).wrapping_mul(0x297A_2D39);
    ((h ^ (h >> 15)) & 0xFFFF) as f32 / 65535.0
}

/// Random hills, 0..=1, one in each unit and the same again after `period` in x and y. Only
/// for positions from 0 on.
fn smooth_noise(x: f32, y: f32, period: u32) -> f32 {
    smooth_noise_in(x, y, [period; 2])
}

fn smooth_noise_in(x: f32, y: f32, period: [u32; 2]) -> f32 {
    let (cx, cy) = (x.floor() as u32, y.floor() as u32);
    let ease = |t: f32| t * t * (3.0 - 2.0 * t);
    let (fx, fy) = (ease(x.fract()), ease(y.fract()));
    let [across, down] = period;
    let at = |dx: u32, dy: u32| lattice((cx + dx) % across, (cy + dy) % down, across);
    let top = at(0, 0) * (1.0 - fx) + at(1, 0) * fx;
    let bottom = at(0, 1) * (1.0 - fx) + at(1, 1) * fx;
    top * (1.0 - fy) + bottom * fy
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
