//! Turns the values of all kinds of pictures into premultiplied colours.

use super::records::Mode;
use super::rows::encoded;

/// How to read the values that belong together.
pub struct Colors {
    pub mode: Mode,
    pub palette: Vec<u8>,
    /// The number of the colour that is none.
    pub clear: Option<u8>,
    pub alpha: Alpha,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Alpha {
    None,
    Straight,
    /// Transparent colours were put on white, although it is known how opaque they are.
    OnWhite,
}

impl Colors {
    /// How many values there are for a colour.
    pub fn count(&self) -> u16 {
        match self.mode {
            Mode::Bitmap | Mode::Gray | Mode::Indexed => 1,
            Mode::Rgb | Mode::Lab => 3,
            Mode::Cmyk => 4,
        }
    }

    /// `rows` has one row for each value, and then how opaque they are.
    pub fn convert(&self, rows: &[Vec<u8>], out: &mut [u8]) {
        let out = out.as_chunks_mut::<4>().0.iter_mut().enumerate();
        match self.mode {
            Mode::Rgb => {
                for (x, out) in out {
                    *out = [rows[0][x], rows[1][x], rows[2][x], 255];
                }
            }
            Mode::Bitmap | Mode::Gray => {
                for (x, out) in out {
                    let v = rows[0][x];
                    *out = [v, v, v, 255];
                }
            }
            Mode::Indexed => {
                for (x, out) in out {
                    let index = rows[0][x];
                    *out = if self.clear == Some(index) {
                        [0; 4]
                    } else {
                        let part = |i: usize| self.palette[index as usize + i * 256];
                        [part(0), part(1), part(2), 255]
                    };
                }
            }
            Mode::Cmyk => {
                // 255 is no ink at all.
                for (x, out) in out {
                    let black = rows[3][x] as u32;
                    let mix = |i: usize| ((rows[i][x] as u32 * black + 127) / 255) as u8;
                    *out = [mix(0), mix(1), mix(2), 255];
                }
            }
            Mode::Lab => {
                for (x, out) in out {
                    let [r, g, b] = lab([rows[0][x], rows[1][x], rows[2][x]]);
                    *out = [r, g, b, 255];
                }
            }
        }
    }

    /// The second half, which needs to know how opaque all of it is.
    pub fn premultiply(&self, alpha: &[u8], line: &mut [u8]) {
        for (pixel, &a) in line.as_chunks_mut::<4>().0.iter_mut().zip(alpha) {
            let color = |v: u8| match self.alpha {
                Alpha::None => v,
                Alpha::Straight => ((v as u32 * a as u32 + 127) / 255) as u8,
                Alpha::OnWhite => (v as i32 + a as i32 - 255).clamp(0, a as i32) as u8,
            };
            *pixel = [color(pixel[0]), color(pixel[1]), color(pixel[2]), a];
        }
    }
}

/// White is that of paper in warm light, as in Photoshop.
fn lab([l, a, b]: [u8; 3]) -> [u8; 3] {
    let y = (l as f32 / 255.0 * 100.0 + 16.0) / 116.0;
    let (a, b) = (a as f32 - 128.0, b as f32 - 128.0);
    let part = |v: f32| {
        if v > 6.0 / 29.0 {
            v * v * v
        } else {
            (v - 4.0 / 29.0) * 3.0 * (6.0f32 / 29.0).powi(2)
        }
    };
    let x = 0.9642 * part(y + a / 500.0);
    let z = 0.8249 * part(y - b / 200.0);
    let y = part(y);
    let linear = [
        3.1339 * x - 1.6169 * y - 0.4906 * z,
        -0.9788 * x + 1.9161 * y + 0.0335 * z,
        0.0719 * x - 0.2290 * y + 1.4052 * z,
    ];
    linear.map(|v| (encoded(v.clamp(0.0, 1.0)) * 255.0).round() as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lab_colors_look_right() {
        let close = |lab_color, expected: [u8; 3]| {
            let got = lab(lab_color);
            let far = got.iter().zip(expected).any(|(a, b)| a.abs_diff(b) > 3);
            assert!(!far, "{got:?} is not {expected:?}");
        };
        close([255, 128, 128], [255, 255, 255]);
        close([0, 128, 128], [0, 0, 0]);
        close([137, 128, 128], [128, 128, 128]);
        // Red is 54, 81, 70 in this light.
        close([138, 209, 198], [255, 0, 0]);
    }
}
