//! The settings backup (`.ipcfg`) of ibis Paint.
//!
//! There is no official description. This follows from a backup its owner provided, and agrees
//! with what is known about the QR codes for brushes. The file is `IPCF` followed by a raw
//! deflate stream. That contains nested blocks, all big-endian: kind, length, body, and as a
//! check the negative of length + 8. Between blocks there are fields we do not know, so blocks
//! are searched for rather than expected in fixed places.
//!
//! Tip and texture images are not part of a backup, only references to them.

use crate::{Error, Palette};
use flate2::read::DeflateDecoder;
use std::io::Read;

const MAX_BYTES: u64 = 64 << 20;
const FRAME: usize = 12;

const TOOL_BRUSHES: u32 = 0x0300_0a00;
const BRUSH: u32 = 0x0100_0202;
const PALETTE: u32 = 0x0300_1600;
const COLOR: u32 = 0x0300_0301;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Backup {
    pub palettes: Vec<Palette>,
    /// Those that were added by the user. The built-in ones have no name in the file.
    pub brushes: Vec<Brush>,
}

/// The settings whose meaning is known.
#[derive(Clone, Debug, PartialEq)]
pub struct Brush {
    pub name: String,
    /// Diameter in pixels.
    pub size: f32,
    /// Between dabs, as a fraction of the diameter.
    pub spacing: f32,
    /// Of a single dab, 0..=1.
    pub flow: f32,
    /// Degrees.
    pub angle: f32,
    /// Identifies the tip image, which the user has to provide.
    pub tip: [u8; 16],
}

impl Brush {
    /// Whether the tip is the plain round one, which takes no image.
    pub fn is_round(&self) -> bool {
        const ROUND: [u8; 16] = 0xb0e8_3936_69c5_dbd4_84f4_5440_91f2_7a46_u128.to_be_bytes();
        self.tip == ROUND
    }
}

pub fn read_backup(file: &[u8]) -> Result<Backup, Error> {
    let packed = file.strip_prefix(b"IPCF").ok_or(Error::WrongKind)?;
    let mut data = Vec::new();
    DeflateDecoder::new(packed)
        .take(MAX_BYTES + 1)
        .read_to_end(&mut data)
        .map_err(|_| Error::Unreadable)?;
    if data.len() as u64 > MAX_BYTES {
        return Err(Error::TooLarge);
    }
    let (_, content, _) = block_at(&data, 0).ok_or(Error::Unreadable)?;
    // The brush comes first, followed by other tools that have the same brushes again.
    let brushes = blocks(content, TOOL_BRUSHES).next().unwrap_or_default();
    Ok(Backup {
        palettes: blocks(content, PALETTE).filter_map(palette).collect(),
        brushes: blocks(brushes, BRUSH).filter_map(brush).collect(),
    })
}

/// Kind, body, and where the block ends.
fn block_at(data: &[u8], at: usize) -> Option<(u32, &[u8], usize)> {
    let kind = u32_at(data, at)?;
    let length = u32_at(data, at + 4)?;
    let start = at + 8;
    let end = start.checked_add(length as usize)?;
    let check = u32_at(data, end)?;
    (check == length.checked_add(8)?.wrapping_neg()).then(|| (kind, &data[start..end], end + 4))
}

/// The bodies of all blocks of one kind, but not of those inside of them.
fn blocks(data: &[u8], wanted: u32) -> impl Iterator<Item = &[u8]> {
    let mut at = 0;
    std::iter::from_fn(move || {
        while at + FRAME <= data.len() {
            match block_at(data, at) {
                Some((kind, body, end)) if kind == wanted => {
                    at = end;
                    return Some(body);
                }
                _ => at += 1,
            }
        }
        None
    })
}

fn palette(body: &[u8]) -> Option<Palette> {
    let (name, _) = text_at(body, 4)?;
    let colors = blocks(body, COLOR).map(|color| match color {
        [1, r, g, b, a] => Some([*r, *g, *b, *a]),
        _ => None,
    });
    Some(Palette {
        name,
        colors: colors.collect(),
    })
}

