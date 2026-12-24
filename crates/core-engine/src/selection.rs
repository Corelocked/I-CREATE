use crate::{CanvasSize, TILE_SIZE, TileCoord};
use glam::{IVec2, Vec2};
use std::collections::BTreeMap;
use std::sync::Arc;

const TILE: usize = TILE_SIZE as usize;
/// Lines that a row of pixels is cut into, for smooth edges.
const CUTS: usize = 4;
/// More edges than this are only confusing to look at.
const MAX_OUTLINE: usize = 400_000;

/// How two selections become one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Combine {
    #[default]
    Replace,
    Add,
    Subtract,
    Intersect,
}

/// How much of a tile is selected, where any of it is.
#[derive(Clone, Debug, PartialEq)]
pub enum Coverage {
    Full,
    /// One byte for each pixel, row by row.
    Part(Arc<[u8]>),
}

impl Coverage {
    pub fn at(&self, x: usize, y: usize) -> u8 {
        match self {
            Self::Full => 255,
            Self::Part(pixels) => pixels[y * TILE + x],
        }
    }
}

/// A part of the canvas with soft edges. Never empty.
#[derive(Clone, Debug, PartialEq)]
pub struct Selection {
    size: CanvasSize,
    tiles: BTreeMap<TileCoord, Coverage>,
}

impl Selection {
    /// Everything inside a line that ends where it began. Where it crosses itself, both parts
    /// are inside.
    pub fn polygon(size: CanvasSize, points: &[Vec2]) -> Option<Self> {
        let points: Vec<Vec2> = points.iter().copied().filter(|p| p.is_finite()).collect();
        if points.len() < 3 {
            return None;
        }
        let (width, height) = (size.width as usize, size.height as usize);
        // By the first row they reach.
        let mut edges: Vec<Vec<(Vec2, Vec2, f32)>> = vec![Vec::new(); height];
        for (i, &a) in points.iter().enumerate() {
            let b = points[(i + 1) % points.len()];
            let (top, bottom, way) = if a.y < b.y { (a, b, 1.0) } else { (b, a, -1.0) };
            if top.y < bottom.y && bottom.y > 0.0 && top.y < height as f32 {
                edges[top.y.max(0.0) as usize].push((top, bottom, way));
            }
        }
        let mut active: Vec<(Vec2, Vec2, f32)> = Vec::new();
        let mut crossings: Vec<(f32, f32)> = Vec::new();
        let mut sums = vec![0.0f32; width];
        Self::from_rows(size, |y, row| {
            active.append(&mut edges[y]);
            active.retain(|(_, bottom, _)| bottom.y > y as f32);
            if active.is_empty() {
                return;
            }
            sums.fill(0.0);
            for cut in 0..CUTS {
                let at = y as f32 + (cut as f32 + 0.5) / CUTS as f32;
                crossings.clear();
                for (top, bottom, way) in &active {
                    if top.y <= at && at < bottom.y {
                        let t = (at - top.y) / (bottom.y - top.y);
                        crossings.push((top.x + (bottom.x - top.x) * t, *way));
                    }
                }
                crossings.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
                let mut winding = 0.0;
                for pair in crossings.windows(2) {
                    winding += pair[0].1;
                    if winding != 0.0 {
                        add_span(&mut sums, pair[0].0, pair[1].0);
                    }
                }
            }
            for (out, sum) in row.iter_mut().zip(&sums) {
                *out = (sum * 255.0 / CUTS as f32).round().min(255.0) as u8;
            }
        })
    }

    /// The upright rectangle between two corners.
    pub fn rectangle(size: CanvasSize, a: Vec2, b: Vec2) -> Option<Self> {
        Self::polygon(size, &[a, Vec2::new(b.x, a.y), b, Vec2::new(a.x, b.y)])
    }

    pub fn all(size: CanvasSize) -> Self {
        let tiles = size.tiles().map(|coord| (coord, Coverage::Full));
        Self {
            size,
            tiles: tiles.collect(),
        }
    }

