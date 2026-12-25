//! From the shapes of letters to pixels, with smooth edges.

use crate::layout::{EMBOLDEN, Layout};
use crate::{Book, Cut};
use core_engine::{CanvasSize, TILE_SIZE, TextBlock, TextOutline, TileCoord};
use glam::{Affine2, IVec2, Vec2, vec2};
use kurbo::{BezPath, Join, PathEl, StrokeOpts};
use std::collections::HashMap;

const TILE: usize = TILE_SIZE as usize;
/// How far lines may be from the curves they stand for, in pixels.
const TOLERANCE: f64 = 0.06;

/// Straight lines around a shape, in pixels.
struct Flat {
    lines: Vec<[Vec2; 2]>,
    lo: Vec2,
    hi: Vec2,
}

impl Flat {
    fn new(shape: &BezPath, to: kurbo::Affine) -> Self {
        let mut new = Self {
            lines: Vec::new(),
            lo: Vec2::MAX,
            hi: Vec2::MIN,
        };
        let point = |p: kurbo::Point| vec2(p.x as f32, p.y as f32);
        let (mut start, mut last) = (Vec2::ZERO, Vec2::ZERO);
        let mut line = |from: Vec2, to: Vec2| {
            if from != to && from.is_finite() && to.is_finite() {
                new.lines.push([from, to]);
                new.lo = new.lo.min(from).min(to);
                new.hi = new.hi.max(from).max(to);
            }
        };
        kurbo::flatten(to * shape, TOLERANCE, |element| match element {
            PathEl::MoveTo(p) => {
                line(last, start);
                (start, last) = (point(p), point(p));
            }
            PathEl::LineTo(p) => {
                line(last, point(p));
                last = point(p);
            }
            PathEl::ClosePath => {
                line(last, start);
                last = start;
            }
            // There are no curves left.
            _ => {}
        });
        line(last, start);
        new
    }
}

/// How much of each pixel in a part of the canvas is covered.
struct Mask {
    corner: IVec2,
    size: IVec2,
    cover: Vec<f32>,
    /// For the shape that is being added: how much more there is of it from each pixel on.
    edges: Vec<f32>,
}

impl Mask {
    fn new(corner: IVec2, size: IVec2) -> Self {
        let count = (size.x * size.y) as usize;
        Self {
            corner,
            size,
            cover: vec![0.0; count],
            edges: Vec::new(),
        }
    }

    fn add(&mut self, shape: &Flat, at: Vec2) {
        let offset = at - self.corner.as_vec2();
        let size = self.size.as_vec2();
        let lo = (shape.lo + offset).floor().max(Vec2::ZERO);
        let hi = (shape.hi + offset).ceil().min(size);
        if shape.lines.is_empty() || lo.cmpge(hi).any() {
            return;
        }
        let (left, top) = (lo.x as usize, lo.y as usize);
        let (width, height) = ((hi.x - lo.x) as usize, (hi.y - lo.y) as usize);
        let row = width + 2;
        self.edges.clear();
        self.edges.resize(row * height, 0.0);
        for line in &shape.lines {
            let [from, to] = line.map(|p| p + offset - lo);
            add_edge(&mut self.edges, (row, height), from, to);
        }
        for y in 0..height {
            let target = (top + y) * self.size.x as usize + left;
            let target = &mut self.cover[target..][..width];
            let mut sum = 0.0;
            for (cover, edge) in target.iter_mut().zip(&self.edges[y * row..]) {
                sum += edge;
                // Where letters touch, there should be no seam.
                *cover = cover.max(sum.abs().min(1.0));
            }
        }
    }
}

/// Add what lies to the right of a line, row by row. Goes up or down, and that is what makes
/// the inside of a shape different from the outside.
fn add_edge(edges: &mut [f32], (row, height): (usize, usize), from: Vec2, to: Vec2) {
    if from.y == to.y {
        return;
    }
    let (way, from, to) = if from.y < to.y {
        (1.0, from, to)
    } else {
        (-1.0, to, from)
    };
    let slope = (to.x - from.x) / (to.y - from.y);
    let most = (row - 2) as f32;
    let first = from.y.max(0.0);
    let last = to.y.min(height as f32);
    if first >= last {
        return;
    }
    let mut y = first as usize;
    let mut x = from.x + (first - from.y) * slope;
    while y < height && (y as f32) < last {
        let end = last.min((y + 1) as f32);
        let part = end - first.max(y as f32);
        let next = x + slope * part;
        let (a, b) = (x.min(next).clamp(0.0, most), x.max(next).clamp(0.0, most));
        add_row(&mut edges[y * row..][..row], part * way, a, b);
        x = next;
        y += 1;
    }
}

