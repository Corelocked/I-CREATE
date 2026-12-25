use glam::Vec2;
use std::f32::consts::TAU;

/// One of the colours that a gradient goes through.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GradientStop {
    /// 0 is where the gradient starts, 1 is where it ends.
    pub at: f32,
    /// sRGB-encoded, not premultiplied.
    pub color: [f32; 3],
    /// How opaque it is there.
    pub strength: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum GradientKind {
    /// Along a line.
    #[default]
    Straight,
    /// From a point outwards.
    Round,
    /// Along a line, and the same to the other side.
    Mirrored,
    /// Once around a point, clockwise.
    Around,
}

/// Colours that change across the canvas.
#[derive(Clone, Debug, PartialEq)]
pub struct Gradient {
    pub kind: GradientKind,
    pub from: Vec2,
    pub to: Vec2,
    /// In order, at least one and no more than [`MOST_STOPS`](Self::MOST_STOPS).
    pub stops: Vec<GradientStop>,
    /// Of all of it.
    pub strength: f32,
}

impl Gradient {
    pub const MOST_STOPS: usize = 8;

    /// Premultiplied colour of some stops. Between two of them it is the premultiplied colours
    /// that are mixed, so that transparent ends only fade and never turn grey.
    pub fn color_at(stops: &[GradientStop], t: f32) -> [f32; 4] {
        let color = |stop: &GradientStop| {
            let [r, g, b] = stop.color;
            [r, g, b, 1.0].map(|v| v * stop.strength)
        };
        let Some(first) = stops.first() else {
            return [0.0; 4];
        };
        let mut found = color(first);
        for pair in stops.windows(2) {
            let [a, b] = [pair[0], pair[1]];
            if t >= b.at {
                found = color(&b);
            } else if t > a.at {
                let part = (t - a.at) / (b.at - a.at);
                let (from, to) = (color(&a), color(&b));
                return std::array::from_fn(|i| from[i] + (to[i] - from[i]) * part);
            }
        }
        found
    }

    /// Premultiplied colour at a position on the canvas, without the noise that hides the steps
    /// between two colours. The shader has to match this.
    pub fn at(&self, pos: Vec2) -> [f32; 4] {
        let way = self.to - self.from;
        let from = pos - self.from;
        let length = way.length_squared().max(1e-6);
        let color = |t| Self::color_at(&self.stops, t);
        let found = match self.kind {
            GradientKind::Straight => color(from.dot(way) / length),
            GradientKind::Mirrored => color((from.dot(way) / length).abs()),
            GradientKind::Round => color(from.length() / length.sqrt()),
            GradientKind::Around => {
                let turn = way.perp_dot(from).atan2(way.dot(from)) / TAU;
                let t = turn - turn.floor();
                // Where the end meets the start, it is as soft as any other edge.
                let pixel = 1.0 / (TAU * from.length().max(0.5));
                let off = if t > 0.5 { t - 1.0 } else { t };
                let part = off / pixel + 0.5;
                if (0.0..=1.0).contains(&part) {
                    let (end, start) = (color(1.0), color(0.0));
                    std::array::from_fn(|i| end[i] + (start[i] - end[i]) * part)
                } else {
                    color(t)
                }
            }
        };
        found.map(|v| v * self.strength)
    }

