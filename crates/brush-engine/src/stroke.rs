use crate::random::{Channel, random};
use crate::{Brush, Follow};
use glam::{Affine2, Vec2};
use std::collections::VecDeque;
use std::f32::consts::PI;
use std::sync::Arc;

/// How far a fully turned up stabilizer trails behind the pen, in seconds.
const MAX_LAG: f32 = 0.25;
/// Width at the very tip of a taper. Thinner, the dabs would come apart.
const TAPER_TIP: f32 = 0.15;
/// Points on the screen per second that count as fast.
const FAST: f32 = 2500.0;
/// How quickly the speed that brushes follow changes, in seconds.
const SPEED_LAG: f32 = 0.05;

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
    /// 0..=1. Set by [`Stroke::push`].
    pub speed: f32,
}

/// One stamp of the brush.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Dab {
    pub pos: Vec2,
    /// Half extents along and across `angle`.
    pub radii: Vec2,
    pub angle: f32,
    pub hardness: f32,
    pub flow: f32,
    pub grain: f32,
    /// Pixels after which the paper repeats.
    pub grain_scale: f32,
    /// Where on the canvas the paper begins.
    pub grain_from: Vec2,
    /// Whether the tip is mirrored along and across `angle`.
    pub flip: [bool; 2],
    /// From the dab before to this one, without any scatter.
    pub shift: Vec2,
    /// Shaped by the brush's image instead of being round.
    pub image: bool,
}

impl Dab {
    /// Half size of the axis-aligned box that contains this dab, with room for its soft edge.
    pub fn reach(&self) -> f32 {
        let radius = if self.image {
            // Up to the corners.
            self.radii.length()
        } else {
            self.radii.max_element()
        };
        radius * (1.0 + 0.5 / self.radii.min_element())
    }

    /// The same dab somewhere else, turned or mirrored, but of the same size.
    pub fn moved(&self, by: &Affine2) -> Dab {
        let axis = by.transform_vector2(Vec2::from_angle(self.angle));
        let mirrored = by.matrix2.determinant() < 0.0;
        let pos = by.transform_point2(self.pos);
        Dab {
            pos,
            angle: axis.to_angle(),
            flip: [self.flip[0], self.flip[1] != mirrored],
            shift: by.transform_vector2(self.shift),
            // Paper that moves with the dabs begins where they are.
            grain_from: if self.grain_from == Vec2::ZERO {
                Vec2::ZERO
            } else {
                pos
            },
            ..*self
        }
    }
}

/// Places evenly spaced dabs along a Catmull-Rom spline through the samples.
///
/// A spline segment needs the sample after it, so the newest segment is always pending. Clone
/// the stroke and [`finish`](Self::finish) the clone to draw it provisionally.
#[derive(Clone, Debug)]
pub struct Stroke {
    brush: Arc<Brush>,
    /// Decides everything random.
    seed: u64,
    /// The latest sample, and the position that trails behind it.
    stabilized: Option<(StrokePoint, Vec2)>,
    /// The last three samples, oldest first.
    recent: Vec<StrokePoint>,
    /// Distance to travel before the next dab.
    until_next: f32,
    travelled: f32,
    /// How many times dabs were placed.
    steps: u32,
    /// Close enough to the end to become thinner if the stroke ends now, with the distance
    /// travelled up to there and how wide they are already at the start of the stroke.
    held: VecDeque<(f32, f32, Dab)>,
    /// Points on the screen for each pixel of the canvas.
    scale: f32,
    /// The sample before, and the speed there.
    before: Option<(Vec2, f64, f32)>,
    /// Where dabs were placed last.
    last_stamp: Option<Vec2>,
}

impl Stroke {
    pub fn new(brush: Brush, seed: u64) -> Self {
        Self {
            brush: Arc::new(brush),
            seed,
            stabilized: None,
            recent: Vec::with_capacity(4),
            until_next: 0.0,
            travelled: 0.0,
            steps: 0,
            held: VecDeque::new(),
            scale: 1.0,
            before: None,
            last_stamp: None,
        }
    }

    /// How large the canvas is shown, so that speed feels the same however near it is.
    pub fn at_scale(self, scale: f32) -> Self {
        Self { scale, ..self }
    }

