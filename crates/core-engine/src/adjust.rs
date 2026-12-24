/// How the colours of some paint are to be changed. All zero changes nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Adjustment {
    /// Degrees, in the order red, yellow, green, blue.
    pub hue: f32,
    /// This and all below are -100..=100. The least is grey.
    pub saturation: f32,
    pub brightness: f32,
    pub contrast: f32,
    /// Towards blue or orange.
    pub warmth: f32,
    /// Like a negative. Comes before everything else.
    pub invert: bool,
}

/// The numbers that an [`Adjustment`] calculates with, for the GPU.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AdjustFactors {
    /// Cosine and sine of the angle around the axis from black to white.
    pub turn: [f32; 2],
    pub saturation: f32,
    pub brightness: f32,
    /// Up to 1 this is the steepness of a line, and beyond that the one of a curve.
    pub contrast: f32,
    pub tint: [f32; 3],
    pub invert: bool,
}

impl Adjustment {
    pub fn is_neutral(&self) -> bool {
        *self == Self::default()
    }

    pub fn factors(&self) -> AdjustFactors {
        let part = |v: f32| (v / 100.0).clamp(-1.0, 1.0);
        let stronger = |v: f32, most: f32| 1.0 + part(v) * if v > 0.0 { most - 1.0 } else { 1.0 };
        let (sin, cos) = self.hue.to_radians().sin_cos();
        let warmth = part(self.warmth);
        let less = if warmth > 0.0 {
            [0.0, 0.08, 0.4]
        } else {
            [0.35, 0.1, 0.0]
        };
        AdjustFactors {
            turn: [cos, sin],
            saturation: stronger(self.saturation, 3.0),
            brightness: 4f32.powf(part(self.brightness)),
            contrast: stronger(self.contrast, 5.0),
            tint: less.map(|v| 1.0 - v * warmth.abs()),
            invert: self.invert,
        }
    }

    /// The new version of a colour that is neither premultiplied nor linear. The shader has to
    /// match this.
    pub fn apply(&self, color: [f32; 3]) -> [f32; 3] {
        let f = self.factors();
        let c = color.map(|v| if f.invert { 1.0 - v } else { v });
        // The hue changes as in a colour wheel. The luminosity stays halfway to what it was: with
        // all of it blue would become a red that is nearly black, and without any of it yellow
        // would become a blue that is.
        let l = lum(c);
        let [cos, sin] = f.turn;
        let grey = (c[0] + c[1] + c[2]) / 3.0 * (1.0 - cos);
        let side = sin / 3f32.sqrt();
        let turned = [
            c[0] * cos + grey + (c[2] - c[1]) * side,
            c[1] * cos + grey + (c[0] - c[2]) * side,
            c[2] * cos + grey + (c[1] - c[0]) * side,
        ];
        // Scaling keeps colours pure that adding light would make pale.
        let turned = turned.map(|v| v.max(0.0));
        let new = lum(turned).max(1e-6);
        let scale = (l / new).sqrt();
        let l = new * scale;
        let c = fit(turned.map(|v| v * scale), l);
        let c = fit(c.map(|v| l + (v - l) * f.saturation), l);
        // A curve through black and white, so that neither of them turns grey.
        let gain = f.brightness / (1.0 + l * (f.brightness - 1.0));
        let c = fit(c.map(|v| v * gain), l * gain);
        let c = c.map(|v| contrast(v, f.contrast));
        [0, 1, 2].map(|i| (c[i] * f.tint[i]).clamp(0.0, 1.0))
    }
}

/// Away from the middle, or towards it. More of it bends rather than cuts off light and dark
/// colours.
fn contrast(v: f32, k: f32) -> f32 {
    let far = v * 2.0 - 1.0;
    let far = if k > 1.0 {
        far * k / (1.0 + far.abs() * (k - 1.0))
    } else {
        far * k
    };
    0.5 + far * 0.5
}

/// Pulls a colour of luminosity `l` that does not exist towards grey until it does.
fn fit(c: [f32; 3], l: f32) -> [f32; 3] {
    let l = l.clamp(0.0, 1.0);
    let low = c[0].min(c[1]).min(c[2]);
    let high = c[0].max(c[1]).max(c[2]);
    let mut much = 1.0f32;
    if low < 0.0 {
        much = l / (l - low);
    }
    if high > 1.0 {
        much = much.min((1.0 - l) / (high - l));
    }
    c.map(|v| l + (v - l) * much)
}

fn lum(c: [f32; 3]) -> f32 {
    0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2]
}

#[cfg(test)]
mod tests {
    use super::*;

    const NEUTRAL: Adjustment = Adjustment {
        hue: 0.0,
        saturation: 0.0,
        brightness: 0.0,
        contrast: 0.0,
        warmth: 0.0,
        invert: false,
    };
    const RED: [f32; 3] = [1.0, 0.0, 0.0];

    fn check(adjustment: Adjustment, color: [f32; 3], expected: [f32; 3]) {
        let got = adjustment.apply(color);
        for i in 0..3 {
            let fine = (got[i] - expected[i]).abs() < 2e-3;
            assert!(fine, "{adjustment:?} turns {color:?} into {got:?}");
        }
    }

    fn colors() -> Vec<[f32; 3]> {
        let steps = [0.0, 0.1, 0.5, 0.8, 1.0];
        let all = (0..125).map(|i| [i % 5, i / 5 % 5, i / 25]);
        all.map(|c| c.map(|i: usize| steps[i])).collect()
    }