fn brush(body: &[u8]) -> Option<Brush> {
    /// Says whether a copy of the unmodified brush follows, in a block of its own.
    const HAS_ORIGINAL: usize = 0x4b;
    let mut body = body.to_vec();
    if *body.get(HAS_ORIGINAL)? != 0 {
        let (_, _, end) = block_at(&body, HAS_ORIGINAL + 1)?;
        body.drain(HAS_ORIGINAL + 1..end);
    }
    let number = |at, min: f32, max: f32| {
        let value = f32::from_bits(u32_at(&body, at)?);
        value.is_finite().then(|| value.clamp(min, max))
    };
    if u32_at(&body, 0x94)? != 16 {
        return None;
    }
    let (name, _) = text_at(&body, 0xbc)?;
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    Some(Brush {
        name: name.into(),
        size: number(0x0c, 0.1, 10_000.0)?,
        angle: number(0x24, -360.0, 360.0)?,
        spacing: number(0x28, 0.0, 100.0)?,
        flow: number(0x2c, 0.0, 1.0)?,
        tip: body.get(0x98..0xa8)?.try_into().ok()?,
    })
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    let bytes = data.get(at..at.checked_add(4)?)?;
    Some(u32::from_be_bytes(bytes.try_into().ok()?))
}

/// A string after its length in bytes, and where it ends.
fn text_at(data: &[u8], at: usize) -> Option<(String, usize)> {
    let length = u16::from_be_bytes(data.get(at..at + 2)?.try_into().ok()?);
    let end = at + 2 + length as usize;
    Some((decode_text(data.get(at + 2..end)?), end))
}

