//! Pictures as Windows keeps them on the clipboard: a header, sometimes a palette, and lines of
//! pixels, mostly from the bottom up. What comes from there can be anything, so nothing in it is
//! trusted.

/// `BITMAPV5HEADER`.
const HEADER: usize = 124;
const PALE: [u8; 4] = [255, 255, 255, 0];
/// `BI_RGB`, `BI_BITFIELDS` and `BI_ALPHABITFIELDS`.
const PLAIN: u32 = 0;
const MASKS: u32 = 3;
const ALPHA_MASKS: u32 = 6;
const MAX_PIXELS: u64 = 1 << 26;

/// Tightly packed RGBA8, not premultiplied.
#[derive(Debug, PartialEq)]
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// How many bytes [`write`] needs.
pub fn length(width: u32, height: u32) -> usize {
    HEADER + width as usize * height as usize * 4
}

/// A picture with transparency, for the format `CF_DIBV5`. `out` has to be as long as
/// [`length`] says.
pub fn write(width: u32, height: u32, rgba: &[u8], out: &mut [u8]) {
    let (header, pixels) = out.split_at_mut(HEADER);
    header.fill(0);
    let mut put = |at: usize, value: u32| {
        header[at..at + 4].copy_from_slice(&value.to_le_bytes());
    };
    put(0, HEADER as u32);
    put(4, width);
    put(8, height);
    // One plane of 32 bits.
    put(12, 1 | 32 << 16);
    put(16, MASKS);
    put(20, width * height * 4);
    put(40, 0x00ff_0000);
    put(44, 0x0000_ff00);
    put(48, 0x0000_00ff);
    put(52, 0xff00_0000);
    // `LCS_sRGB` and `LCS_GM_IMAGES`.
    put(56, 0x7352_4742);
    put(108, 4);
    let row = width as usize * 4;
    let lines = rgba.chunks_exact(row).rev();
    for (line, out) in lines.zip(pixels.chunks_exact_mut(row)) {
        let line = line.as_chunks::<4>().0;
        for (pixel, out) in line.iter().zip(out.as_chunks_mut::<4>().0) {
            // Programs that do not know transparency would show black there.
            let [r, g, b, a] = if pixel[3] == 0 { PALE } else { *pixel };
            *out = [b, g, r, a];
        }
    }
}

/// Where the bits of a colour are in a pixel.
#[derive(Clone, Copy)]
struct Mask {
    shift: u32,
    most: u32,
}

impl Mask {
    fn new(mask: u32) -> Option<Self> {
        if mask == 0 {
            return Some(Self { shift: 0, most: 0 });
        }
        let shift = mask.trailing_zeros();
        let most = mask >> shift;
        // All in one piece.
        (most & most.wrapping_add(1) == 0).then_some(Self { shift, most })
    }

    fn of(self, pixel: u32) -> u8 {
        if self.most == 0 {
            return 0;
        }
        let value = (pixel >> self.shift & self.most) as u64;
        ((value * 255 + self.most as u64 / 2) / self.most as u64) as u8
    }
}