    /// From one byte for each pixel of the canvas.
    pub fn from_mask(size: CanvasSize, mask: &[u8]) -> Option<Self> {
        let width = size.width as usize;
        assert_eq!(mask.len(), width * size.height as usize);
        Self::from_rows(size, |y, row| {
            row.copy_from_slice(&mask[y * width..][..width]);
        })
    }

    /// `fill` gets each row of the canvas from top to bottom, filled with zeros.
    fn from_rows(size: CanvasSize, mut fill: impl FnMut(usize, &mut [u8])) -> Option<Self> {
        let (width, height) = (size.width as usize, size.height as usize);
        let (cols, rows) = size.tile_counts();
        let mut tiles = BTreeMap::new();
        let mut band = vec![0u8; width * TILE];
        for y in 0..rows {
            band.fill(0);
            let top = y as usize * TILE;
            let lines = TILE.min(height - top);
            for line in 0..lines {
                fill(top + line, &mut band[line * width..][..width]);
            }
            for x in 0..cols {
                let left = x as usize * TILE;
                let inside = TILE.min(width - left);
                let line = |i: usize| &band[i * width + left..][..inside];
                let any = (0..lines).any(|i| line(i).iter().any(|v| *v > 0));
                if !any {
                    continue;
                }
                let full = (0..lines).all(|i| line(i).iter().all(|v| *v == 255));
                let coverage = if full {
                    Coverage::Full
                } else {
                    let mut pixels = vec![0u8; TILE * TILE];
                    for i in 0..lines {
                        pixels[i * TILE..][..inside].copy_from_slice(line(i));
                    }
                    Coverage::Part(pixels.into())
                };
                tiles.insert(TileCoord { x, y }, coverage);
            }
        }
        (!tiles.is_empty()).then_some(Self { size, tiles })
    }

    pub fn size(&self) -> CanvasSize {
        self.size
    }

    /// `None` where nothing is selected.
    pub fn coverage(&self, coord: TileCoord) -> Option<&Coverage> {
        self.tiles.get(&coord)
    }

    pub fn tiles(&self) -> impl Iterator<Item = (TileCoord, &Coverage)> {
        self.tiles
            .iter()
            .map(|(coord, coverage)| (*coord, coverage))
    }

    pub fn at(&self, x: u32, y: u32) -> u8 {
        let coord = TileCoord {
            x: x / TILE_SIZE,
            y: y / TILE_SIZE,
        };
        let (x, y) = (x % TILE_SIZE, y % TILE_SIZE);
        self.coverage(coord)
            .map_or(0, |c| c.at(x as usize, y as usize))
    }

    /// `None` if nothing is left.
    pub fn combine(old: Option<&Self>, new: Option<&Self>, how: Combine) -> Option<Self> {
        let mix: fn(u8, u8) -> u8 = match how {
            Combine::Replace => return new.cloned(),
            Combine::Add => |a, b| a.max(b),
            Combine::Subtract => |a, b| share(a, 255 - b),
            Combine::Intersect => share,
        };
        let size = old.or(new)?.size;
        let mut tiles = BTreeMap::new();
        for coord in size.tiles() {
            let get = |s: Option<&'_ Self>| s.and_then(|s| s.coverage(coord).cloned());
            let mixed = match (get(old), get(new), how) {
                (a, None, Combine::Add | Combine::Subtract) => a,
                (None, b, Combine::Add) => b,
                (None, _, _) | (_, None, _) | (_, Some(Coverage::Full), Combine::Subtract) => None,
                (a, Some(Coverage::Full), Combine::Intersect) => a,
                (Some(Coverage::Full), b, Combine::Intersect) => b,
                (Some(Coverage::Full), _, Combine::Add)
                | (_, Some(Coverage::Full), Combine::Add) => Some(Coverage::Full),
                (Some(a), Some(b), _) => {
                    let pixels: Arc<[u8]> = (0..TILE * TILE)
                        .map(|i| {
                            let (x, y) = (i % TILE, i / TILE);
                            mix(a.at(x, y), b.at(x, y))
                        })
                        .collect();
                    pixels
                        .iter()
                        .any(|v| *v > 0)
                        .then_some(Coverage::Part(pixels))
                }
            };
            if let Some(mixed) = mixed {
                tiles.insert(coord, mixed);
            }
        }
        (!tiles.is_empty()).then_some(Self { size, tiles })
    }