/// UTF-8, but characters beyond U+FFFF, such as emoji, may be two surrogates of three bytes
/// each, as Java writes them.
fn decode_text(bytes: &[u8]) -> String {
    let surrogate = |at: usize, high: u8| match bytes.get(at..at + 3) {
        Some(&[0xed, b, c]) if b & 0xf0 == high && c & 0xc0 == 0x80 => {
            Some((b as u32 & 0x0f) << 6 | (c as u32 & 0x3f))
        }
        _ => None,
    };
    let mut plain = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if let (Some(high), Some(low)) = (surrogate(at, 0xa0), surrogate(at + 3, 0xb0)) {
            let char = char::from_u32(0x10000 + (high << 10 | low)).expect("20 bits always fit");
            plain.extend_from_slice(char.encode_utf8(&mut [0; 4]).as_bytes());
            at += 6;
        } else {
            plain.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8_lossy(&plain).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::DeflateEncoder;
    use std::io::Write;

    fn block(kind: u32, body: &[u8]) -> Vec<u8> {
        let length = body.len() as u32;
        let mut out = [kind.to_be_bytes(), length.to_be_bytes()].concat();
        out.extend(body);
        out.extend((length + 8).wrapping_neg().to_be_bytes());
        out
    }

    fn text(bytes: &[u8]) -> Vec<u8> {
        [&(bytes.len() as u16).to_be_bytes(), bytes].concat()
    }

    /// `original` is what the brush was like when it was added.
    fn brush_body(name: &[u8], size: f32, tip: [u8; 16], original: Option<Vec<u8>>) -> Vec<u8> {
        let mut body = vec![0; 0xbc];
        for (at, value) in [(0x0c, size), (0x24, 45.0), (0x28, 0.05), (0x2c, 0.5)] {
            body[at..at + 4].copy_from_slice(&value.to_be_bytes());
        }
        body[0x97] = 16;
        body[0x98..0xa8].copy_from_slice(&tip);
        body.extend(text(name));
        body.extend([0; 40]);
        if let Some(original) = original {
            body[0x4b] = 1;
            body.splice(0x4c..0x4c, block(BRUSH, &original));
        }
        body
    }

    fn file(content: &[u8]) -> Vec<u8> {
        let mut out = b"IPCF".to_vec();
        let mut encoder = DeflateEncoder::new(&mut out, Compression::default());
        encoder.write_all(&block(0x0300_1100, content)).unwrap();
        encoder.finish().unwrap();
        out
    }

    fn sample() -> Vec<u8> {
        let mut palette = [&[0; 4][..], &text(b"Mine"), &[0, 0, 0, 3]].concat();
        for color in [&[1, 255, 128, 0, 255][..], &[0], &[1, 1, 2, 3, 4]] {
            palette.extend(block(COLOR, color));
        }
        let original = brush_body(b"Fur", 99.0, [7; 16], None);
        let brushes = [
            block(BRUSH, &brush_body(b"", 5.0, [1; 16], None)),
            block(BRUSH, &brush_body(b"Fur ", 12.0, [7; 16], Some(original))),
            // Unknown fields between blocks must not confuse anything.
            vec![3, 0, 0, 1],
            block(
                BRUSH,
                &brush_body(b"\xed\xa0\xbd\xed\xb8\x80!", 3.0, [8; 16], None),
            ),
        ];
        let other_tool = block(BRUSH, &brush_body(b"Smudge", 5.0, [1; 16], None));
        file(
            &[
                vec![0, 23, 1],
                block(0x3000_0e00, &block(PALETTE, &palette)),
                block(TOOL_BRUSHES, &brushes.concat()),
                block(TOOL_BRUSHES, &other_tool),
            ]
            .concat(),
        )
    }

    #[test]
    fn a_backup_yields_palettes_and_added_brushes() {
        let backup = read_backup(&sample()).unwrap();
        let mine = Palette {
            name: "Mine".into(),
            colors: vec![Some([255, 128, 0, 255]), None, Some([1, 2, 3, 4])],
        };
        assert_eq!(backup.palettes, [mine]);
        let names: Vec<_> = backup.brushes.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(names, ["Fur", "\u{1f600}!"]);
        let fur = &backup.brushes[0];
        assert_eq!((fur.size, fur.angle), (12.0, 45.0), "not the original's");
        assert_eq!((fur.spacing, fur.flow, fur.tip), (0.05, 0.5, [7; 16]));
        assert!(!fur.is_round());
    }

    #[test]
    fn other_and_damaged_files_are_errors() {
        assert_eq!(read_backup(b"IPBZ"), Err(Error::WrongKind));
        assert_eq!(read_backup(b"IPCF"), Err(Error::Unreadable));
        let good = sample();
        for length in 0..good.len() {
            assert!(read_backup(&good[..length]).is_err(), "cut at {length}");
        }
        // Whatever comes out of these, reading them must not panic.
        for i in 0..good.len() {
            for flip in [1, 0x80, 0xff] {
                let mut bad = good.clone();
                bad[i] ^= flip;
                let _ = read_backup(&bad);
            }
        }
    }

    #[test]
    fn small_files_cannot_unpack_into_huge_ones() {
        let bomb = file(&vec![0; MAX_BYTES as usize + 1]);
        assert_eq!(read_backup(&bomb), Err(Error::TooLarge));
    }

    /// `IBIS_BACKUP=file.ipcfg cargo test -p switch-io -- --ignored --nocapture`
    #[test]
    #[ignore = "needs a real backup"]
    fn what_is_in_a_real_backup() {
        let path = std::env::var_os("IBIS_BACKUP").expect("set IBIS_BACKUP");
        let backup = read_backup(&std::fs::read(path).unwrap()).unwrap();
        for palette in &backup.palettes {
            let used = palette.colors.iter().flatten().count();
            let slots = palette.colors.len();
            println!(
                "palette {:?}: {used} colours in {slots} slots",
                palette.name
            );
        }
        let tips: std::collections::HashSet<_> = backup.brushes.iter().map(|b| b.tip).collect();
        let round = backup.brushes.iter().filter(|b| b.is_round()).count();
        println!(
            "{} brushes, {round} of them round, {} different tips",
            backup.brushes.len(),
            tips.len()
        );
        for b in &backup.brushes {
            println!(
                "{:7.1} px, spacing {:.3}, flow {:.2}, angle {:4.0}, round {}  {}",
                b.size,
                b.spacing,
                b.flow,
                b.angle,
                b.is_round(),
                b.name
            );
        }
    }
}