/// The part of a line within one row of pixels, `amount` high and from `a` to `b`.
fn add_row(row: &mut [f32], amount: f32, a: f32, b: f32) {
    let (start, end) = (a.floor(), b.ceil());
    let (first, last) = (start as usize, end as usize);
    if last <= first + 1 {
        // Within a single pixel.
        let share = (a + b) * 0.5 - start;
        row[first] += amount * (1.0 - share);
        row[first + 1] += amount * share;
        return;
    }
    // Each pixel gets what is right of the line in it. The sum up to there is subtracted, as
    // everything is added up later.
    let scale = 1.0 / (b - a);
    let mut before = 0.0;
    for (x, edge) in row[first..last].iter_mut().enumerate() {
        let left = (first + x) as f32;
        // How far down the line is where it enters and leaves this pixel.
        let enter = ((left - a) * scale).clamp(0.0, 1.0);
        let leave = ((left + 1.0 - a) * scale).clamp(0.0, 1.0);
        let inside = (a.max(left), b.min(left + 1.0));
        let middle = left + 1.0 - (inside.0 + inside.1) * 0.5;
        let covered = enter + (leave - enter) * middle;
        *edge += amount * (covered - before);
        before = covered;
    }
    row[last] += amount * (1.0 - before);
}

/// The letters of a layout, ready to be drawn into any part of the canvas.
struct Letters {
    fills: Vec<(Flat, Vec2)>,
    /// What is under the letters, if they have an outline.
    outlines: Vec<Flat>,
    /// For each letter, which of those it is made of.
    glyphs: Vec<(usize, Vec2)>,
}

impl Letters {
    fn new(layout: &Layout, outline: Option<f32>, to: Affine2) -> Self {
        let linear = to.matrix2.to_cols_array().map(f64::from);
        let linear = kurbo::Affine::new([linear[0], linear[1], linear[2], linear[3], 0.0, 0.0]);
        // Curves are made as smooth as they have to be for this size.
        let scale = linear.determinant().abs().sqrt().max(1e-6);
        let widened = |shape: &BezPath, by: f32| {
            let style = kurbo::Stroke::new(2.0 * by as f64).with_join(Join::Round);
            kurbo::stroke(shape, &style, &StrokeOpts::default(), TOLERANCE / scale)
        };
        let bolder = |cut: &Cut| if cut.embolden { EMBOLDEN * 0.5 } else { 0.0 };
        let mut new = Self {
            fills: Vec::new(),
            outlines: Vec::new(),
            glyphs: Vec::new(),
        };
        let mut known = HashMap::new();
        for glyph in &layout.glyphs {
            let key = (glyph.cut, glyph.id);
            let index = *known.entry(key).or_insert_with(|| {
                let shape = &layout.shapes[&key];
                let cut = &layout.cuts[glyph.cut];
                let mut fill = shape.clone();
                if cut.embolden && !shape.elements().is_empty() {
                    fill.extend(oriented(shape, widened(shape, bolder(cut))));
                }
                if let Some(outline) = outline
                    && !shape.elements().is_empty()
                {
                    let around = widened(shape, outline + bolder(cut));
                    new.outlines.push(Flat::new(&around, linear));
                } else if outline.is_some() {
                    new.outlines.push(Flat::new(shape, linear));
                }
                new.fills.push((Flat::new(&fill, linear), Vec2::ZERO));
                new.fills.len() - 1
            });
            new.glyphs.push((index, to.transform_point2(glyph.at)));
        }
        new
    }

    fn draw(&self, fill: &mut Mask, outline: Option<&mut Mask>) {
        for (index, at) in &self.glyphs {
            fill.add(&self.fills[*index].0, *at);
        }
        if let Some(outline) = outline {
            for (index, at) in &self.glyphs {
                outline.add(&self.outlines[*index], *at);
            }
        }
    }
}

/// Lines around a shape go the same way as those around the shape itself, or they would cancel
/// each other out.
fn oriented(shape: &BezPath, around: BezPath) -> BezPath {
    use kurbo::Shape;
    if (shape.area() < 0.0) == (around.area() < 0.0) {
        around
    } else {
        around.reverse_subpaths()
    }
}