    /// Everything else. `None` if that is nothing.
    pub fn inverted(&self) -> Option<Self> {
        let width = self.size.width as usize;
        Self::from_rows(self.size, |y, row| {
            self.read_row(y, row);
            debug_assert_eq!(row.len(), width);
            row.iter_mut().for_each(|v| *v = 255 - *v);
        })
    }

    /// Only in some of the tiles. `None` if nothing is left.
    pub fn within(mut self, keep: impl Fn(TileCoord) -> bool) -> Option<Self> {
        self.tiles.retain(|coord, _| keep(*coord));
        (!self.tiles.is_empty()).then_some(self)
    }

    /// Mirrored together with the canvas: upside down, or else left to right.
    pub fn flipped(&self, vertical: bool) -> Self {
        let height = self.size.height as usize;
        Self::from_rows(self.size, |y, row| {
            if vertical {
                self.read_row(height - 1 - y, row);
            } else {
                self.read_row(y, row);
                row.reverse();
            }
        })
        .expect("it was not empty before")
    }

    /// Cut or moved together with the canvas, whose new corner is at `origin` on the old one.
    /// `None` if nothing is left.
    pub fn cropped(&self, origin: IVec2, size: CanvasSize) -> Option<Self> {
        let mut old = vec![0u8; self.size.width as usize];
        // What stays, on the old canvas.
        let left = origin.x.max(0);
        let right = (origin.x + size.width as i32).min(self.size.width as i32);
        Self::from_rows(size, |y, row| {
            let y = y as i32 + origin.y;
            if left < right && (0..self.size.height as i32).contains(&y) {
                self.read_row(y as usize, &mut old);
                let kept = &old[left as usize..right as usize];
                row[(left - origin.x) as usize..][..kept.len()].copy_from_slice(kept);
            }
        })
    }

    /// The smallest box around it, as its first pixel and the one after its last.
    pub fn bounds(&self) -> [IVec2; 2] {
        let end = IVec2::new(self.size.width as i32, self.size.height as i32);
        let (mut min, mut max) = (end, IVec2::ZERO);
        for (coord, coverage) in self.tiles() {
            let origin = IVec2::from(coord.origin().map(|v| v as i32));
            let mut add = |from: IVec2, to: IVec2| {
                min = min.min(origin + from);
                max = max.max((origin + to).min(end));
            };
            match coverage {
                Coverage::Full => add(IVec2::ZERO, IVec2::splat(TILE as i32)),
                Coverage::Part(pixels) => {
                    for (y, row) in pixels.chunks(TILE).enumerate() {
                        let first = row.iter().position(|v| *v > 0);
                        let last = row.iter().rposition(|v| *v > 0);
                        if let (Some(first), Some(last)) = (first, last) {
                            let y = y as i32;
                            add(
                                IVec2::new(first as i32, y),
                                IVec2::new(last as i32 + 1, y + 1),
                            );
                        }
                    }
                }
            }
        }
        [min, max]
    }

    fn read_row(&self, y: usize, row: &mut [u8]) {
        for (x, part) in row.chunks_mut(TILE).enumerate() {
            let coord = TileCoord {
                x: x as u32,
                y: (y / TILE) as u32,
            };
            match self.coverage(coord) {
                None => part.fill(0),
                Some(Coverage::Full) => part.fill(255),
                Some(Coverage::Part(pixels)) => {
                    part.copy_from_slice(&pixels[y % TILE * TILE..][..part.len()]);
                }
            }
        }
    }

