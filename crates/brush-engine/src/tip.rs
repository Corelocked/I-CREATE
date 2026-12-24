/// The shape of a brush as an image: 255 where it paints, 0 where it does not.
///
/// Always square with a power of two as its side, together with smaller versions of itself, so
/// that it can go straight to the GPU.
#[derive(Clone, PartialEq, Eq)]
pub struct TipImage {
    side: u32,
    /// Full size first, each half as wide as the one before, down to a single pixel.
    levels: Vec<Vec<u8>>,
}

impl std::fmt::Debug for TipImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "TipImage({0}x{0})", self.side)
    }
}

impl TipImage {
    pub const MAX_SIDE: u32 = 1024;
    /// What an image to make a tip from may measure.
    pub const MAX_SOURCE_SIDE: u32 = 8192;

    /// From an image of any shape, which ends up in the middle of the square. `None` if the
    /// sizes make no sense or if there is nothing in it.
    pub fn new(width: u32, height: u32, coverage: &[u8]) -> Option<Self> {
        let sides = 1..=Self::MAX_SOURCE_SIDE;
        let fits = sides.contains(&width) && sides.contains(&height);
        if !fits || coverage.len() != width as usize * height as usize {
            return None;
        }
        if coverage.iter().all(|&v| v == 0) {
            return None;
        }
        let from = width.max(height);
        let side = from.next_power_of_two().min(Self::MAX_SIDE);
        let (left, top) = ((from - width) / 2, (from - height) / 2);
        let pixel = |x: i64, y: i64| {
            let (x, y) = (x - left as i64, y - top as i64);
            let inside = (0..width as i64).contains(&x) && (0..height as i64).contains(&y);
            if inside {
                coverage[y as usize * width as usize + x as usize] as f32
            } else {
                0.0
            }
        };
        let full = if side == from {
            let square = (0..side * side).map(|i| pixel((i % side) as i64, (i / side) as i64));
            square.map(|v| v as u8).collect()
        } else {
            resize(from, side, pixel)
        };
        let mut levels = vec![full];
        let mut size = side as usize;
        while size > 1 {
            let above = levels.last().expect("there is at least one");
            let half = size / 2;
            let next = (0..half * half).map(|i| {
                let at = i / half * 2 * size + i % half * 2;
                let four = [at, at + 1, at + size, at + size + 1].map(|at| above[at] as u32);
                ((four.iter().sum::<u32>() + 2) / 4) as u8
            });
            let next = next.collect();
            levels.push(next);
            size = half;
        }
        Some(Self { side, levels })
    }

    pub fn side(&self) -> u32 {
        self.side
    }

    pub fn levels(&self) -> &[Vec<u8>] {
        &self.levels
    }
}

/// Average over what each new pixel covers, or blend the nearest four when enlarging.
fn resize(from: u32, to: u32, pixel: impl Fn(i64, i64) -> f32) -> Vec<u8> {
    let scale = from as f32 / to as f32;
    let reach = scale.max(1.0);
    // The source pixels under each target pixel are the same for all rows and columns.
    let spans: Vec<Vec<(i64, f32)>> = (0..to)
        .map(|i| {
            let center = (i as f32 + 0.5) * scale;
            let (start, end) = (center - reach * 0.5, center + reach * 0.5);
            (start.floor() as i64..end.ceil() as i64)
                .map(|p| (p, (end.min(p as f32 + 1.0) - start.max(p as f32)) / reach))
                .collect()
        })
        .collect();
    let mut out = Vec::with_capacity((to * to) as usize);
    for rows in &spans {
        for columns in &spans {
            let sum: f32 = rows
                .iter()
                .flat_map(|&(y, a)| columns.iter().map(move |&(x, b)| (x, y, a * b)))
                .map(|(x, y, weight)| pixel(x, y) * weight)
                .sum();
            out.push(sum.round() as u8);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn average(level: &[u8]) -> f32 {
        level.iter().map(|&v| v as f32).sum::<f32>() / level.len() as f32
    }

    #[test]
    fn images_become_centred_squares_with_smaller_versions() {
        let tip = TipImage::new(4, 2, &[255; 8]).unwrap();
        assert_eq!(tip.side(), 4);
        let row = |y: usize| &tip.levels()[0][y * 4..][..4];
        assert_eq!((row(0), row(1)), (&[0; 4][..], &[255; 4][..]));
        assert_eq!((row(2), row(3)), (&[255; 4][..], &[0; 4][..]));
        let sizes: Vec<_> = tip.levels().iter().map(Vec::len).collect();
        assert_eq!(sizes, [16, 4, 1]);
        assert_eq!(tip.levels()[2], [128]);
    }

    #[test]
    fn resizing_keeps_the_amount_of_paint() {
        for side in [100, 1500] {
            let half: Vec<u8> = (0..side * side)
                .map(|i| if i % side < side / 2 { 200 } else { 0 })
                .collect();
            let tip = TipImage::new(side, side, &half).unwrap();
            assert_eq!(tip.side(), if side == 100 { 128 } else { 1024 });
            assert!((average(&tip.levels()[0]) - 100.0).abs() < 1.5);
        }
    }

    #[test]
    fn nonsense_is_refused() {
        assert!(TipImage::new(0, 4, &[]).is_none());
        assert!(TipImage::new(2, 2, &[1; 3]).is_none());
        assert!(TipImage::new(2, 2, &[0; 4]).is_none());
        assert!(TipImage::new(u32::MAX, u32::MAX, &[1]).is_none());
    }
}