    fn only(set: impl Fn(&mut Adjustment, f32)) -> impl Fn(f32) -> Adjustment {
        move |value| {
            let mut adjustment = NEUTRAL;
            set(&mut adjustment, value);
            adjustment
        }
    }

    #[test]
    fn nothing_changes_by_itself() {
        assert!(NEUTRAL.is_neutral());
        for c in colors() {
            check(NEUTRAL, c, c);
        }
    }

    #[test]
    fn the_hue_turns_and_the_luminosity_goes_halfway() {
        let hue = only(|a, v| a.hue = v);
        let green = (0.3f32 / 0.59).sqrt();
        check(hue(120.0), RED, [0.0, green, 0.0]);
        check(hue(-120.0), [0.0, green, 0.0], RED);
        for c in colors() {
            check(hue(180.0), c, hue(-180.0).apply(c));
            // Colours that no limit cuts off. Half a turn mirrors them around grey, and the
            // luminosity ends up halfway, in proportion, between that and what it was.
            let c = c.map(|v| 0.35 + v * 0.3);
            let mirrored = 2.0 * (c[0] + c[1] + c[2]) / 3.0 - lum(c);
            let new = lum(hue(180.0).apply(c));
            assert!(
                (new - (lum(c) * mirrored).sqrt()).abs() < 1e-3,
                "{c:?} {new}"
            );
        }
        for grey in [0.0, 0.3, 1.0] {
            check(hue(77.0), [grey; 3], [grey; 3]);
        }
    }

    #[test]
    fn saturation_goes_from_grey_to_strong_colours() {
        let saturation = only(|a, v| a.saturation = v);
        for c in colors() {
            check(saturation(-100.0), c, [lum(c); 3]);
            let strong = saturation(100.0).apply(c);
            assert!((lum(strong) - lum(c)).abs() < 1e-3);
        }
        check(saturation(100.0), [0.5; 3], [0.5; 3]);
        let [r, _, b] = saturation(50.0).apply([0.6, 0.5, 0.4]);
        assert!(r > 0.68 && b < 0.32, "{r} {b}");
    }

    #[test]
    fn brightness_keeps_black_white_and_colours() {
        let brightness = only(|a, v| a.brightness = v);
        for value in [-100.0, -30.0, 60.0, 100.0] {
            check(brightness(value), [0.0; 3], [0.0; 3]);
            check(brightness(value), [1.0; 3], [1.0; 3]);
        }
        check(brightness(100.0), [0.5; 3], [0.8; 3]);
        check(brightness(-100.0), [0.5; 3], [0.2; 3]);
        // Strong colours can get lighter and darker too.
        let [r, g, b] = brightness(100.0).apply(RED);
        assert!(r > 0.99 && g == b && g > 0.4, "{r} {g}");
        let [r, g, b] = brightness(-100.0).apply(RED);
        assert!(r < 0.4 && g.max(b) < 1e-3, "{r} {g}");
    }

    #[test]
    fn contrast_turns_around_the_middle() {
        let contrast = only(|a, v| a.contrast = v);
        for value in [-100.0, -30.0, 60.0, 100.0] {
            check(contrast(value), [0.5; 3], [0.5; 3]);
        }
        check(contrast(-100.0), RED, [0.5; 3]);
        check(contrast(-50.0), RED, [0.75, 0.25, 0.25]);
        check(contrast(100.0), RED, RED);
        let [dark, _, light] = contrast(100.0).apply([0.3, 0.5, 0.7]);
        assert!(dark < 0.13 && light > 0.87, "{dark} {light}");
        assert!(dark > 0.0 && light < 1.0, "details stay");
    }

    #[test]
    fn warmth_and_the_negative() {
        let warmth = only(|a, v| a.warmth = v);
        let [r, _, b] = warmth(100.0).apply([0.5; 3]);
        assert!(r > b + 0.15);
        let [r, _, b] = warmth(-100.0).apply([0.5; 3]);
        assert!(b > r + 0.15);
        check(warmth(50.0), [0.0; 3], [0.0; 3]);
        let negative = Adjustment {
            invert: true,
            ..NEUTRAL
        };
        check(negative, [0.2, 0.0, 1.0], [0.8, 1.0, 0.0]);
    }

    #[test]
    fn everything_moves_steadily_and_stays_in_range() {
        let set: [fn(&mut Adjustment, f32); 5] = [
            |a, v| a.hue = v * 1.8,
            |a, v| a.saturation = v,
            |a, v| a.brightness = v,
            |a, v| a.contrast = v,
            |a, v| a.warmth = v,
        ];
        let mut extremes = vec![NEUTRAL];
        for set in set {
            for adjustment in extremes.clone() {
                for value in [-100.0, 100.0] {
                    let mut more = adjustment;
                    set(&mut more, value);
                    extremes.push(more);
                }
            }
            for c in colors() {
                let mut last = only(set)(-100.0).apply(c);
                for value in -999..=1000 {
                    let new = only(set)(value as f32 * 0.1).apply(c);
                    let step = (0..3).map(|i| (new[i] - last[i]).abs());
                    assert!(step.fold(0.0, f32::max) < 0.02, "{c:?} jumps at {value}");
                    last = new;
                }
            }
        }
        for adjustment in extremes {
            for invert in [false, true] {
                for c in colors() {
                    let new = Adjustment {
                        invert,
                        ..adjustment
                    }
                    .apply(c);
                    let fine = new.iter().all(|v| (0.0..=1.0).contains(v));
                    assert!(fine, "{adjustment:?} turns {c:?} into {new:?}");
                }
            }
        }
    }
}