    /// Where it ends, as lines between pixels.
    pub fn outline(&self) -> Vec<[Vec2; 2]> {
        let (width, height) = (self.size.width as usize, self.size.height as usize);
        let mut lines = Vec::new();
        let mut above = vec![0u8; width];
        let mut row = vec![0u8; width];
        // Upright lines that go on from the row above, by where they start.
        let mut open: Vec<Option<usize>> = vec![None; width + 1];
        let close = |open: &mut Option<usize>, x: usize, y: usize, lines: &mut Vec<_>| {
            if let Some(from) = open.take() {
                let x = x as f32;
                lines.push([Vec2::new(x, from as f32), Vec2::new(x, y as f32)]);
            }
        };
        for y in 0..=height {
            if y < height {
                self.read_row(y, &mut row);
            } else {
                row.fill(0);
            }
            let mut from = None;
            for (x, open) in open.iter_mut().enumerate() {
                let inside = |row: &[u8], x: usize| row.get(x).is_some_and(|v| *v > 127);
                let here = inside(&row, x);
                if x < width && here != inside(&above, x) {
                    from.get_or_insert(x);
                } else if let Some(from) = from.take() {
                    let y = y as f32;
                    lines.push([Vec2::new(from as f32, y), Vec2::new(x as f32, y)]);
                }
                let before = x > 0 && inside(&row, x - 1);
                if here != before {
                    open.get_or_insert(y);
                } else {
                    close(open, x, y, &mut lines);
                }
            }
            if lines.len() > MAX_OUTLINE {
                break;
            }
            std::mem::swap(&mut above, &mut row);
        }
        lines
    }
}

fn share(a: u8, b: u8) -> u8 {
    ((a as u32 * b as u32 + 127) / 255) as u8
}

/// Add how much of each pixel lies between `from` and `to`.
fn add_span(sums: &mut [f32], from: f32, to: f32) {
    let (from, to) = (from.max(0.0), to.min(sums.len() as f32));
    if from >= to {
        return;
    }
    let (first, last) = (from as usize, (to as usize).min(sums.len() - 1));
    if first == last {
        sums[first] += to - from;
        return;
    }
    sums[first] += (first + 1) as f32 - from;
    sums[first + 1..last].iter_mut().for_each(|v| *v += 1.0);
    sums[last] += to - last as f32;
}

/// The area around `start` that has about the same colour, from tightly packed RGBA8. `tolerance`
/// is how far a channel may be off, 0..=1. The area reaches one pixel under the lines around it,
/// so that their soft edges do not leave a gap.
pub fn flood(size: CanvasSize, rgba: &[u8], start: Vec2, tolerance: f32) -> Option<Selection> {
    let (width, height) = (size.width as usize, size.height as usize);
    if !(start.x >= 0.0 && start.y >= 0.0) {
        return None;
    }
    let (x, y) = (start.x as usize, start.y as usize);
    if x >= width || y >= height {
        return None;
    }
    let pixels = rgba.as_chunks::<4>().0;
    assert_eq!(pixels.len(), width * height);
    let limit = (tolerance.clamp(0.0, 1.0) * 255.0).round() as u8;
    let wanted = pixels[y * width + x];
    let same = |i: usize| {
        let pixel = pixels[i];
        // The colour of what cannot be seen does not matter.
        (pixel[3] == 0 && wanted[3] == 0) || (0..4).all(|c| pixel[c].abs_diff(wanted[c]) <= limit)
    };
    let mut mask = vec![0u8; width * height];
    let mut waiting = vec![(x, y)];
    while let Some((x, y)) = waiting.pop() {
        let row = y * width;
        if mask[row + x] != 0 {
            continue;
        }
        let mut left = x;
        while left > 0 && mask[row + left - 1] == 0 && same(row + left - 1) {
            left -= 1;
        }
        let mut right = x + 1;
        while right < width && mask[row + right] == 0 && same(row + right) {
            right += 1;
        }
        mask[row + left..row + right].fill(255);
        for next in [y.checked_sub(1), Some(y + 1).filter(|y| *y < height)] {
            let Some(next) = next else { continue };
            let mut inside = false;
            for x in left..right {
                let i = next * width + x;
                let open = mask[i] == 0 && same(i);
                if open && !inside {
                    waiting.push((x, next));
                }
                inside = open;
            }
        }
    }
    grow(&mut mask, width);
    Selection::from_mask(size, &mask)
}