    fn speed(&mut self, point: &StrokePoint) -> f32 {
        let mut speed = 0.0;
        if let Some((pos, time, before)) = self.before {
            let passed = (point.time - time) as f32;
            if passed <= 0.0 {
                return before;
            }
            let now = pos.distance(point.pos) * self.scale / passed / FAST;
            speed = before + (now.min(1.0) - before) * (1.0 - (-passed / SPEED_LAG).exp());
        }
        self.before = Some((point.pos, point.time, speed));
        speed
    }

    pub fn push(&mut self, point: StrokePoint, dabs: &mut Vec<Dab>) {
        let speed = self.speed(&point);
        let point = StrokePoint { speed, ..point };
        let lag = self.brush.stabilizer.clamp(0.0, 1.0) * MAX_LAG;
        let mut pos = point.pos;
        if lag > 0.0 {
            if let Some((last, trailing)) = self.stabilized {
                let passed = (point.time - last.time).max(0.0) as f32;
                pos = point.pos.lerp(trailing, (-passed / lag).exp());
            }
            self.stabilized = Some((point, pos));
        }
        self.add(StrokePoint { pos, ..point }, dabs);
    }

    fn add(&mut self, point: StrokePoint, dabs: &mut Vec<Dab>) {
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
            // Mark the spot right away, so a tap leaves a dot. If its looks depend on where the
            // stroke goes, that has to wait.
            [p] => {
                if !self.first_dab_waits() {
                    self.stamp(&p, 0.0, dabs);
                }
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

    fn first_dab_waits(&self) -> bool {
        self.brush.follow == Follow::Stroke || self.brush.taper_start > 0.0
    }

    /// Catch up with the pen and draw what is pending.
    pub fn finish(mut self, dabs: &mut Vec<Dab>) {
        if let Some((last, _)) = self.stabilized {
            self.add(last, dabs);
        }
        match *self.recent.as_slice() {
            [p] if self.steps == 0 => {
                // Only a tap, which has no beginning or end to thin out.
                self.without_tapers().stamp(&p, 0.0, dabs);
                return;
            }
            [a, b] => self.segment(mirror(&b, &a), a, b, mirror(&a, &b), dabs),
            [a, b, c] => self.segment(a, b, c, mirror(&b, &c), dabs),
            _ => {}
        }
        let (total, taper) = (self.travelled, self.brush.taper_end_length());
        dabs.extend(self.held.iter().map(|&(at, start, mut dab)| {
            if total > 0.0 {
                // Where the two ends of a short stroke meet, the thinner one counts.
                let end = taper_width((total - at) / taper);
                dab.radii = thick_enough(dab.radii * (end.min(start) / start));
            }
            dab
        }));
        // Hardly anyone taps without moving at all, so a very short stroke is still a dot. It
        // shrinks as the stroke becomes longer.
        let tapered = self.brush.taper_start > 0.0 || self.brush.taper_end > 0.0;
        let dot = 1.0 - total / self.brush.size;
        if tapered
            && total > 0.0
            && dot > TAPER_TIP
            && let [.., from, to] = *self.recent.as_slice()
        {
            let first = dabs.len();
            let direction = (to.pos - from.pos).to_angle();
            self.without_tapers().stamp(&to, direction, dabs);
            for dab in &mut dabs[first..] {
                dab.radii = thick_enough(dab.radii * dot);
            }
        }
    }

    fn without_tapers(mut self) -> Self {
        let brush = Arc::make_mut(&mut self.brush);
        (brush.taper_start, brush.taper_end) = (0.0, 0.0);
        self
    }

    /// How wide the start of the stroke leaves a dab placed now.
    fn start_width(&self) -> f32 {
        let length = self.brush.taper_start * self.brush.size;
        if length > 0.0 {
            taper_width(self.travelled / length)
        } else {
            1.0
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
        let direction = (to.pos - from.pos).to_angle();
        let before = self.travelled;
        if self.steps == 0 && length > 0.0 {
            self.stamp(from, direction, dabs);
        }
        while travelled + self.until_next <= length {
            travelled += self.until_next;
            let mut at = lerp(from, to, travelled / length);
            at.pos = from.pos.lerp(to.pos, travelled / length);
            self.travelled = before + travelled;
            self.stamp(&at, direction, dabs);
        }
        self.until_next -= length - travelled;
        self.travelled = before + length;
        let taper = self.brush.taper_end_length();
        while let Some((at, _, dab)) = self.held.front()
            && self.travelled - at >= taper
        {
            dabs.push(*dab);
            self.held.pop_front();
        }
    }

    /// Place the dabs that belong to one position.
    fn stamp(&mut self, p: &StrokePoint, direction: f32, dabs: &mut Vec<Dab>) {
        let shift = self.last_stamp.map_or(Vec2::ZERO, |last| p.pos - last);
        self.last_stamp = Some(p.pos);
        for copy in 0..self.brush.count.clamp(1, Brush::MAX_COUNT) {
            let missing = random(self.seed, self.steps, copy, Channel::Count);
            if copy > 0 && missing < self.brush.count_jitter {
                continue;
            }
            let dab = self.dab(p, direction, copy, shift);
            if self.brush.taper_end > 0.0 {
                self.held
                    .push_back((self.travelled, self.start_width(), dab));
            } else {
                dabs.push(dab);
            }
        }
        self.steps += 1;
        self.until_next = self.spacing(p);
    }

    fn diameter(&self, p: &StrokePoint) -> f32 {
        let pressure = p.pressure.clamp(0.0, 1.0).powf(self.brush.pressure_gamma);
        let thinner = match self.brush.speed_size {
            by if by >= 0.0 => by * p.speed,
            by => -by * (1.0 - p.speed),
        };
        self.brush.size
            * (self.brush.min_size + (1.0 - self.brush.min_size) * pressure)
            * (1.0 - 0.9 * thinner.min(1.0))
    }

    fn spacing(&self, p: &StrokePoint) -> f32 {
        // Below half a pixel more dabs only cost time.
        (self.diameter(p) * self.brush.safe_spacing()).max(0.5)
    }

    fn dab(&self, p: &StrokePoint, direction: f32, copy: u32, shift: Vec2) -> Dab {
        let b = &self.brush;
        let random = |channel| random(self.seed, self.steps, copy, channel);
        let either_way = |channel| random(channel) * 2.0 - 1.0;
        let diameter = self.diameter(p);
        let stray = Vec2::new(either_way(Channel::ScatterX), either_way(Channel::ScatterY));
        let radius = diameter * 0.5 * (1.0 - b.size_jitter * random(Channel::Size));
        let pressure = p.pressure.clamp(0.0, 1.0).powf(b.pressure_gamma);
        // Pens are rarely held upright; widening only starts past a normal writing angle.
        let tilt = ((p.tilt.to_degrees() - 30.0) / 30.0).clamp(0.0, 1.0);
        let widen = 1.0 + b.tilt_widening * tilt;
        let turned = match b.follow {
            Follow::Nothing => 0.0,
            Follow::Pen => p.azimuth,
            Follow::Stroke => direction,
        };
        let radii = Vec2::new(radius * widen, radius * b.roundness);
        let pos = p.pos + stray * b.scatter * diameter;
        Dab {
            pos,
            radii: thick_enough(radii * self.start_width()),
            angle: turned + b.angle + either_way(Channel::Angle) * b.angle_jitter * PI,
            hardness: b.hardness,
            flow: b.flow
                * (b.min_flow + (1.0 - b.min_flow) * pressure)
                * (1.0 - b.flow_jitter * random(Channel::Flow)),
            grain: b.grain,
            grain_scale: b.grain_scale,
            grain_from: if b.grain_moves { pos } else { Vec2::ZERO },
            flip: [
                b.flip_x && random(Channel::FlipX) < 0.5,
                b.flip_y && random(Channel::FlipY) < 0.5,
            ],
            shift,
            image: b.tip.is_some(),
        }
    }
}

/// Thinner dabs would fall between pixels.
fn thick_enough(radii: Vec2) -> Vec2 {
    radii.max(Vec2::splat(0.25))
}

/// Share of the full width this far, 0..=1, from the tip of a taper to where it ends.
fn taper_width(along: f32) -> f32 {
    TAPER_TIP + (1.0 - TAPER_TIP) * along.clamp(0.0, 1.0)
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
        speed: mix(a.speed, b.speed),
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
            speed: 0.0,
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
        let mut stroke = Stroke::new(brush, 1);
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
        for brush in Brush::presets() {
            let whole = draw(brush.clone(), &points);
            let mut parts = Vec::new();
            let mut stroke = Stroke::new(brush, 1);
            for &p in &points {
                stroke.push(p, &mut parts);
                // Drawing the provisional tail must not disturb the real stroke.
                stroke.clone().finish(&mut Vec::new());
            }
            stroke.finish(&mut parts);
            assert_eq!(whole, parts);
        }
    }

    #[test]
    fn every_brush_leaves_something_on_a_tap() {
        for brush in Brush::presets() {
            let dabs = draw(brush.clone(), &[point(5.0, 5.0, 1.0)]);
            assert_eq!(dabs.len(), brush.count as usize);
            let least = brush.size * 0.5 * (1.0 - brush.size_jitter);
            assert!(dabs.iter().all(|d| d.radii.x >= least), "{}", brush.name);
        }
    }

    #[test]
    fn tapers_thin_out_the_ends_only() {
        let points = [0.0, 100.0, 200.0, 300.0, 400.0].map(|x| point(x, 0.0, 1.0));
        let brush = Brush {
            size: 20.0,
            taper_start: 2.0,
            taper_end: 4.0,
            ..brush("Ink")
        };
        let dabs = draw(brush, &points);
        assert!(dabs.is_sorted_by_key(|d| d.pos.x));
        assert!(dabs[0].radii.x < 2.0 && dabs.last().unwrap().radii.x < 2.0);
        for d in &dabs {
            let inside = (d.pos.x - 40.0).min(320.0 - d.pos.x);
            if inside.abs() > 1.0 {
                assert_eq!(d.radii.x == 10.0, inside > 0.0, "at {}", d.pos.x);
            }
        }
    }

    #[test]
    fn a_tap_that_slips_is_still_a_dot() {
        let width = |brush: &Brush, slip: f32| {
            let points = [0.0, slip * 0.5, slip].map(|x| point(x, 0.0, 1.0));
            let dabs = draw(brush.clone(), &points);
            dabs.iter().map(|d| d.radii.y * 2.0).fold(0.0, f32::max)
        };
        let both = brush("Lettering");
        let start = Brush {
            taper_end: 0.0,
            ..both.clone()
        };
        let end = Brush {
            taper_start: 0.0,
            ..both.clone()
        };
        for brush in [both, start, end] {
            let mut before = width(&brush, 0.0);
            assert_eq!(before, brush.size);
            // No sudden changes either, which would flicker while drawing. Dabs come one at a
            // time, so it cannot be perfectly smooth.
            for tenths in 1..600 {
                let now = width(&brush, tenths as f32 * 0.1);
                assert!((now - before).abs() < 1.0, "{before} to {now}");
                before = now;
            }
            assert!(width(&brush, 3.0) > brush.size * 0.9);
        }
    }

    #[test]
    fn flat_tips_leave_no_gaps() {
        for follow in [Follow::Nothing, Follow::Stroke] {
            for angle in [0.0, 1.0, PI / 2.0] {
                let flat = Brush {
                    size: 200.0,
                    roundness: 0.05,
                    follow,
                    angle,
                    ..brush("Ink")
                };
                let down = [0.0, 300.0].map(|y| point(0.0, y, 1.0));
                for pair in draw(flat, &down).windows(2) {
                    let (sin, cos) = pair[0].angle.sin_cos();
                    let thickness = (pair[0].radii * Vec2::new(sin, cos)).length() * 2.0;
                    let gap = pair[1].pos.y - pair[0].pos.y;
                    assert!(gap < thickness * 0.5, "{gap} of {thickness}");
                }
            }
        }
    }

    #[test]
    fn long_thin_ends_of_huge_brushes_stay_affordable() {
        let huge = Brush {
            size: 1000.0,
            taper_end: 10.0,
            count: 16,
            spacing: 0.01,
            ..brush("Ink")
        };
        let mut stroke = Stroke::new(huge, 1);
        for i in 0..100 {
            stroke.push(point(i as f32 * 300.0, 0.0, 1.0), &mut Vec::new());
            assert!(stroke.held.len() <= 64, "{}", stroke.held.len());
        }
    }

    #[test]
    fn the_stabilizer_calms_a_shaky_hand_and_arrives_anyway() {
        let shaky: Vec<_> = (0..=200)
            .map(|i| {
                let y = if i % 2 == 0 { 3.0 } else { -3.0 };
                StrokePoint {
                    time: i as f64 / 125.0,
                    ..point(i as f32 * 4.0, y, 1.0)
                }
            })
            .collect();
        let sway = |stabilizer| {
            let brush = Brush {
                stabilizer,
                ..brush("Ink")
            };
            let dabs = draw(brush, &shaky);
            assert!(dabs.last().unwrap().pos.distance(shaky[200].pos) < 2.0);
            // Without the start, and the last stretch that catches up.
            let middle = dabs.iter().filter(|d| (200.0..500.0).contains(&d.pos.x));
            middle.map(|d| d.pos.y.abs()).fold(0.0, f32::max)
        };
        assert!(sway(0.0) > 2.9);
        assert!(sway(0.5) < 0.3);
    }

    #[test]
    fn tips_turn_with_the_stroke_from_the_first_dab() {
        let brush = Brush {
            follow: Follow::Stroke,
            ..brush("Ink")
        };
        let down = [0.0, 50.0, 100.0].map(|y| point(0.0, y, 1.0));
        for d in draw(brush, &down) {
            assert!((d.angle - PI / 2.0).abs() < 1e-3, "{}", d.angle);
        }
    }

    #[test]
    fn scattered_dabs_stray_as_far_as_they_are_told() {
        let brush = Brush {
            size: 10.0,
            scatter: 2.0,
            count: 3,
            size_jitter: 0.5,
            ..brush("Ink")
        };
        let line = [0.0, 500.0].map(|x| point(x, 0.0, 1.0));
        let dabs = draw(brush, &line);
        let farthest = dabs.iter().map(|d| d.pos.y.abs()).fold(0.0, f32::max);
        assert!((18.0..=20.0).contains(&farthest), "{farthest}");
        assert!(dabs.iter().all(|d| (2.5..=5.0).contains(&d.radii.x)));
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
    fn speed_changes_the_width_the_same_at_any_zoom() {
        let width = |speed_size: f32, step: f32, scale: f32| {
            let brush = Brush {
                speed_size,
                ..brush("Ink")
            };
            let mut dabs = Vec::new();
            let mut stroke = Stroke::new(brush, 1).at_scale(scale);
            for i in 0..60 {
                let p = StrokePoint {
                    time: i as f64 / 100.0,
                    ..point(i as f32 * step / scale, 0.0, 1.0)
                };
                stroke.push(p, &mut dabs);
            }
            dabs.last().unwrap().radii.x
        };
        assert_eq!(width(0.0, 30.0, 1.0), 12.0);
        assert!(width(1.0, 30.0, 1.0) < 3.0 && width(1.0, 0.5, 1.0) > 11.0);
        assert!(width(-1.0, 30.0, 1.0) > 11.0 && width(-1.0, 0.5, 1.0) < 3.0);
        assert!((width(1.0, 12.0, 1.0) - width(1.0, 12.0, 4.0)).abs() < 0.01);
    }

    #[test]
    fn shifts_lead_from_dab_to_dab() {
        let brush = Brush {
            scatter: 1.0,
            ..brush("Ink")
        };
        let line = [0.0, 100.0, 200.0].map(|x| point(x, 0.0, 1.0));
        let dabs = draw(brush, &line);
        assert_eq!(dabs[0].shift, Vec2::ZERO);
        let sum: Vec2 = dabs.iter().map(|d| d.shift).sum();
        assert!(sum.x > 197.0 && sum.x <= 200.0 && sum.y.abs() < 1e-3);
    }

    #[test]
    fn mirrored_dabs_are_mirror_images() {
        let dab = Dab {
            pos: Vec2::new(10.0, 5.0),
            angle: 0.5,
            shift: Vec2::new(3.0, 1.0),
            ..Dab::default()
        };
        let mirror = Affine2::from_scale(Vec2::new(-1.0, 1.0));
        let other = dab.moved(&mirror);
        assert_eq!(
            (other.pos, other.shift),
            (Vec2::new(-10.0, 5.0), Vec2::new(-3.0, 1.0))
        );
        // A point of the tip ends up where its mirror image is.
        let at = |d: &Dab, x: f32, y: f32| {
            let y = if d.flip[1] { -y } else { y };
            d.pos + Vec2::from_angle(d.angle).rotate(Vec2::new(x, y))
        };
        let expected = mirror.transform_point2(at(&dab, 4.0, 2.0));
        assert!(at(&other, 4.0, 2.0).distance(expected) < 1e-4);
        assert_eq!(other.moved(&mirror).flip, dab.flip);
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
