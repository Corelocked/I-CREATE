//! What a layer of text says and how it looks, beside its pixels. Whoever has the fonts can draw
//! it anew from this.

use glam::{Affine2, Vec2};
use std::f32::consts::{FRAC_PI_2, PI};

/// Where the lines of a text are even.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextAlign {
    #[default]
    Left,
    Center,
    Right,
}

/// Which font a text was written with. It may not be on this device.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct FontRef {
    pub family: String,
    /// "Regular" or "Bold", for example.
    pub style: String,
    /// Of the file, and which of the fonts in it.
    pub hash: u64,
    pub index: u32,
}

/// A line around the letters.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextOutline {
    /// sRGB-encoded.
    pub color: [f32; 3],
    /// In font sizes, so that it grows with the letters.
    pub width: f32,
}

/// Text that can still be changed. Its own coordinates start at the top of the first line, where
/// the lines are aligned.
#[derive(Clone, Debug, PartialEq)]
pub struct TextBlock {
    pub content: String,
    pub font: FontRef,
    /// Of the font, in pixels of the canvas.
    pub size: f32,
    /// sRGB-encoded.
    pub color: [f32; 3],
    pub align: TextAlign,
    /// 1 is what the font wants.
    pub line_spacing: f32,
    /// Added between letters, in font sizes.
    pub letter_spacing: f32,
    pub bold: bool,
    pub italic: bool,
    pub outline: Option<TextOutline>,
    /// Where it starts on the canvas.
    pub pos: Vec2,
    /// Clockwise, in radians.
    pub angle: f32,
    /// Neither larger nor smaller, but wider or narrower, and mirrored if negative.
    pub stretch: Vec2,
    /// The box around the letters, in font sizes.
    pub bounds: [Vec2; 2],
}

impl Default for TextBlock {
    fn default() -> Self {
        Self {
            content: String::new(),
            font: FontRef::default(),
            size: 64.0,
            color: [0.0; 3],
            align: TextAlign::Left,
            line_spacing: 1.0,
            letter_spacing: 0.0,
            bold: false,
            italic: false,
            outline: None,
            pos: Vec2::ZERO,
            angle: 0.0,
            stretch: Vec2::ONE,
            bounds: [Vec2::ZERO; 2],
        }
    }
}

impl TextBlock {
    pub const SIZES: std::ops::RangeInclusive<f32> = 2.0..=6000.0;
    pub const LINE_SPACINGS: std::ops::RangeInclusive<f32> = 0.5..=3.0;
    pub const LETTER_SPACINGS: std::ops::RangeInclusive<f32> = -0.2..=1.0;
    pub const MOST_OUTLINE: f32 = 0.5;
    /// In bytes. Nobody writes a novel on a drawing.
    pub const MOST_TEXT: usize = 20_000;
    const MOST_STRETCH: f32 = 100.0;
    const FARTHEST: f32 = 1e6;

    /// From its own coordinates, in pixels, to the canvas.
    pub fn place(&self) -> Affine2 {
        Affine2::from_scale_angle_translation(self.stretch, self.angle, self.pos)
    }

    /// The box around the letters, in pixels, before it is placed.
    pub fn frame(&self) -> [Vec2; 2] {
        self.bounds.map(|p| p * self.size)
    }

    pub fn has_room(&self) -> bool {
        let [lo, hi] = self.bounds;
        lo.cmplt(hi).all()
    }

    /// Whether a place on the canvas is within the box around it.
    pub fn contains(&self, at: Vec2) -> bool {
        let at = self.place().inverse().transform_point2(at);
        let [lo, hi] = self.frame();
        self.has_room() && at.cmpge(lo).all() && at.cmple(hi).all()
    }

    /// The same text elsewhere, larger, turned or mirrored: `place` is from its own coordinates
    /// to the canvas. `None` if letters cannot be drawn that way, because they would lean or be too
    /// small or large.
    pub fn placed(&self, place: Affine2) -> Option<Self> {
        let (x_axis, y_axis) = (place.matrix2.x_axis, place.matrix2.y_axis);
        let sides = Vec2::new(x_axis.length(), y_axis.length());
        let straight = x_axis.dot(y_axis).abs() <= 2e-3 * sides.x * sides.y;
        if !place.is_finite() || !straight || sides.min_element() <= 0.0 {
            return None;
        }
        let mut angle = x_axis.y.atan2(x_axis.x);
        let mut stretch = sides;
        if place.matrix2.determinant() < 0.0 {
            stretch.y = -stretch.y;
            // Mirrored left to right rather than turned upside down as well.
            if angle.abs() > FRAC_PI_2 {
                angle -= PI * angle.signum();
                stretch = -stretch;
            }
        }
        let scale = (sides.x * sides.y).sqrt();
        // Exactly as it was, where it was only moved.
        let same = (scale - 1.0).abs() < 1e-5;
        let new = Self {
            size: if same { self.size } else { self.size * scale },
            pos: place.translation,
            angle,
            stretch: stretch / scale,
            ..self.clone()
        };
        new.is_valid().then_some(new)
    }

