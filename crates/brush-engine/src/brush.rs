/// How a pen position becomes a mark. Sizes are in canvas pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct Brush {
    pub name: &'static str,
    /// Diameter at full pressure.
    pub size: f32,
    /// Fraction of `size` left at zero pressure.
    pub min_size: f32,
    /// Exponent on pressure; above 1 needs a firmer hand.
    pub pressure_gamma: f32,
    /// Fraction of the radius that is solid before the edge falls off.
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
}

impl Brush {
    pub const MIN_SIZE: f32 = 1.0;
    pub const MAX_SIZE: f32 = 1000.0;

    pub fn presets() -> Vec<Brush> {
        vec![
            Brush {
                name: "Ink",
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
            },
            Brush {
                name: "Pencil",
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
            },
            Brush {
                name: "Airbrush",
                size: 220.0,
                min_size: 0.7,
                pressure_gamma: 1.0,
                hardness: 0.0,
                flow: 0.12,
                min_flow: 0.0,
                opacity: 1.0,
                spacing: 0.08,
                grain: 0.0,
                tilt_widening: 0.0,
            },
        ]
    }

    pub fn eraser() -> Brush {
        Brush {
            name: "Eraser",
            size: 60.0,
            min_size: 0.3,
            ..Self::presets().swap_remove(0)
        }
    }
}

/// What a stroke does with its coverage.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Paint {
    /// sRGB-encoded, not premultiplied.
    pub color: [f32; 3],
    pub opacity: f32,
    pub erase: bool,
}
