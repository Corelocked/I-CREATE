//! Which glyphs a text needs, and where they go. Everything here is in font sizes, with y down
//! and the origin at the top of the first line, where the lines are aligned.

use crate::{Book, Cut, Face};
use core_engine::{TextAlign, TextBlock};
use glam::{Vec2, vec2};
use harfrust::unicode::{compose, script};
use harfrust::{Buffer, Direction, Feature, Script, ShapeOptions, ShaperFont, Tag};
use kurbo::{BezPath, Shape};
use std::collections::HashMap;
use std::ops::Range;
use unicode_bidi::BidiInfo;
use unicode_segmentation::UnicodeSegmentation;

/// How much heavier letters are that have to be made bold.
pub(crate) const EMBOLDEN: f32 = 0.035;
/// How far italic ones lean.
pub(crate) const SLANT: f64 = 0.21;
/// Broken fonts can have letters of any size.
const FARTHEST: f32 = 10_000.0;

/// Letters of these are joined, which spacing would tear apart.
const JOINED: [Script; 6] = [
    Script::ARABIC,
    Script::SYRIAC,
    Script::MONGOLIAN,
    Script::NKO,
    Script::DEVANAGARI,
    Script::BENGALI,
];

#[derive(Clone, Copy)]
pub(crate) struct Glyph {
    pub(crate) cut: usize,
    pub(crate) id: u32,
    pub(crate) at: Vec2,
}

pub struct Layout {
    pub(crate) cuts: Vec<Cut>,
    pub(crate) glyphs: Vec<Glyph>,
    /// The shape of each one that is used, made bold and italic if need be.
    pub(crate) shapes: HashMap<(usize, u32), BezPath>,
    /// The box around the lines and everything that sticks out of them.
    pub bounds: [Vec2; 2],
    /// Characters that no font has, each once.
    pub missing: Vec<char>,
    /// The font of the text is not there, so another one is used.
    pub replaced: bool,
}

/// Characters that show nothing by themselves.
fn is_hidden(c: char) -> bool {
    let joins = matches!(c as u32, 0xfe00..=0xfe0f | 0xe0000..=0xe0fff | 0x200b..=0x200f);
    joins || c.is_control() || matches!(c as u32, 0x2028..=0x202e | 0x2060..=0x206f | 0xfeff)
}

/// A piece of a line that is shaped at once.
struct Piece {
    range: Range<usize>,
    cut: usize,
    script: Script,
}

impl Layout {
    pub fn new(text: &TextBlock, book: &mut Book) -> Self {
        let own = book.cut(&text.font, text.bold, text.italic);
        let replaced = own.is_none() && !text.font.family.is_empty();
        let first = own.unwrap_or_else(|| book.standard(text.bold, text.italic));
        let (ascent, height) = (first.face.ascent, first.face.height * text.line_spacing);
        let mut new = Self {
            cuts: vec![first],
            glyphs: Vec::new(),
            shapes: HashMap::new(),
            bounds: [Vec2::ZERO; 2],
            missing: Vec::new(),
            replaced,
        };
        // They would be lines of their own, or as wide as nobody can know.
        let content = text.content.replace("\r\n", "\n");
        let content = content.replace(['\r', '\u{2028}', '\u{2029}', '\u{85}', '\u{b}'], "\n");
        let content = content.replace('\t', "    ");
        let mut bounds = None;
        for (index, line) in content.split('\n').enumerate() {
            let start = new.glyphs.len();
            let top = index as f32 * height;
            let mut x = 0.0;
            for (range, right_to_left) in visual(line) {
                new.write(
                    line,
                    range,
                    right_to_left,
                    text,
                    book,
                    (&mut x, top + ascent),
                );
            }
            let shift = match text.align {
                TextAlign::Left => 0.0,
                TextAlign::Center => -x * 0.5,
                TextAlign::Right => -x,
            };
            for glyph in &mut new.glyphs[start..] {
                glyph.at.x += shift;
            }
            let line = [
                vec2(shift, top),
                vec2(shift + x.max(0.05), top + height.max(ascent)),
            ];
            bounds = Some(union(bounds, line));
        }
        if new.glyphs.is_empty() {
            return new;
        }
        new.shape_glyphs();
        let around = text.outline.map_or(0.0, |outline| outline.width);
        let boxes: HashMap<_, _> = (new.shapes.iter())
            .filter(|(_, shape)| !shape.elements().is_empty())
            .map(|(key, shape)| (*key, shape.bounding_box()))
            .collect();
        for glyph in &new.glyphs {
            if let Some(ink) = boxes.get(&(glyph.cut, glyph.id)) {
                let grow = around + EMBOLDEN;
                let lo = vec2(ink.x0 as f32, ink.y0 as f32) + glyph.at - grow;
                let hi = vec2(ink.x1 as f32, ink.y1 as f32) + glyph.at + grow;
                bounds = Some(union(bounds, [lo, hi]));
            }
        }
        let limit = Vec2::splat(FARTHEST);
        new.bounds = bounds.unwrap_or_default().map(|p| p.clamp(-limit, limit));
        new
    }