/// The pixels of a text on the canvas: premultiplied tiles, without the empty ones. In rows from
/// the top.
pub fn draw(text: &TextBlock, layout: &Layout, canvas: CanvasSize) -> Vec<(TileCoord, Vec<u8>)> {
    let to = text.place() * Affine2::from_scale(Vec2::splat(text.size));
    let [lo, hi] = layout.bounds;
    let corners = [lo, vec2(hi.x, lo.y), hi, vec2(lo.x, hi.y)].map(|p| to.transform_point2(p));
    let size = IVec2::new(canvas.width as i32, canvas.height as i32);
    let lo = corners.into_iter().fold(Vec2::MAX, Vec2::min).floor();
    let hi = corners.into_iter().fold(Vec2::MIN, Vec2::max).ceil();
    // Before they are whole numbers, which may have no room for them.
    let (least, most) = (Vec2::ZERO, size.as_vec2());
    let lo = (lo - 1.0).clamp(least, most).as_ivec2();
    let hi = (hi + 1.0).clamp(least, most).as_ivec2();
    if layout.glyphs.is_empty() || lo.cmpge(hi).any() {
        return Vec::new();
    }
    let outline = text.outline.filter(|outline| outline.width > 0.0);
    let letters = Letters::new(layout, outline.map(|o| o.width), to);
    // Whole tiles, one row of them after the other.
    let tile = TILE as i32;
    let (first, last) = (lo / tile, (hi - 1) / tile);
    let mut tiles = Vec::new();
    for y in first.y..=last.y {
        let corner = IVec2::new(first.x, y) * tile;
        let end = (IVec2::new(last.x, y) + 1) * tile;
        let area = end.min(size) - corner;
        let mut fill = Mask::new(corner, area);
        let mut around = outline.map(|_| Mask::new(corner, area));
        letters.draw(&mut fill, around.as_mut());
        for x in first.x..=last.x {
            let from = ((x - first.x) * tile) as usize;
            let around = around.as_ref().zip(outline);
            if let Some(rgba) = tile_pixels(&fill, around, from, text.color) {
                let coord = TileCoord {
                    x: x as u32,
                    y: y as u32,
                };
                tiles.push((coord, rgba));
            }
        }
    }
    tiles
}

/// `None` if there is nothing in it.
fn tile_pixels(
    fill: &Mask,
    outline: Option<(&Mask, TextOutline)>,
    from: usize,
    color: [f32; 3],
) -> Option<Vec<u8>> {
    let (width, height) = (fill.size.x as usize, fill.size.y as usize);
    let columns = from..width.min(from + TILE);
    let row = |y: usize| y * width + columns.start..y * width + columns.end;
    let any = |mask: &Mask| (0..height).any(|y| mask.cover[row(y)].iter().any(|c| *c > 0.0));
    if !any(fill) && !outline.is_some_and(|(mask, _)| any(mask)) {
        return None;
    }
    let mut rgba = vec![0; TILE * TILE * 4];
    for y in 0..height {
        let target = rgba[y * TILE * 4..].as_chunks_mut::<4>().0.iter_mut();
        let range = row(y);
        for (i, target) in range.zip(target) {
            let own = fill.cover[i];
            let mut sum = [color[0] * own, color[1] * own, color[2] * own, own];
            if let Some((mask, outline)) = outline {
                let below = mask.cover[i].max(own) * (1.0 - own);
                for (sum, color) in sum.iter_mut().zip(outline.color.into_iter().chain([1.0])) {
                    *sum += color * below;
                }
            }
            *target = sum.map(|v| (v * 255.0).round() as u8);
        }
    }
    Some(rgba)
}

/// A line of text for a list, as coverage from 0 to 255.
pub struct Sample {
    pub width: usize,
    pub height: usize,
    pub alpha: Vec<u8>,
}