/// By one pixel to all sides, also diagonally.
fn grow(mask: &mut [u8], width: usize) {
    for row in mask.chunks_mut(width) {
        let mut before = 0;
        for x in 0..width {
            let here = row[x];
            let after = row.get(x + 1).copied().unwrap_or(0);
            row[x] = here.max(before).max(after);
            before = here;
        }
    }
    let mut above = vec![0; width];
    for top in (0..mask.len()).step_by(width) {
        let (rows, below) = mask[top..].split_at_mut(width);
        for x in 0..width {
            let here = rows[x];
            let after = below.get(x).copied().unwrap_or(0);
            rows[x] = here.max(above[x]).max(after);
            above[x] = here;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: CanvasSize = CanvasSize {
        width: 600,
        height: 300,
    };

    fn boxed(left: f32, top: f32, right: f32, bottom: f32) -> Selection {
        Selection::rectangle(SIZE, Vec2::new(left, top), Vec2::new(right, bottom)).unwrap()
    }

    fn area(s: &Selection) -> f32 {
        let pixels = (0..SIZE.height).flat_map(|y| (0..SIZE.width).map(move |x| (x, y)));
        pixels.map(|(x, y)| s.at(x, y) as f32 / 255.0).sum()
    }

    #[test]
    fn a_lasso_selects_what_is_inside() {
        let circle: Vec<_> = (0..200)
            .map(|i| {
                let angle = i as f32 / 200.0 * std::f32::consts::TAU;
                Vec2::new(280.0, 150.0) + Vec2::from_angle(angle) * 100.0
            })
            .collect();
        let s = Selection::polygon(SIZE, &circle).unwrap();
        assert!((area(&s) - 31_410.0).abs() < 60.0, "{}", area(&s));
        assert_eq!((s.at(280, 150), s.at(170, 60)), (255, 0));
        let backwards: Vec<_> = circle.iter().rev().copied().collect();
        assert_eq!(Selection::polygon(SIZE, &backwards).unwrap(), s);
        // Twice around is not a hole.
        assert_eq!(Selection::polygon(SIZE, &circle.repeat(2)).unwrap(), s);
        assert_eq!(Selection::polygon(SIZE, &circle[..2]), None);
        let outside = circle.iter().map(|p| *p - Vec2::splat(900.0));
        assert_eq!(Selection::polygon(SIZE, &outside.collect::<Vec<_>>()), None);
    }

    #[test]
    fn rectangles_have_exact_edges_even_beyond_the_canvas() {
        let s = boxed(10.0, 20.0, 40.5, 30.0);
        assert_eq!((s.at(10, 20), s.at(9, 20), s.at(10, 19)), (255, 0, 0));
        assert_eq!((s.at(39, 29), s.at(40, 29), s.at(41, 29)), (255, 128, 0));
        let all = boxed(-50.0, -50.0, 900.0, 900.0);
        assert_eq!(all, Selection::all(SIZE));
        assert_eq!(all.inverted(), None);
    }

    #[test]
    fn selections_combine() {
        let (a, b) = (
            boxed(0.0, 0.0, 300.0, 300.0),
            boxed(200.0, 0.0, 500.0, 300.0),
        );
        let mix = |how| Selection::combine(Some(&a), Some(&b), how).unwrap();
        assert_eq!(mix(Combine::Replace), b);
        assert_eq!(area(&mix(Combine::Add)), 150_000.0);
        assert_eq!(area(&mix(Combine::Subtract)), 60_000.0);
        assert_eq!(area(&mix(Combine::Intersect)), 30_000.0);
        assert_eq!(
            Selection::combine(Some(&a), Some(&a), Combine::Subtract),
            None
        );
        assert_eq!(
            Selection::combine(None, Some(&a), Combine::Add).as_ref(),
            Some(&a)
        );
        assert_eq!(Selection::combine(None, Some(&a), Combine::Subtract), None);
        assert_eq!(area(&a.inverted().unwrap()), 90_000.0);
        assert_eq!(a.flipped(false), boxed(300.0, 0.0, 600.0, 300.0));
        let low = boxed(5.0, 10.0, 50.0, 60.0);
        assert_eq!(low.flipped(true), boxed(5.0, 240.0, 50.0, 290.0));
        assert_eq!(low.flipped(true).flipped(true), low);
    }

    #[test]
    fn it_is_cropped_with_the_canvas() {
        let a = boxed(100.0, 50.0, 400.0, 250.0);
        assert_eq!(a.bounds(), [IVec2::new(100, 50), IVec2::new(400, 250)]);
        assert_eq!(
            Selection::all(SIZE).bounds(),
            [IVec2::ZERO, IVec2::new(600, 300)]
        );
        // Smaller on the left, larger at the bottom.
        let size = CanvasSize::new(333, 700);
        let cut = a.cropped(IVec2::new(150, -7), size).unwrap();
        assert_eq!(cut.size(), size);
        assert_eq!(cut.bounds(), [IVec2::new(0, 57), IVec2::new(250, 257)]);
        assert_eq!((cut.at(249, 256), cut.at(250, 256)), (255, 0));
        assert_eq!(a.cropped(IVec2::new(400, 0), size), None);
        assert_eq!(a.cropped(IVec2::new(-900, 0), size), None);
    }

    #[test]
    fn the_outline_of_a_box_is_four_lines() {
        // Across tiles, and at the edge of the canvas.
        for s in [
            boxed(100.0, 50.0, 500.0, 280.0),
            boxed(0.0, 0.0, 600.0, 300.0),
        ] {
            let lines = s.outline();
            assert_eq!(lines.len(), 4, "{lines:?}");
        }
        let lines = boxed(100.0, 50.0, 500.0, 280.0).outline();
        let around: f32 = lines.iter().map(|[a, b]| a.distance(*b)).sum();
        assert_eq!(around, 2.0 * (400.0 + 230.0));
    }

    #[test]
    fn filling_stops_at_lines_and_reaches_under_them() {
        let (width, height) = (SIZE.width as usize, SIZE.height as usize);
        let mut pixels = vec![255u8; width * height * 4];
        // A closed frame, 3 pixels wide, with a soft edge that is off by a little.
        for y in 0..height {
            for x in 0..width {
                let inside =
                    |d: usize| (100 + d..500 - d).contains(&x) && (50 + d..250 - d).contains(&y);
                let grey = match (inside(0), inside(3), inside(4)) {
                    (true, false, _) => 0,
                    (_, true, false) => 240,
                    _ => 255,
                };
                pixels[(y * width + x) * 4..][..3].fill(grey);
            }
        }
        let fill = |x, y, tolerance| flood(SIZE, &pixels, Vec2::new(x, y), tolerance).unwrap();
        let s = fill(300.0, 150.0, 0.1);
        // The inside is 394 x 194, and one more on each side.
        assert_eq!(area(&s), 396.0 * 196.0);
        assert_eq!((s.at(102, 150), s.at(101, 150)), (255, 0));
        let exact = fill(300.0, 150.0, 0.0);
        assert_eq!(area(&exact), 394.0 * 194.0);
        assert_eq!(fill(5.0, 5.0, 1.0), Selection::all(SIZE));
        assert_eq!(fill(5.0, 5.0, 0.0).at(300, 150), 0);
        assert_eq!(flood(SIZE, &pixels, Vec2::new(-1.0, 5.0), 0.0), None);
        assert_eq!(flood(SIZE, &pixels, Vec2::new(5.0, 300.0), 0.0), None);
    }
}