    /// Add part of a line, which goes in one direction, from `x` on.
    fn write(
        &mut self,
        line: &str,
        range: Range<usize>,
        right_to_left: bool,
        text: &TextBlock,
        book: &mut Book,
        (x, baseline): (&mut f32, f32),
    ) {
        let mut pieces = self.pieces(line, range, text, book);
        if right_to_left {
            pieces.reverse();
        }
        for piece in pieces {
            let cut = &self.cuts[piece.cut];
            let weighed = cut.weight.map(|weight| cut.face.weighing(weight));
            let font = weighed.as_ref().unwrap_or(&cut.face.shaper);
            let scale = 1.0 / cut.face.units;
            let bolder = if cut.embolden { EMBOLDEN } else { 0.0 };
            let mut buffer = Buffer::new();
            buffer.push_str(&line[piece.range.clone()]);
            buffer.set_pre_context(&line[..piece.range.start]);
            buffer.set_post_context(&line[piece.range.end..]);
            buffer.set_direction(if right_to_left {
                Direction::RightToLeft
            } else {
                Direction::LeftToRight
            });
            buffer.set_script(Some(piece.script));
            buffer.guess_segment_properties();
            let spacing = if JOINED.contains(&piece.script) {
                0.0
            } else {
                text.letter_spacing
            };
            // Letters that are apart are not joined either.
            let off = [b"liga", b"clig"].map(|tag| Feature::new(Tag::new(tag), 0, ..));
            let features = if spacing == 0.0 { &[] } else { &off[..] };
            let options = ShapeOptions::new().features(features);
            if let Err(e) = harfrust::shape(&ShaperFont::new(font), &mut buffer, options) {
                log::error!("could not shape a text: {e}");
                continue;
            }
            let infos = buffer.glyph_infos();
            for (i, (info, pos)) in infos.iter().zip(buffer.glyph_positions()).enumerate() {
                let offset = vec2(pos.x_offset as f32, -pos.y_offset as f32) * scale;
                // An empty box would help nobody.
                if info.glyph_id != 0 {
                    self.glyphs.push(Glyph {
                        cut: piece.cut,
                        id: info.glyph_id,
                        at: vec2(*x, baseline) + offset,
                    });
                }
                *x += pos.x_advance as f32 * scale;
                let last = infos.get(i + 1).is_none_or(|n| n.cluster != info.cluster);
                if last && pos.x_advance != 0 {
                    *x += spacing + bolder;
                }
            }
            if !x.is_finite() {
                *x = 0.0;
            }
        }
    }