    /// Whether there is any paint in it between two corners. May say yes where there is
    /// nearly none.
    pub fn touches(&self, lo: Vec2, hi: Vec2) -> bool {
        if self.strength <= 0.0 {
            return false;
        }
        let way = self.to - self.from;
        let length = way.length().max(1e-3);
        let along = |p: Vec2| (p - self.from).dot(way) / (length * length);
        let corners = [lo, hi, Vec2::new(lo.x, hi.y), Vec2::new(hi.x, lo.y)];
        let ends = |t: [f32; 4]| {
            let least = t.into_iter().fold(f32::INFINITY, f32::min);
            (least, t.into_iter().fold(f32::NEG_INFINITY, f32::max))
        };
        let (least, most) = match self.kind {
            GradientKind::Straight => ends(corners.map(along)),
            GradientKind::Mirrored => {
                let (least, most) = ends(corners.map(along));
                let nearest = if least <= 0.0 && most >= 0.0 {
                    0.0
                } else {
                    least.abs().min(most.abs())
                };
                (nearest, least.abs().max(most.abs()))
            }
            GradientKind::Round => {
                let (_, most) = ends(corners.map(|p| p.distance(self.from) / length));
                (self.from.distance(self.from.clamp(lo, hi)) / length, most)
            }
            GradientKind::Around => (0.0, 1.0),
        };
        // Rounding must never leave out a tile.
        let (least, most) = (least - 1.0 / length, most + 1.0 / length);
        let strength = |t| Self::color_at(&self.stops, t)[3];
        strength(least) > 0.0
            || strength(most) > 0.0
            || (self.stops.iter()).any(|s| s.strength > 0.0 && (least..=most).contains(&s.at))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::vec2;

    fn stop(at: f32, color: [f32; 3], strength: f32) -> GradientStop {
        GradientStop {
            at,
            color,
            strength,
        }
    }

    const RED: [f32; 3] = [1.0, 0.0, 0.0];
    const BLUE: [f32; 3] = [0.0, 0.0, 1.0];

    fn gradient(kind: GradientKind, stops: Vec<GradientStop>) -> Gradient {
        Gradient {
            kind,
            from: vec2(100.0, 100.0),
            to: vec2(200.0, 100.0),
            stops,
            strength: 1.0,
        }
    }

    #[test]
    fn colours_go_from_stop_to_stop() {
        let stops = [
            stop(0.2, RED, 1.0),
            stop(0.5, BLUE, 1.0),
            stop(0.5, RED, 0.5),
            stop(1.0, BLUE, 0.0),
        ];
        let at = |t| Gradient::color_at(&stops, t);
        assert_eq!(at(-3.0), [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(at(0.2), [1.0, 0.0, 0.0, 1.0]);
        let middle = at(0.35);
        assert!((middle[0] - 0.5).abs() < 1e-4 && (middle[2] - 0.5).abs() < 1e-4);
        assert_eq!(at(0.5), [0.5, 0.0, 0.0, 0.5], "a hard edge");
        // Where it fades, it stays red: nothing of a colour that cannot be seen mixes in.
        let faded = at(0.75);
        assert_eq!((faded[0], faded[2]), (faded[3], 0.0));
        assert_eq!(at(9.0), [0.0; 4]);
        assert_eq!(Gradient::color_at(&[], 0.5), [0.0; 4]);
    }

    #[test]
    fn every_kind_has_its_shape() {
        let stops = vec![stop(0.0, [0.0; 3], 0.0), stop(1.0, [0.0; 3], 1.0)];
        let at = |kind, x, y| gradient(kind, stops.clone()).at(vec2(x, y))[3];
        let close = |a: f32, b: f32| assert!((a - b).abs() < 1e-3, "{a} is not {b}");
        close(at(GradientKind::Straight, 150.0, 900.0), 0.5);
        close(at(GradientKind::Straight, 50.0, 100.0), 0.0);
        close(at(GradientKind::Mirrored, 50.0, 100.0), 0.5);
        close(at(GradientKind::Round, 100.0, 50.0), 0.5);
        close(at(GradientKind::Round, 900.0, 50.0), 1.0);
        // Down is a quarter of the way on the screen.
        close(at(GradientKind::Around, 100.0, 180.0), 0.25);
        close(at(GradientKind::Around, 20.0, 100.0), 0.5);
        close(at(GradientKind::Around, 100.0, 20.0), 0.75);
        close(at(GradientKind::Around, 180.0, 100.0), 0.5);
        // Without a length it is still a number.
        for kind in [
            GradientKind::Straight,
            GradientKind::Round,
            GradientKind::Mirrored,
            GradientKind::Around,
        ] {
            let mut g = gradient(kind, stops.clone());
            g.to = g.from;
            for pos in [g.from, vec2(3.0, 4.0)] {
                assert!(g.at(pos).iter().all(|v| v.is_finite()));
            }
        }
    }

    #[test]
    fn places_without_paint_are_known() {
        let kinds = [
            GradientKind::Straight,
            GradientKind::Round,
            GradientKind::Mirrored,
            GradientKind::Around,
        ];
        let fading = [
            vec![stop(0.0, RED, 1.0), stop(1.0, RED, 0.0)],
            vec![stop(0.0, RED, 0.0), stop(1.0, RED, 1.0)],
            vec![
                stop(0.4, RED, 0.0),
                stop(0.5, RED, 1.0),
                stop(0.6, RED, 0.0),
            ],
        ];
        let mut empty = 0;
        for (kind, stops) in kinds
            .iter()
            .flat_map(|k| fading.iter().map(move |s| (k, s)))
        {
            let mut g = gradient(*kind, stops.clone());
            g.to = vec2(160.0, 180.0);
            for i in 0..64 {
                let lo = vec2((i % 8) as f32, (i / 8) as f32) * 50.0 - 50.0;
                let hi = lo + 50.0;
                let any = (0..400).any(|j| {
                    let at = vec2((j % 20) as f32, (j / 20) as f32) * 2.5 + 1.25;
                    g.at(lo + at)[3] > 0.0
                });
                let said = g.touches(lo, hi);
                assert!(said || !any, "{kind:?} at {lo}");
                empty += !said as u32;
            }
        }
        assert!(empty > 100, "{empty}");
        let mut none = gradient(GradientKind::Around, fading[0].clone());
        none.strength = 0.0;
        assert!(!none.touches(Vec2::ZERO, Vec2::splat(500.0)));
    }
}
