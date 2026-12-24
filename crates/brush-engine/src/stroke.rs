use crate::Brush;
use glam::Vec2;

/// A pointer sample in canvas space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StrokePoint {
    pub pos: Vec2,
    /// 0..=1
    pub pressure: f32,
    /// Radians from perpendicular.
    pub tilt: f32,
    /// Radians, in canvas space.
    pub azimuth: f32,
    /// Seconds.
    pub time: f64,
}

/// One stamp of the brush.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Dab {
    pub pos: Vec2,
    /// Half extents along and across `angle`.
    pub radii: Vec2,
    pub angle: f32,
    pub hardness: f32,
    pub flow: f32,
    pub grain: f32,
}

impl Dab {
    /// Half size of the axis-aligned box that contains this dab, with room for its soft edge.
    pub fn reach(&self) -> f32 {
        self.radii.max_element() * (1.0 + 0.5 / self.radii.min_element())
    }
}

/// Places evenly spaced dabs along a Catmull-Rom spline through the samples.
///
/// A spline segment needs the sample after it, so the newest segment is always pending. Clone
/// the stroke and [`finish`](Self::finish) the clone to draw it provisionally.
#[derive(Clone, Debug)]
pub struct Stroke {
    brush: Brush,
    /// The last three samples, oldest first.
    recent: Vec<StrokePoint>,
    /// Distance to travel before the next dab.
    until_next: f32,
}

impl Stroke {
    pub fn new(brush: Brush) -> Self {
        Self {
            brush,
            recent: Vec::with_capacity(4),
            until_next: 0.0,
        }
    }

    pub fn push(&mut self, point: StrokePoint, dabs: &mut Vec<Dab>) {
        if let Some(last) = self.recent.last()
            && last.pos.distance_squared(point.pos) < 1e-4
        {
            // Leaning on a pen that does not move. A spline through coincident points is
            // undefined, so only remember the new pressure.
            let pos = last.pos;
            *self.recent.last_mut().unwrap() = StrokePoint { pos, ..point };
            return;
        }
        self.recent.push(point);
        match *self.recent.as_slice() {
            // Mark the spot right away, so a tap leaves a dot.
            [p] => {
                dabs.push(self.dab(&p));
                self.until_next = self.spacing(&p);
            }
            [_, _] => {}
            [a, b, c] => self.segment(mirror(&b, &a), a, b, c, dabs),
            [a, b, c, d] => {
                self.segment(a, b, c, d, dabs);
                self.recent.remove(0);
            }
            _ => unreachable!("at most four points are kept"),
        }
    }

    /// Draw the pending segment.
    pub fn finish(mut self, dabs: &mut Vec<Dab>) {
        match *self.recent.as_slice() {
            [a, b] => self.segment(mirror(&b, &a), a, b, mirror(&a, &b), dabs),
            [a, b, c] => self.segment(a, b, c, mirror(&b, &c), dabs),
            _ => {}
        }
    }

    /// Dabs from `b` to `c`.
    fn segment(
        &mut self,
        a: StrokePoint,
        b: StrokePoint,
        c: StrokePoint,
        d: StrokePoint,
        dabs: &mut Vec<Dab>,
    ) {
        let spline = Spline::new(a.pos, b.pos, c.pos, d.pos);
        // Short straight pieces: fine enough to look curved, and to follow size changes.
        let finest = self.spacing(&b).min(self.spacing(&c));
        let length = b.pos.distance(c.pos);
        let steps = (length / finest.clamp(0.5, 4.0)).ceil().clamp(1.0, 4096.0) as u32;
        let mut from = b;
        for step in 1..=steps {
            let t = step as f32 / steps as f32;
            let mut to = lerp(&b, &c, t);
            to.pos = spline.at(t);
            self.straight(&from, &to, dabs);
            from = to;
        }
    }