/// Read any of the usual kinds. `None` if it is damaged, compressed, or much too large.
pub fn read(bytes: &[u8]) -> Option<Pixels> {
    let short = |at: usize| {
        let bytes = bytes.get(at..at + 2)?;
        Some(u16::from_le_bytes(bytes.try_into().ok()?))
    };
    let long = |at: usize| {
        let bytes = bytes.get(at..at + 4)?;
        Some(u32::from_le_bytes(bytes.try_into().ok()?))
    };
    let header = long(0)? as usize;
    if !(40..=HEADER).contains(&header) || bytes.len() < header {
        return None;
    }
    let (width, height) = (long(4)? as i32, long(8)? as i32);
    let from_top = height < 0;
    let (width, height) = (u32::try_from(width).ok()?, height.unsigned_abs());
    if width == 0 || height == 0 || width as u64 * height as u64 > MAX_PIXELS {
        return None;
    }
    let bits = short(14)? as usize;
    let kind = long(16)?;
    let mut start = header;
    let mut masks = match bits {
        16 => [0x7c00, 0x03e0, 0x001f, 0],
        _ => [0x00ff_0000, 0x0000_ff00, 0x0000_00ff, 0xff00_0000],
    };
    match (kind, bits) {
        (PLAIN, 1 | 4 | 8 | 16 | 24 | 32) => {}
        (MASKS | ALPHA_MASKS, 16 | 32) => {
            // They follow the old header, and are part of the newer ones.
            let count = if kind == ALPHA_MASKS || header >= 56 {
                4
            } else {
                3
            };
            masks[3] = 0;
            for (i, mask) in masks.iter_mut().take(count).enumerate() {
                *mask = long(40 + i * 4)?;
            }
            if header == 40 {
                start += count * 4;
            }
        }
        _ => return None,
    }
    // Colours that the pixels refer to, or that are only a hint.
    let used = long(32)? as usize;
    let colors = if bits <= 8 && used == 0 {
        1 << bits
    } else {
        used
    };
    if colors > 256 {
        return None;
    }
    let palette = bytes.get(start..start + colors * 4)?.as_chunks::<4>().0;
    start += palette.len() * 4;

    let row = (width as usize * bits).div_ceil(32) * 4;
    let length = row * height as usize;
    // Some programs write the masks twice.
    if kind == MASKS && header > 40 && bytes.len() >= start + 12 + length {
        let again = (0..3).all(|i| long(start + i * 4) == Some(masks[i]));
        if again {
            start += 12;
        }
    }
    let pixels = bytes.get(start..start.checked_add(length)?)?;
    let [red, green, blue, alpha] = masks.map(Mask::new);
    let masks = [red?, green?, blue?, alpha?];
    let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
    for y in 0..height as usize {
        let y = if from_top { y } else { height as usize - 1 - y };
        let line = &pixels[y * row..][..row];
        for x in 0..width as usize {
            rgba.extend(match bits {
                24 => [line[x * 3 + 2], line[x * 3 + 1], line[x * 3], 255],
                16 => {
                    let pixel = u16::from_le_bytes([line[x * 2], line[x * 2 + 1]]);
                    masks.map(|mask| mask.of(pixel as u32))
                }
                32 => {
                    let pixel = line.as_chunks::<4>().0[x];
                    masks.map(|mask| mask.of(u32::from_le_bytes(pixel)))
                }
                _ => {
                    let shift = 8 - bits - x * bits % 8;
                    let index = line[x * bits / 8] >> shift & ((1u16 << bits) - 1) as u8;
                    // Black if there is no such colour.
                    let [b, g, r, _] = *palette.get(index as usize).unwrap_or(&[0; 4]);
                    [r, g, b, 255]
                }
            });
        }
    }
    let pixels = rgba.as_chunks_mut::<4>().0;
    // Most programs leave this empty and mean that all of it can be seen.
    if pixels.iter().all(|p| p[3] == 0) {
        pixels.iter_mut().for_each(|p| p[3] = 255);
    }
    Some(Pixels {
        width,
        height,
        rgba,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(size: usize, width: i32, height: i32, bits: u16, kind: u32) -> Vec<u8> {
        let mut out = vec![0; size];
        out[..4].copy_from_slice(&(size as u32).to_le_bytes());
        out[4..8].copy_from_slice(&width.to_le_bytes());
        out[8..12].copy_from_slice(&height.to_le_bytes());
        out[12] = 1;
        out[14..16].copy_from_slice(&bits.to_le_bytes());
        out[16..20].copy_from_slice(&kind.to_le_bytes());
        out
    }

    fn sample() -> Pixels {
        Pixels {
            width: 3,
            height: 2,
            rgba: (0..24).map(|i| i * 10 + 5).collect(),
        }
    }

    fn written(pixels: &Pixels) -> Vec<u8> {
        let (width, height) = (pixels.width, pixels.height);
        let mut out = vec![1; length(width, height)];
        write(width, height, &pixels.rgba, &mut out);
        out
    }

    #[test]
    fn what_was_written_reads_the_same() {
        let mut pixels = sample();
        assert_eq!(read(&written(&pixels)).as_ref(), Some(&pixels));
        // What cannot be seen gets white.
        pixels.rgba[4..8].copy_from_slice(&[9, 9, 9, 0]);
        let again = read(&written(&pixels)).unwrap();
        assert_eq!(again.rgba[4..8], PALE);
        // Windows reserves more memory than was asked for.
        let mut long = written(&sample());
        long.extend([0xab; 9]);
        assert_eq!(read(&long), Some(sample()));
        // Masks that are there twice.
        let one = written(&sample());
        let masks = one[40..52].to_vec();
        let twice = [&one[..HEADER], &masks, &one[HEADER..]].concat();
        assert_eq!(read(&twice), Some(sample()));
    }

    #[test]
    fn all_usual_kinds_can_be_read() {
        // Lines end at multiples of four bytes, and the last one comes first.
        let mut file = header(40, 1, 2, 24, PLAIN);
        file.extend([1, 2, 3, 0, 4, 5, 6, 0]);
        assert_eq!(read(&file).unwrap().rgba, [6, 5, 4, 255, 3, 2, 1, 255]);
        let mut file = header(40, 1, -2, 24, PLAIN);
        file.extend([1, 2, 3, 0, 4, 5, 6, 0]);
        assert_eq!(read(&file).unwrap().rgba, [3, 2, 1, 255, 6, 5, 4, 255]);
        // Nothing is said about transparency, or there is some after all.
        let mut file = header(40, 2, 1, 32, PLAIN);
        file.extend([1, 2, 3, 0, 4, 5, 6, 0]);
        assert_eq!(read(&file).unwrap().rgba, [3, 2, 1, 255, 6, 5, 4, 255]);
        file[47] = 128;
        assert_eq!(
            read(&file).unwrap().rgba,
            [3, 2, 1, 0, 6, 5, 4, 128][..].to_vec()
        );
        // Five, six and five bits.
        let mut file = header(40, 2, 1, 16, MASKS);
        for mask in [0xf800u32, 0x07e0, 0x001f] {
            file.extend(mask.to_le_bytes());
        }
        file.extend([0x00, 0xf8, 0xff, 0xff]);
        assert_eq!(
            read(&file).unwrap().rgba,
            [255, 0, 0, 255, 255, 255, 255, 255]
        );
        // Two colours, and pixels that are single bits.
        let mut file = header(40, 10, 1, 1, PLAIN);
        file.extend([0, 0, 0, 0, 30, 20, 10, 0, 0b0100_0000, 0b0100_0000, 0, 0]);
        let seen = read(&file).unwrap().rgba;
        for (x, pixel) in seen.as_chunks::<4>().0.iter().enumerate() {
            let on = x == 1 || x == 9;
            assert_eq!(
                *pixel,
                if on {
                    [10, 20, 30, 255]
                } else {
                    [0, 0, 0, 255]
                }
            );
        }
        let mut file = header(40, 3, 1, 4, PLAIN);
        file[32] = 2;
        file.extend([1, 1, 1, 0, 2, 2, 2, 0, 0x01, 0xf0, 0, 0]);
        let seen = read(&file).unwrap().rgba;
        let grey: Vec<u8> = seen.chunks(4).map(|p| p[0]).collect();
        assert_eq!(grey, [1, 2, 0]);
    }

    #[test]
    fn bad_ones_are_refused() {
        let good = written(&sample());
        for i in 0..good.len() {
            assert_eq!(read(&good[..i]), None, "{i}");
            for value in [0, 1, 0x7f, 0x80, 0xff] {
                let mut bad = good.clone();
                bad[i] = value;
                let _ = read(&bad);
            }
        }
        for (width, height) in [
            (0, 1),
            (1, 0),
            (-1, 1),
            (i32::MAX, i32::MAX),
            (1, i32::MIN),
            (100_000, 100_000),
        ] {
            for bits in [1, 24, 32] {
                let mut file = header(40, width, height, bits, PLAIN);
                file.resize(500, 7);
                assert_eq!(read(&file), None, "{width} x {height}");
            }
        }
        // Compressed, with JPEG inside, or an impossible number of bits.
        for (bits, kind) in [(8, 1), (4, 2), (0, 4), (0, 5), (7, 0), (24, 3), (64, 0)] {
            let mut file = header(40, 2, 2, bits, kind);
            file.resize(5000, 0);
            assert_eq!(read(&file), None, "{bits} bits, {kind}");
        }
    }
}
