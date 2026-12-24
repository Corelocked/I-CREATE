/// Hue, saturation and value of an sRGB-encoded colour, each 0..=1.
///
/// Colours are picked and kept this way because grey has no hue in RGB: a picker would forget
/// the hue whenever it passes through grey or black.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hsv {
    pub h: f32,
    pub s: f32,
    pub v: f32,
}

impl Hsv {
    pub fn to_rgb(self) -> [f32; 3] {
        let h = self.h.rem_euclid(1.0) * 6.0;
        [5.0, 3.0, 1.0].map(|offset| {
            let k = (offset + h) % 6.0;
            self.v * (1.0 - self.s * k.min(4.0 - k).clamp(0.0, 1.0))
        })
    }

    /// Falls back on the hue and saturation of `previous` where the colour has none.
    pub fn from_rgb([r, g, b]: [f32; 3], previous: Hsv) -> Self {
        let v = r.max(g).max(b);
        let range = v - r.min(g).min(b);
        if v <= 0.0 {
            return Self { v: 0.0, ..previous };
        }
        if range <= 0.0 {
            return Self {
                h: previous.h,
                s: 0.0,
                v,
            };
        }
        let h = if v == r {
            (g - b) / range
        } else if v == g {
            (b - r) / range + 2.0
        } else {
            (r - g) / range + 4.0
        };
        Self {
            h: (h / 6.0).rem_euclid(1.0),
            s: range / v,
            v,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_there_and_back() {
        let none = Hsv {
            h: 0.3,
            s: 0.7,
            v: 0.5,
        };
        let steps = [0.0, 0.25, 0.6, 1.0];
        for r in steps {
            for g in steps {
                for b in steps {
                    let hsv = Hsv::from_rgb([r, g, b], none);
                    let back = hsv.to_rgb();
                    for (a, b) in back.iter().zip([r, g, b]) {
                        assert!((a - b).abs() < 1e-5, "{hsv:?} gives {back:?}");
                    }
                }
            }
        }
        assert_eq!(Hsv::from_rgb([0.4; 3], none).h, 0.3);
        assert_eq!(Hsv::from_rgb([0.0; 3], none), Hsv { v: 0.0, ..none });
        let blue = Hsv::from_rgb([0.0, 0.0, 1.0], none);
        assert!((blue.h - 2.0 / 3.0).abs() < 1e-6);
    }
}
