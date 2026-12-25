//! Blend modes. The functions here are the definition; the shader has to match them.

/// The usual set. Where the W3C compositing specification has a formula, it is that one, which
/// Photoshop and most painting apps share. The shader knows them by their order here.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum BlendMode {
    #[default]
    Normal,
    Darken,
    Multiply,
    ColorBurn,
    Lighten,
    Screen,
    ColorDodge,
    Add,
    Overlay,
    SoftLight,
    HardLight,
    Difference,
    Exclusion,
    Hue,
    Saturation,
    Color,
    Luminosity,
    LinearBurn,
    DarkerColor,
    LighterColor,
    VividLight,
    LinearLight,
    PinLight,
    HardMix,
    Subtract,
    Divide,
}

impl BlendMode {
    /// In menu order.
    pub const ALL: [BlendMode; 26] = [
        BlendMode::Normal,
        BlendMode::Darken,
        BlendMode::Multiply,
        BlendMode::ColorBurn,
        BlendMode::LinearBurn,
        BlendMode::DarkerColor,
        BlendMode::Lighten,
        BlendMode::Screen,
        BlendMode::ColorDodge,
        BlendMode::Add,
        BlendMode::LighterColor,
        BlendMode::Overlay,
        BlendMode::SoftLight,
        BlendMode::HardLight,
        BlendMode::VividLight,
        BlendMode::LinearLight,
        BlendMode::PinLight,
        BlendMode::HardMix,
        BlendMode::Difference,
        BlendMode::Exclusion,
        BlendMode::Subtract,
        BlendMode::Divide,
        BlendMode::Hue,
        BlendMode::Saturation,
        BlendMode::Color,
        BlendMode::Luminosity,
    ];

    /// The number the shader knows this mode by.
    pub fn shader_id(self) -> u32 {
        self as u32
    }