    /// The same after everything on the canvas went somewhere else.
    pub fn moved(&self, change: Affine2) -> Option<Self> {
        self.placed(change * self.place())
    }

    /// Whether all of this makes sense, for what comes from a file.
    pub fn is_valid(&self) -> bool {
        let within = |range: std::ops::RangeInclusive<f32>, v: f32| range.contains(&v);
        let color = |c: [f32; 3]| c.iter().all(|v| within(0.0..=1.0, *v));
        let near = |p: Vec2, most: f32| p.is_finite() && p.abs().max_element() <= most;
        let stretch = self.stretch.abs();
        self.content.len() <= Self::MOST_TEXT
            && self.font.family.len() + self.font.style.len() <= 1000
            && within(Self::SIZES, self.size)
            && color(self.color)
            && within(Self::LINE_SPACINGS, self.line_spacing)
            && within(Self::LETTER_SPACINGS, self.letter_spacing)
            && self
                .outline
                .is_none_or(|o| color(o.color) && within(0.0..=Self::MOST_OUTLINE, o.width))
            && near(self.pos, Self::FARTHEST)
            && self.angle.is_finite()
            && stretch.is_finite()
            && within(1.0 / Self::MOST_STRETCH..=Self::MOST_STRETCH, stretch.x)
            && within(1.0 / Self::MOST_STRETCH..=Self::MOST_STRETCH, stretch.y)
            && self.bounds.iter().all(|p| near(*p, Self::FARTHEST))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::vec2;

    fn block() -> TextBlock {
        TextBlock {
            content: "Hello".into(),
            size: 40.0,
            pos: vec2(100.0, 50.0),
            angle: 0.3,
            stretch: vec2(1.25, 0.8),
            bounds: [vec2(0.0, 0.0), vec2(2.0, 1.0)],
            ..Default::default()
        }
    }

    fn close(a: &TextBlock, change: Affine2, b: &TextBlock) {
        let (from, to) = (a.frame(), b.frame());
        for i in 0..2 {
            let wanted = (change * a.place()).transform_point2(from[i]);
            let found = b.place().transform_point2(to[i]);
            assert!(wanted.distance(found) < 0.05, "{wanted} is not {found}");
        }
    }

    #[test]
    fn follows_the_canvas() {
        let text = block();
        for (scale, angle, offset) in [
            (vec2(1.0, 1.0), 0.0, vec2(10.0, -4.0)),
            (vec2(2.5, 2.5), 1.0, vec2(0.0, 0.0)),
            (vec2(-1.0, 1.0), 0.0, vec2(500.0, 0.0)),
            (vec2(1.0, -1.0), 0.0, vec2(0.0, 500.0)),
        ] {
            let change = Affine2::from_scale_angle_translation(scale, angle, offset);
            let moved = text.moved(change).unwrap();
            close(&text, change, &moved);
            let area = moved.stretch.x * moved.stretch.y;
            assert!((area.abs() - 1.0).abs() < 1e-4);
            assert!((moved.size - 40.0 * scale.x.abs()).abs() < 1e-3);
            let back = moved.moved(change.inverse()).unwrap();
            close(&text, Affine2::IDENTITY, &back);
            assert!((back.angle - text.angle).abs() < 1e-4);
        }
    }

    #[test]
    fn letters_never_lean() {
        let change = Affine2::from_scale(vec2(2.0, 1.0));
        assert_eq!(block().moved(change), None, "it was turned");
        let straight = TextBlock {
            angle: 0.0,
            ..block()
        };
        let wide = straight.moved(change).unwrap();
        close(&straight, change, &wide);
        let tiny = Affine2::from_scale(Vec2::splat(0.01));
        assert_eq!(
            block().moved(tiny),
            None,
            "it would not be as small as its paint"
        );
        assert!(block().moved(Affine2::from_scale(Vec2::ZERO)).is_none());
        assert!(
            block()
                .moved(Affine2::from_scale(vec2(f32::NAN, 1.0)))
                .is_none()
        );
    }

    #[test]
    fn is_found_where_it_is() {
        let text = block();
        let middle = text.place().transform_point2(vec2(40.0, 20.0));
        assert!(text.contains(middle));
        assert!(!text.contains(vec2(99.0, 0.0)));
        assert!(!TextBlock::default().contains(Vec2::ZERO), "it is empty");
    }
}