    fn straight(&mut self, from: &StrokePoint, to: &StrokePoint, dabs: &mut Vec<Dab>) {
        let length = from.pos.distance(to.pos);
        let mut travelled = 0.0;
        while travelled + self.until_next <= length {
            travelled += self.until_next;
            let mut at = lerp(from, to, travelled / length);
            at.pos = from.pos.lerp(to.pos, travelled / length);
            dabs.push(self.dab(&at));
            self.until_next = self.spacing(&at);
        }
        self.until_next -= length - travelled;
    }

    fn diameter(&self, p: &StrokePoint) -> f32 {
        let pressure = p.pressure.clamp(0.0, 1.0).powf(self.brush.pressure_gamma);
        self.brush.size * (self.brush.min_size + (1.0 - self.brush.min_size) * pressure)
    }

    fn spacing(&self, p: &StrokePoint) -> f32 {
        // Below half a pixel more dabs only cost time.
        (self.diameter(p) * self.brush.spacing).max(0.5)
    }

    fn dab(&self, p: &StrokePoint) -> Dab {
        let b = &self.brush;
        // Thinner dabs would fall between pixels.
        let radius = (self.diameter(p) * 0.5).max(0.25);
        let pressure = p.pressure.clamp(0.0, 1.0).powf(b.pressure_gamma);
        // Pens are rarely held upright; widening only starts past a normal writing angle.
        let tilt = ((p.tilt.to_degrees() - 30.0) / 30.0).clamp(0.0, 1.0);
        let widen = 1.0 + b.tilt_widening * tilt;
        Dab {
            pos: p.pos,
            radii: Vec2::new(radius * widen, radius),
            angle: p.azimuth,
            hardness: b.hardness,
            flow: b.flow * (b.min_flow + (1.0 - b.min_flow) * pressure),
            grain: b.grain,
        }
    }
}

/// `about`, continued past itself away from `p`.
fn mirror(p: &StrokePoint, about: &StrokePoint) -> StrokePoint {
    StrokePoint {
        pos: about.pos * 2.0 - p.pos,
        ..*about
    }
}

fn lerp(a: &StrokePoint, b: &StrokePoint, t: f32) -> StrokePoint {
    let mix = |a: f32, b: f32| a + (b - a) * t;
    // Azimuth wraps around; go the short way.
    let turn = (b.azimuth - a.azimuth + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU)
        - std::f32::consts::PI;
    StrokePoint {
        pos: a.pos.lerp(b.pos, t),
        pressure: mix(a.pressure, b.pressure),
        tilt: mix(a.tilt, b.tilt),
        azimuth: a.azimuth + turn * t,
        time: a.time + (b.time - a.time) * t as f64,
    }
}

/// Centripetal Catmull-Rom segment between the middle two points, as a cubic in 0..=1.
/// The centripetal form cannot loop or overshoot when samples are unevenly spaced.
struct Spline([Vec2; 4]);

impl Spline {
    fn new(p0: Vec2, p1: Vec2, p2: Vec2, p3: Vec2) -> Self {
        let knot = |a: Vec2, b: Vec2| a.distance(b).sqrt().max(1e-3);
        let (t01, t12, t23) = (knot(p0, p1), knot(p1, p2), knot(p2, p3));
        let chord = p2 - p1;
        let m1 = chord + ((p1 - p0) / t01 - (p2 - p0) / (t01 + t12)) * t12;
        let m2 = chord + ((p3 - p2) / t23 - (p3 - p1) / (t12 + t23)) * t12;
        Self([p1, m1, chord * 3.0 - m1 * 2.0 - m2, chord * -2.0 + m1 + m2])
    }