    /// Stable name for files. Never change one.
    pub fn key(self) -> &'static str {
        match self {
            BlendMode::Normal => "normal",
            BlendMode::Darken => "darken",
            BlendMode::Multiply => "multiply",
            BlendMode::ColorBurn => "color-burn",
            BlendMode::Lighten => "lighten",
            BlendMode::Screen => "screen",
            BlendMode::ColorDodge => "color-dodge",
            BlendMode::Add => "add",
            BlendMode::Overlay => "overlay",
            BlendMode::SoftLight => "soft-light",
            BlendMode::HardLight => "hard-light",
            BlendMode::Difference => "difference",
            BlendMode::Exclusion => "exclusion",
            BlendMode::Hue => "hue",
            BlendMode::Saturation => "saturation",
            BlendMode::Color => "color",
            BlendMode::Luminosity => "luminosity",
            BlendMode::LinearBurn => "linear-burn",
            BlendMode::DarkerColor => "darker-color",
            BlendMode::LighterColor => "lighter-color",
            BlendMode::VividLight => "vivid-light",
            BlendMode::LinearLight => "linear-light",
            BlendMode::PinLight => "pin-light",
            BlendMode::HardMix => "hard-mix",
            BlendMode::Subtract => "subtract",
            BlendMode::Divide => "divide",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.key() == key)
    }

    /// Mix two opaque colours: `s` on top of `b`.
    pub fn mix(self, b: [f32; 3], s: [f32; 3]) -> [f32; 3] {
        let each = |f: fn(f32, f32) -> f32| [f(b[0], s[0]), f(b[1], s[1]), f(b[2], s[2])];
        match self {
            BlendMode::Normal => s,
            BlendMode::Darken => each(f32::min),
            BlendMode::Multiply => each(|b, s| b * s),
            BlendMode::ColorBurn => each(burn),
            BlendMode::Lighten => each(f32::max),
            BlendMode::Screen => each(screen),
            BlendMode::ColorDodge => each(dodge),
            BlendMode::Add => each(|b, s| (b + s).min(1.0)),
            BlendMode::Overlay => each(|b, s| hard_light(s, b)),
            BlendMode::SoftLight => each(|b, s| {
                if s <= 0.5 {
                    b - (1.0 - 2.0 * s) * b * (1.0 - b)
                } else {
                    let d = if b <= 0.25 {
                        ((16.0 * b - 12.0) * b + 4.0) * b
                    } else {
                        b.sqrt()
                    };
                    b + (2.0 * s - 1.0) * (d - b)
                }
            }),
            BlendMode::HardLight => each(hard_light),
            BlendMode::Difference => each(|b, s| (b - s).abs()),
            BlendMode::Exclusion => each(|b, s| b + s - 2.0 * b * s),
            BlendMode::Hue => set_lum(set_sat(s, sat(b)), lum(b)),
            BlendMode::Saturation => set_lum(set_sat(b, sat(s)), lum(b)),
            BlendMode::Color => set_lum(s, lum(b)),
            BlendMode::Luminosity => set_lum(b, lum(s)),
            BlendMode::LinearBurn => each(|b, s| (b + s - 1.0).max(0.0)),
            BlendMode::DarkerColor if lum(s) < lum(b) => s,
            BlendMode::LighterColor if lum(s) > lum(b) => s,
            BlendMode::DarkerColor | BlendMode::LighterColor => b,
            BlendMode::VividLight => each(|b, s| {
                if s <= 0.5 {
                    burn(b, 2.0 * s)
                } else {
                    dodge(b, 2.0 * s - 1.0)
                }
            }),
            BlendMode::LinearLight => each(|b, s| (b + 2.0 * s - 1.0).clamp(0.0, 1.0)),
            BlendMode::PinLight => each(|b, s| b.min(2.0 * s).max(2.0 * s - 1.0)),
            // Leaves room for rounding: colours that add up to 1 are white.
            BlendMode::HardMix => each(|b, s| if b + s >= 0.999 { 1.0 } else { 0.0 }),
            BlendMode::Subtract => each(|b, s| (b - s).max(0.0)),
            BlendMode::Divide => each(|b, s| (b / s.max(1e-6)).min(1.0)),
        }
    }

    /// Put `source` over `backdrop`, both premultiplied RGBA. With `clip`, the source only
    /// shows where the backdrop already is.
    pub fn composite(
        self,
        backdrop: [f32; 4],
        source: [f32; 4],
        opacity: f32,
        clip: bool,
    ) -> [f32; 4] {
        let s = source.map(|v| v * opacity);
        let straight = |c: [f32; 4]| {
            let a = c[3].max(1e-6);
            [c[0] / a, c[1] / a, c[2] / a].map(|v| v.clamp(0.0, 1.0))
        };
        let mixed = self.mix(straight(backdrop), straight(s));
        let (ab, a_s) = (backdrop[3], s[3]);
        let outside = if clip { 0.0 } else { 1.0 - ab };
        let color = |i: usize| s[i] * outside + backdrop[i] * (1.0 - a_s) + a_s * ab * mixed[i];
        let alpha = if clip { ab } else { a_s + ab - a_s * ab };
        [color(0), color(1), color(2), alpha]
    }
}

fn burn(b: f32, s: f32) -> f32 {
    if b >= 0.9999 {
        1.0
    } else if s <= 0.0 {
        0.0
    } else {
        1.0 - ((1.0 - b) / s).min(1.0)
    }
}

fn dodge(b: f32, s: f32) -> f32 {
    if b <= 0.0 {
        0.0
    } else if s >= 1.0 {
        1.0
    } else {
        (b / (1.0 - s)).min(1.0)
    }
}

fn screen(b: f32, s: f32) -> f32 {
    b + s - b * s
}

fn hard_light(b: f32, s: f32) -> f32 {
    if s <= 0.5 {
        b * 2.0 * s
    } else {
        screen(b, 2.0 * s - 1.0)
    }
}

/// How bright a colour looks, 0..=1.
pub fn brightness(color: [f32; 3]) -> f32 {
    lum(color)
}

fn lum(c: [f32; 3]) -> f32 {
    0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2]
}

