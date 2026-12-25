//! Colours that stay lively when they are mixed.

use std::f32::consts::{PI, TAU};

/// How much of the way around the colour wheel is taken instead of the straight one, which
/// leads through grey.
const AROUND: f32 = 0.65;

/// `share` of `b` in `a`, both sRGB-encoded. The same as in `pigment.wgsl`.
///
/// Mixing is done where equal steps look equal (the Oklab colour space by Björn Ottosson).
/// Between two strong colours the path bends around grey, so that blue and yellow meet in a
/// muted green instead of mud.
pub fn mix_colors(a: [f32; 3], b: [f32; 3], share: f32) -> [f32; 3] {
    let ([la, xa, ya], [lb, xb, yb]) = (to_lab(a), to_lab(b));
    let mix = |a: f32, b: f32| a + (b - a) * share;
    let (ca, cb) = (xa.hypot(ya), xb.hypot(yb));
    // Grey has no place on the wheel.
    let around = AROUND * ca.min(cb) / ca.max(cb).max(1e-4);
    let from = ya.atan2(xa);
    let mut turn = yb.atan2(xb) - from;
    if turn > PI {
        turn -= TAU;
    } else if turn < -PI {
        turn += TAU;
    }
    let (sin, cos) = (from + turn * share).sin_cos();
    let c = mix(ca, cb);
    let bend = |straight: f32, wheel: f32| straight + (wheel - straight) * around;
    from_lab([
        mix(la, lb),
        bend(mix(xa, xb), c * cos),
        bend(mix(ya, yb), c * sin),
    ])
}

fn to_lab(rgb: [f32; 3]) -> [f32; 3] {
    let [r, g, b] = rgb.map(|v| {
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    });
    let l = (0.41222146 * r + 0.53633255 * g + 0.051445995 * b).cbrt();
    let m = (0.2119035 * r + 0.6806995 * g + 0.10739696 * b).cbrt();
    let s = (0.08830246 * r + 0.28171885 * g + 0.6299787 * b).cbrt();
    [
        0.21045426 * l + 0.7936178 * m - 0.004072047 * s,
        1.9779985 * l - 2.4285922 * m + 0.4505937 * s,
        0.025904037 * l + 0.78277177 * m - 0.80867577 * s,
    ]
}

fn from_lab([l, a, b]: [f32; 3]) -> [f32; 3] {
    let x = (l + 0.39633778 * a + 0.21580376 * b).powi(3);
    let y = (l - 0.105561346 * a - 0.06385417 * b).powi(3);
    let z = (l - 0.08948418 * a - 1.2914855 * b).powi(3);
    [
        4.0767417 * x - 3.3077116 * y + 0.23096994 * z,
        -1.268438 * x + 2.6097574 * y - 0.34131938 * z,
        -0.0041960863 * x - 0.7034186 * y + 1.7076147 * z,
    ]
    .map(|v| {
        let v = v.clamp(0.0, 1.0);
        if v <= 0.0031308 {
            v * 12.92
        } else {
            1.055 * v.powf(1.0 / 2.4) - 0.055
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: [f32; 3], b: [f32; 3]) {
        let near = a.iter().zip(b).all(|(a, b)| (a - b).abs() < 0.004);
        assert!(near, "{a:?} is not {b:?}");
    }

    #[test]
    fn mixing_starts_and_ends_with_the_colours_themselves() {
        let colors = [
            [1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
            [0.2, 0.7, 0.4],
            [0.0; 3],
            [1.0; 3],
            [0.5; 3],
        ];
        for a in colors {
            close(mix_colors(a, a, 0.5), a);
            for b in colors {
                close(mix_colors(a, b, 0.0), a);
                close(mix_colors(a, b, 1.0), b);
                close(mix_colors(a, b, 0.3), mix_colors(b, a, 0.7));
                // No jumps on the way.
                for i in 0..100 {
                    let at = |i: i32| mix_colors(a, b, i as f32 / 100.0);
                    let (p, q) = (at(i), at(i + 1));
                    assert!(p.iter().zip(q).all(|(p, q)| (p - q).abs() < 0.12));
                }
            }
        }
    }

    #[test]
    fn strong_colours_do_not_become_mud() {
        let strength = |[r, g, b]: [f32; 3]| r.max(g).max(b) - r.min(g).min(b);
        for (a, b) in [
            ([0.1, 0.2, 0.9], [1.0, 0.9, 0.1]),
            ([0.9, 0.1, 0.1], [0.1, 0.7, 0.3]),
            ([0.9, 0.1, 0.5], [0.1, 0.8, 0.8]),
        ] {
            let mixed = mix_colors(a, b, 0.5);
            assert!(strength(mixed) > 0.2, "{mixed:?}");
        }
        // Black and white have none to begin with, and get none.
        assert!(strength(mix_colors([0.0; 3], [1.0; 3], 0.5)) < 0.01);
    }
}