    fn at(&self, t: f32) -> Vec2 {
        let [a, b, c, d] = self.0;
        a + (b + (c + d * t) * t) * t
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(x: f32, y: f32, pressure: f32) -> StrokePoint {
        StrokePoint {
            pos: Vec2::new(x, y),
            pressure,
            tilt: 0.0,
            azimuth: 0.0,
            time: 0.0,
        }
    }

    fn brush(name: &str) -> Brush {
        Brush::presets()
            .into_iter()
            .find(|b| b.name == name)
            .unwrap()
    }

    fn draw(brush: Brush, points: &[StrokePoint]) -> Vec<Dab> {
        let mut dabs = Vec::new();
        let mut stroke = Stroke::new(brush);
        for &p in points {
            stroke.push(p, &mut dabs);
        }
        stroke.finish(&mut dabs);
        dabs
    }

    #[test]
    fn a_tap_leaves_one_dot() {
        let p = point(5.0, 5.0, 1.0);
        assert_eq!(draw(brush("Ink"), &[p]).len(), 1);
        assert_eq!(draw(brush("Ink"), &[p, p, p]).len(), 1);
    }

    #[test]
    fn dabs_are_evenly_spaced_however_the_samples_arrive() {
        let brush = brush("Ink");
        let expected = brush.size * brush.spacing;
        let sparse = [0.0, 300.0].map(|x| point(x, 0.0, 1.0));
        let uneven = [0.0, 3.0, 4.5, 90.0, 91.0, 220.0, 300.0].map(|x| point(x, 0.0, 1.0));
        for points in [&sparse[..], &uneven[..]] {
            let dabs = draw(brush.clone(), points);
            for pair in dabs.windows(2) {
                let gap = pair[0].pos.distance(pair[1].pos);
                assert!((gap - expected).abs() < 0.02, "gap {gap}, not {expected}");
            }
            assert!(300.0 - dabs.last().unwrap().pos.x < expected);
        }
    }

    #[test]
    fn a_circle_from_few_samples_stays_round() {
        let points: Vec<_> = (0..=16)
            .map(|i| {
                let a = i as f32 / 16.0 * std::f32::consts::TAU;
                point(100.0 * a.cos(), 100.0 * a.sin(), 1.0)
            })
            .collect();
        // Ends are extrapolated, so judge the inside of the stroke.
        let dabs = draw(brush("Ink"), &points);
        let inner = &dabs[dabs.len() / 8..dabs.len() * 7 / 8];
        for d in inner {
            // Straight lines between the samples would cut the corner by 1.9 px.
            assert!((d.pos.length() - 100.0).abs() < 0.3, "{}", d.pos.length());
        }
    }

    #[test]
    fn splitting_a_stroke_across_frames_changes_nothing() {
        let points: Vec<_> = (0..40)
            .map(|i| {
                let t = i as f32;
                point(t * 9.0, (t * 0.4).sin() * 60.0, 0.3 + 0.017 * t)
            })
            .collect();
        let whole = draw(brush("Pencil"), &points);
        let mut parts = Vec::new();
        let mut stroke = Stroke::new(brush("Pencil"));
        for &p in &points {
            stroke.push(p, &mut parts);
            // Drawing the provisional tail must not disturb the real stroke.
            stroke.clone().finish(&mut Vec::new());
        }
        stroke.finish(&mut parts);
        assert_eq!(whole, parts);
    }

    #[test]
    fn pressure_and_tilt_shape_the_dab() {
        let light = draw(brush("Ink"), &[point(0.0, 0.0, 0.1)])[0];
        let firm = draw(brush("Ink"), &[point(0.0, 0.0, 1.0)])[0];
        assert!(light.radii.x < firm.radii.x * 0.3);
        assert_eq!(firm.radii.x, 12.0);

        let mut p = point(0.0, 0.0, 1.0);
        p.tilt = 60f32.to_radians();
        p.azimuth = 1.0;
        let side = draw(brush("Pencil"), &[p])[0];
        assert_eq!(side.radii, Vec2::new(36.0, 6.0));
        assert_eq!(side.angle, 1.0);
        assert!(draw(brush("Pencil"), &[point(0.0, 0.0, 0.0)])[0].flow < 0.05);
    }

    #[test]
    fn hostile_input_stays_finite() {
        let mut points: Vec<_> = [0.0, 0.0, 1e-5, 5000.0, 5000.0, 0.0]
            .map(|x| point(x, x * 0.5, 2.0))
            .into();
        points.push(point(1.0, 1.0, -1.0));
        let dabs = draw(brush("Ink"), &points);
        assert!(dabs.len() < 30_000);
        assert!(
            dabs.iter()
                .all(|d| d.pos.is_finite() && d.radii.is_finite())
        );
    }
}