/// Write a word in the middle of a row that is `height` high, no wider than `most`.
pub fn sample(text: &TextBlock, book: &mut Book, height: usize, most: usize) -> Sample {
    let layout = Layout::new(text, book);
    let [lo, hi] = layout.bounds;
    let wide = ((hi.x - lo.x) * text.size).ceil().max(1.0);
    let width = (wide as usize).min(most.max(1));
    // Fonts with high lines are not smaller for it, but shifted.
    let line = layout.cuts[0].face.height;
    let middle = (height as f32 - line * text.size) * 0.5;
    let to = Affine2::from_scale_angle_translation(
        Vec2::splat(text.size),
        0.0,
        vec2(-lo.x * text.size, middle),
    );
    let mut mask = Mask::new(IVec2::ZERO, IVec2::new(width as i32, height as i32));
    Letters::new(&layout, None, to).draw(&mut mask, None);
    let alpha = mask.cover.iter().map(|c| (c * 255.0).round() as u8);
    Sample {
        width,
        height,
        alpha: alpha.collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BUILT_IN;
    use core_engine::{FontRef, TextAlign};
    use std::f32::consts::FRAC_PI_2;

    const CANVAS: CanvasSize = CanvasSize {
        width: 1000,
        height: 700,
    };

    fn book() -> Book {
        Book::new(Vec::new(), Vec::new())
    }

    fn text(content: &str, family: &str) -> TextBlock {
        TextBlock {
            content: content.into(),
            font: FontRef {
                family: family.into(),
                ..Default::default()
            },
            size: 80.0,
            pos: vec2(100.0, 100.0),
            ..Default::default()
        }
    }

    fn picture(text: &TextBlock) -> Vec<[u8; 4]> {
        let layout = Layout::new(text, &mut book());
        let mut all = vec![[0; 4]; (CANVAS.width * CANVAS.height) as usize];
        for (coord, rgba) in draw(text, &layout, CANVAS) {
            let [x0, y0] = coord.origin();
            for (i, pixel) in rgba.as_chunks::<4>().0.iter().enumerate() {
                let (x, y) = (x0 + i as u32 % 256, y0 + i as u32 / 256);
                if x < CANVAS.width && y < CANVAS.height {
                    all[(y * CANVAS.width + x) as usize] = *pixel;
                } else {
                    assert_eq!(*pixel, [0; 4], "beyond the canvas");
                }
            }
        }
        all
    }

    fn ink(picture: &[[u8; 4]]) -> f64 {
        picture.iter().map(|p| p[3] as f64 / 255.0).sum()
    }

    fn save(name: &str, pixels: &[[u8; 4]]) {
        // On white, to look at.
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/tmp");
        std::fs::create_dir_all(folder).unwrap();
        let mut out = format!("P6 {} {} 255\n", CANVAS.width, CANVAS.height).into_bytes();
        for p in pixels {
            out.extend([p[0], p[1], p[2]].map(|c| c + (255 - p[3])));
        }
        std::fs::write(format!("{folder}/{name}.ppm"), out).unwrap();
    }

    #[test]
    fn edges_are_exact() {
        // A square of 10.5 by 4.25 pixels, seen in two halves.
        let mut path = BezPath::new();
        path.move_to((0.25, 0.5));
        for p in [(10.75, 0.5), (10.75, 4.75), (0.25, 4.75)] {
            path.line_to(p);
        }
        path.close_path();
        for shape in [path.clone(), path.reverse_subpaths()] {
            let flat = Flat::new(&shape, kurbo::Affine::IDENTITY);
            let mut sum = 0.0;
            for corner in [IVec2::new(0, 0), IVec2::new(0, 3)] {
                let mut mask = Mask::new(corner, IVec2::new(20, 3));
                mask.add(&flat, Vec2::ZERO);
                sum += mask.cover.iter().sum::<f32>();
                assert!(mask.cover.iter().all(|c| (0.0..=1.0).contains(c)));
            }
            assert!((sum - 10.5 * 4.25).abs() < 1e-3, "{sum}");
        }
        // A triangle, whose long side crosses many pixels in each row.
        let mut path = BezPath::new();
        path.move_to((1.0, 1.0));
        path.line_to((41.0, 1.0));
        path.line_to((1.0, 4.0));
        path.close_path();
        let mut mask = Mask::new(IVec2::ZERO, IVec2::new(50, 6));
        mask.add(&Flat::new(&path, kurbo::Affine::IDENTITY), Vec2::ZERO);
        let sum: f32 = mask.cover.iter().sum();
        assert!((sum - 60.0).abs() < 1e-2, "{sum}");
    }

    #[test]
    fn letters_grow_and_turn_without_changing() {
        for (name, _) in crate::LICENCES {
            let small = text("Añejo, 24!", name);
            let ink_of = |t: &TextBlock| ink(&picture(t));
            let one = ink_of(&small);
            assert!(one > 2000.0, "{name}: {one}");
            let large = TextBlock {
                size: 160.0,
                pos: vec2(20.0, 100.0),
                ..small.clone()
            };
            let ratio = ink_of(&large) / one;
            assert!((ratio - 4.0).abs() < 0.05, "{name}: {ratio}");
            let turned = TextBlock {
                angle: FRAC_PI_2,
                pos: vec2(300.0, 50.0),
                ..small.clone()
            };
            let mirrored = TextBlock {
                stretch: vec2(-1.0, 1.0),
                pos: vec2(900.0, 100.0),
                ..small.clone()
            };
            for other in [turned, mirrored] {
                let ratio = ink_of(&other) / one;
                assert!((ratio - 1.0).abs() < 0.01, "{name}: {ratio}");
            }
        }
    }

    #[test]
    fn lines_are_aligned_and_apart() {
        let mut book = book();
        let mut t = text("wide line\nii", "Nunito");
        let mut middles = Vec::new();
        for align in [TextAlign::Left, TextAlign::Center, TextAlign::Right] {
            t.align = align;
            let layout = Layout::new(&t, &mut book);
            let second = layout.glyphs.iter().filter(|g| g.at.y > 1.5);
            middles.push(second.map(|g| g.at.x).sum::<f32>() / 2.0);
            let [lo, hi] = layout.bounds;
            assert!(match align {
                TextAlign::Left => lo.x.abs() < 0.1,
                TextAlign::Center => (lo.x + hi.x).abs() < 0.1,
                TextAlign::Right => hi.x.abs() < 0.1,
            });
        }
        assert!(middles[0] > 0.0 && middles[1].abs() < 0.2 && middles[2] < 0.0);
        let height = |t: &TextBlock, book: &mut Book| {
            let [lo, hi] = Layout::new(t, book).bounds;
            hi - lo
        };
        let one = height(&t, &mut book);
        t.line_spacing = 2.0;
        t.letter_spacing = 0.5;
        let two = height(&t, &mut book);
        assert!(two.y > one.y * 1.8 && two.x > one.x + 3.5);
    }

    #[test]
    fn missing_letters_come_from_other_fonts() {
        let mut book = book();
        // Bangers has no Cyrillic.
        let layout = Layout::new(&text("Hi \u{416}", "Bangers"), &mut book);
        assert!(layout.missing.is_empty() && !layout.replaced);
        assert_eq!(layout.cuts.len(), 2);
        let layout = Layout::new(&text("a \u{4e00}\u{4e00} b\u{200d}", "Bangers"), &mut book);
        assert_eq!(layout.missing, ['\u{4e00}']);
        let seen = |g: &&crate::layout::Glyph| {
            let shape = &layout.shapes[&(g.cut, g.id)];
            !shape.elements().is_empty()
        };
        assert_eq!(layout.glyphs.iter().filter(seen).count(), 2, "no boxes");
        assert!(Layout::new(&text("a", "Not Here"), &mut book).replaced);
        // Put together from two.
        let layout = Layout::new(&text("n\u{303}", "Bangers"), &mut book);
        assert!(layout.cuts.len() == 1 && layout.missing.is_empty());
    }

    #[test]
    fn every_direction_is_shaped() {
        let mut book = Book::new(Vec::new(), system_folders());
        let layout = Layout::new(&text("abc \u{5d0}\u{5d1}\u{5d2} def", "Nunito"), &mut book);
        println!("{:?} missing", layout.missing);
        if layout.missing.is_empty() {
            let hebrew = layout.glyphs.iter().filter(|g| g.cut == 1);
            let xs: Vec<_> = hebrew.map(|g| g.at.x).collect();
            assert_eq!(xs.len(), 3);
            assert!(xs.is_sorted());
        }
        let all = "Ab \u{645}\u{631}\u{62d}\u{628}\u{627}\n\u{928}\u{92e}\u{938}\u{94d}\u{924}\u{947}\n\u{3053}\u{3093}\u{306b}\u{3061}\u{306f} \u{4e16}\u{754c} \u{1f600}";
        let mut t = text(all, "Bangers");
        t.outline = Some(TextOutline {
            color: [1.0, 0.8, 0.0],
            width: 0.08,
        });
        let layout = Layout::new(&t, &mut book);
        println!("{:?} missing, {} fonts", layout.missing, layout.cuts.len());
        let mut all = vec![[0; 4]; (CANVAS.width * CANVAS.height) as usize];
        for (coord, rgba) in draw(&t, &layout, CANVAS) {
            let [x0, y0] = coord.origin();
            for (i, pixel) in rgba.as_chunks::<4>().0.iter().enumerate() {
                let (x, y) = (x0 + i as u32 % 256, y0 + i as u32 / 256);
                if x < CANVAS.width && y < CANVAS.height {
                    all[(y * CANVAS.width + x) as usize] = *pixel;
                }
            }
        }
        save("text scripts", &all);
    }

    fn system_folders() -> Vec<std::path::PathBuf> {
        vec!["C:/Windows/Fonts".into(), "/usr/share/fonts".into()]
    }

    #[test]
    fn styles_look_different() {
        let plain = text("Speech Bubble", "Comic Neue");
        let ink_of = |t: &TextBlock| ink(&picture(t));
        let bold = |family: &str| {
            let plain = text("Speech Bubble", family);
            let bold = TextBlock {
                bold: true,
                ..plain.clone()
            };
            ink_of(&bold) / ink_of(&plain)
        };
        // With a font of its own, one of any weight, and one that has to be made bold.
        for family in ["Comic Neue", "Nunito", "Patrick Hand"] {
            assert!(bold(family) > 1.15, "{family}: {}", bold(family));
        }
        let outlined = TextBlock {
            color: [1.0; 3],
            italic: true,
            outline: Some(TextOutline {
                color: [0.0; 3],
                width: 0.06,
            }),
            ..plain.clone()
        };
        let pixels = picture(&outlined);
        save("text outline", &pixels);
        assert!(ink(&pixels) > ink_of(&plain) * 1.5);
        assert!(pixels.contains(&[255; 4]) && pixels.contains(&[0, 0, 0, 255]));
        let valid = |p: &[u8; 4]| p[..3].iter().all(|c| *c <= p[3]);
        assert!(pixels.iter().all(valid), "premultiplied");
    }

    #[test]
    fn samples_fit() {
        let mut book = book();
        for (_, bytes) in BUILT_IN {
            let face = crate::Face::read(std::sync::Arc::new(bytes)).unwrap();
            let t = TextBlock {
                content: face[0].info.family.clone(),
                font: face[0].info.font_ref(),
                size: 30.0,
                ..Default::default()
            };
            let s = sample(&t, &mut book, 48, 200);
            assert!(s.width <= 200 && s.alpha.len() == s.width * 48);
            assert!(s.alpha.iter().any(|a| *a > 200));
        }
    }

    #[test]
    fn marks_that_no_font_has_are_told() {
        let mut book = book();
        // An enclosing circle, which joins the letter before it.
        let layout = Layout::new(&text("n\u{20dd}", "Bangers"), &mut book);
        assert_eq!(layout.missing, ['\u{20dd}']);
        assert_eq!(layout.cuts.len(), 1, "the letter stays in its own font");
    }

    #[test]
    fn odd_texts_and_places_do_no_harm() {
        let mut book = book();
        let odd: Vec<char> = "a \n\t\r\u{0}\u{b}\u{c}\u{1c}\u{1e}\u{85}\u{ad}\u{200d}\u{200f}\u{202e}\
             \u{2028}\u{2029}\u{2067}\u{2069}\u{fe0f}\u{feff}\u{301}\u{5d0}\u{628}\u{1f600}\u{e0041}"
            .chars()
            .collect();
        let mut seed = 7u32;
        for _ in 0..3000 {
            let mut next = || {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                seed as usize
            };
            let content: String = (0..next() % 12).map(|_| odd[next() % odd.len()]).collect();
            let t = text(&content, "Nunito");
            let layout = Layout::new(&t, &mut book);
            draw(&t, &layout, CanvasSize::new(300, 200));
        }
        // As large, wide and far away as a file may say.
        for (stretch, pos) in [
            (vec2(100.0, 0.01), vec2(0.0, 0.0)),
            (vec2(-100.0, 100.0), vec2(-1e6, 1e6)),
        ] {
            let t = TextBlock {
                size: 6000.0,
                stretch,
                pos,
                align: TextAlign::Center,
                ..text(&"WWWWWWWWWW".repeat(1000), "Nunito")
            };
            assert!(t.is_valid());
            let layout = Layout::new(&t, &mut book);
            draw(&t, &layout, CanvasSize::new(300, 200));
        }
    }
}