    /// Parts with the same font and script.
    fn pieces(
        &mut self,
        line: &str,
        range: Range<usize>,
        text: &TextBlock,
        book: &mut Book,
    ) -> Vec<Piece> {
        let mut pieces: Vec<Piece> = Vec::new();
        for (start, cluster) in line[range.clone()].grapheme_indices(true) {
            let start = range.start + start;
            let end = start + cluster.len();
            let cut = self.cut_for(cluster, text, book);
            let own = |s: &Script| ![Script::COMMON, Script::INHERITED].contains(s);
            let script = cluster.chars().map(|c| script(c as u32)).find(own);
            if let Some(last) = pieces.last_mut()
                && last.cut == cut
                && (script.is_none() || !own(&last.script) || script == Some(last.script))
            {
                last.range.end = end;
                last.script = script.unwrap_or(last.script);
                continue;
            }
            pieces.push(Piece {
                range: start..end,
                cut,
                script: script.unwrap_or(Script::COMMON),
            });
        }
        pieces
    }

    /// Which font has this character, with everything that is put on it.
    fn cut_for(&mut self, cluster: &str, text: &TextBlock, book: &mut Book) -> usize {
        let characters: Vec<_> = cluster
            .chars()
            .filter(|c| !is_hidden(*c) && !c.is_whitespace())
            .collect();
        let own = self.cuts[0].face.clone();
        if can_write(&own, &characters) {
            return 0;
        }
        // A letter stays in its own font if none has what is put on it as well.
        let helper = book.helper(&characters);
        let helper = helper.filter(|f| can_write(f, &characters) || !own.has(&characters)[0]);
        let face = helper.as_ref().unwrap_or(&own);
        if !can_write(face, &characters) {
            for (c, has) in characters.iter().zip(face.has(&characters)) {
                if !has && !self.missing.contains(c) {
                    self.missing.push(*c);
                }
            }
        }
        let Some(face) = helper else {
            return 0;
        };
        let known = self.cuts.iter().skip(1);
        let known = known.map(|cut| (cut.face.info.hash, cut.face.info.index));
        let wanted = (face.info.hash, face.info.index);
        if let Some(index) = known.into_iter().position(|cut| cut == wanted) {
            return index + 1;
        }
        self.cuts.push(Cut::new(face, text.bold, text.italic));
        self.cuts.len() - 1
    }

    fn shape_glyphs(&mut self) {
        for glyph in &self.glyphs {
            let cut = &self.cuts[glyph.cut];
            self.shapes.entry((glyph.cut, glyph.id)).or_insert_with(|| {
                let mut shape = cut.face.outline(glyph.id, cut.weight);
                if cut.slant {
                    let lean = [1.0, 0.0, -SLANT, 1.0, 0.0, 0.0];
                    shape.apply_affine(kurbo::Affine::new(lean));
                }
                shape
            });
        }
    }
}

/// Whether a font has all of these, or a letter that looks like them together, as shaping will
/// find out.
fn can_write(face: &Face, characters: &[char]) -> bool {
    let [first, marks @ ..] = characters else {
        return true;
    };
    let one = marks
        .iter()
        .try_fold(*first as u32, |all, mark| compose(all, *mark as u32));
    face.has(characters).iter().all(|has| *has)
        || one
            .and_then(char::from_u32)
            .is_some_and(|one| face.has(&[one])[0])
}

fn union(all: Option<[Vec2; 2]>, [lo, hi]: [Vec2; 2]) -> [Vec2; 2] {
    let [a, b] = all.unwrap_or([lo, hi]);
    [a.min(lo), b.max(hi)]
}

/// The parts of a line from left to right, and whether each is read from right to left.
fn visual(line: &str) -> Vec<(Range<usize>, bool)> {
    if line.is_empty() {
        return Vec::new();
    }
    let info = BidiInfo::new(line, None);
    let Some(paragraph) = info.paragraphs.first() else {
        return Vec::new();
    };
    let (levels, runs) = info.visual_runs(paragraph, 0..line.len());
    let turned = |run: Range<usize>| {
        let level = levels[run.start];
        (run, level.is_rtl())
    };
    runs.into_iter().map(turned).collect()
}