fn min3(c: [f32; 3]) -> f32 {
    c[0].min(c[1]).min(c[2])
}

fn max3(c: [f32; 3]) -> f32 {
    c[0].max(c[1]).max(c[2])
}

fn sat(c: [f32; 3]) -> f32 {
    max3(c) - min3(c)
}

fn set_sat(c: [f32; 3], s: f32) -> [f32; 3] {
    let (low, range) = (min3(c), sat(c));
    if range <= 0.0 {
        return [0.0; 3];
    }
    c.map(|v| (v - low) / range * s)
}

fn set_lum(c: [f32; 3], l: f32) -> [f32; 3] {
    let shift = l - lum(c);
    let c = c.map(|v| v + shift);
    // Pull out-of-range colours towards grey, which keeps the luminosity.
    let (l, low, high) = (lum(c), min3(c), max3(c));
    let mut c = c;
    if low < 0.0 {
        c = c.map(|v| l + (v - l) * l / (l - low));
    }
    if high > 1.0 {
        c = c.map(|v| l + (v - l) * (1.0 - l) / (high - l));
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    const GREY: [f32; 3] = [0.5, 0.5, 0.5];

    #[test]
    fn known_results() {
        let check = |mode: BlendMode, b, s, expected: [f32; 3]| {
            let got = mode.mix(b, s);
            for i in 0..3 {
                assert!((got[i] - expected[i]).abs() < 1e-4, "{mode:?}: {got:?}");
            }
        };
        check(BlendMode::Multiply, GREY, [1.0, 0.5, 0.0], [0.5, 0.25, 0.0]);
        check(BlendMode::Screen, GREY, [1.0, 0.5, 0.0], [1.0, 0.75, 0.5]);
        check(
            BlendMode::Overlay,
            [0.25, 0.75, 1.0],
            GREY,
            [0.25, 0.75, 1.0],
        );
        check(BlendMode::Add, GREY, [0.7, 0.2, 0.0], [1.0, 0.7, 0.5]);
        let pale = [1.0, 0.8, 0.3];
        check(
            BlendMode::LinearBurn,
            pale,
            [0.6, 0.7, 0.2],
            [0.6, 0.5, 0.0],
        );
        let mixed = [0.9, 0.6, 0.1];
        check(BlendMode::LinearLight, GREY, mixed, [1.0, 0.7, 0.0]);
        check(BlendMode::PinLight, GREY, mixed, [0.8, 0.5, 0.2]);
        check(BlendMode::HardMix, GREY, mixed, [1.0, 1.0, 0.0]);
        check(BlendMode::Divide, GREY, [1.0, 0.5, 0.0], [0.5, 1.0, 1.0]);
        check(BlendMode::Subtract, GREY, mixed, [0.0, 0.0, 0.4]);
        check(BlendMode::Color, GREY, GREY, GREY);
        check(BlendMode::Luminosity, [1.0, 0.0, 0.0], [1.0; 3], [1.0; 3]);
    }

    #[test]
    fn every_mode_stays_in_range_and_shows_plainly_over_nothing() {
        let steps = [0.0, 0.2, 0.5, 0.9, 1.0];
        let colors: Vec<[f32; 3]> = steps
            .iter()
            .flat_map(|&r| steps.iter().map(move |&g| [r, g, 1.0 - r * g]))
            .collect();
        for mode in BlendMode::ALL {
            assert_eq!(BlendMode::from_key(mode.key()), Some(mode));
            for &b in &colors {
                for &s in &colors {
                    let got = mode.mix(b, s);
                    let fine = got.iter().all(|v| (-1e-4..=1.0001).contains(v));
                    assert!(fine, "{mode:?} {b:?} {s:?} gives {got:?}");
                }
                let source = [b[0], b[1], b[2], 1.0];
                assert_eq!(mode.composite([0.0; 4], source, 1.0, false), source);
                assert_eq!(mode.composite([0.0; 4], source, 1.0, true), [0.0; 4]);
            }
        }
    }
}
