//! What ibis Paint exports: its settings backup (`.ipcfg`), and QR codes with a brush or a
//! palette.
//!
//! There is no official description. This follows from a backup its owner provided, and agrees
//! with what is known about the QR codes for brushes. The file is `IPCF` followed by a raw
//! deflate stream. That contains nested blocks, all big-endian: kind, length, body, and as a
//! check the negative of length + 8. Between blocks there are fields we do not know, so blocks
//! are searched for rather than expected in fixed places.
//!
//! A code has four letters, the version of the app, and then a single one of these blocks,
//! which for brushes is deflated.
//!
//! Tip and texture images are not part of either, only references to them.

use crate::{Error, Palette};
use flate2::read::DeflateDecoder;
use std::io::Read;

const MAX_BYTES: u64 = 64 << 20;
/// Of what is in a QR code.
const MAX_CODE_BYTES: u64 = 64 << 10;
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
    /// How much of the size depends on the pressure, 0..=1. More at light pressure if below 0.
    /// This and the next two follow from comparing brushes, so they are less certain.
    pub pressure_to_size: f32,
    /// The same for the flow.
    pub pressure_to_flow: f32,
    /// Whether the tip turns with the stroke.
    pub follows_stroke: bool,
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

/// What a QR code can hold.
#[derive(Clone, Debug, PartialEq)]
pub enum Code {
    Brush(Brush),
    Palette(Palette),
}

/// From the bytes of a QR code. [`Error::WrongKind`] if it is not from ibis Paint.
pub fn read_code(content: &[u8]) -> Result<Code, Error> {
    if let Some(rest) = content.strip_prefix(b"IPBZ") {
        let packed = rest.get(4..).ok_or(Error::Unreadable)?;
        let data = inflate(packed, MAX_CODE_BYTES)?;
        return match block_at(&data, 0) {
            Some((BRUSH, body, _)) => brush(body).map(Code::Brush).ok_or(Error::Unreadable),
            _ => Err(Error::Unreadable),
        };
    }
    let rest = content.strip_prefix(b"IPCP").ok_or(Error::WrongKind)?;
    match block_at(rest, 4) {
        Some((PALETTE, body, _)) => plain_palette(body)
            .map(Code::Palette)
            .ok_or(Error::Unreadable),
        _ => Err(Error::Unreadable),
    }
}

fn inflate(packed: &[u8], most: u64) -> Result<Vec<u8>, Error> {
    let mut data = Vec::new();
    DeflateDecoder::new(packed)
        .take(most + 1)
        .read_to_end(&mut data)
        .map_err(|_| Error::Unreadable)?;
    if data.len() as u64 > most {
        return Err(Error::TooLarge);
    }
    Ok(data)
}

pub fn read_backup(file: &[u8]) -> Result<Backup, Error> {
    let packed = file.strip_prefix(b"IPCF").ok_or(Error::WrongKind)?;
    let data = inflate(packed, MAX_BYTES)?;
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

/// In a QR code, colours follow each other without blocks around them. Nobody knows yet what an
/// empty slot looks like there, so both ways it could be are tried.
fn plain_palette(body: &[u8]) -> Option<Palette> {
    let (name, at) = text_at(body, 4)?;
    let count = u32_at(body, at)? as usize;
    let list = &body[at + 4..];
    let slots = |empty: usize| {
        let mut rest = list;
        let mut colors = Vec::new();
        while let [used, after @ ..] = rest {
            let filled = *used != 0;
            let (color, later) = after.split_at_checked(if filled { 4 } else { empty })?;
            colors.push(match color {
                [r, g, b, a] if filled => Some([*r, *g, *b, *a]),
                _ => None,
            });
            rest = later;
        }
        (colors.len() == count).then_some(colors)
    };
    let colors = slots(4).or_else(|| slots(0))?;
    Some(Palette { name, colors })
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
        pressure_to_size: number(0x34, -1.0, 1.0)?,
        pressure_to_flow: number(0x38, -1.0, 1.0)?,
        follows_stroke: u32_at(&body, 0x30)? & 2 != 0,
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

    fn brush_code(record: &[u8]) -> Vec<u8> {
        let mut out = b"IPBZ\0\x02\x23\x44".to_vec();
        let mut encoder = DeflateEncoder::new(&mut out, Compression::default());
        encoder.write_all(record).unwrap();
        encoder.finish().unwrap();
        out
    }

    #[test]
    fn codes_hold_a_brush_or_a_palette() {
        let mut body = brush_body(b"Leaf \xed\xa0\xbd\xed\xb8\x80", 30.0, [9; 16], None);
        body[0x33] = 3;
        body[0x34..0x38].copy_from_slice(&2f32.to_be_bytes());
        body[0x38..0x3c].copy_from_slice(&(-0.5f32).to_be_bytes());
        let content = brush_code(&block(BRUSH, &body));
        // All the way through a picture.
        let picture = crate::qr::tests::picture(&[&content], 3);
        let codes = crate::qr::read_codes(&picture).unwrap();
        assert_eq!(codes.contents, [&content[..]]);
        let Code::Brush(leaf) = read_code(&content).unwrap() else {
            panic!("this is a brush")
        };
        assert_eq!((leaf.name.as_str(), leaf.size), ("Leaf \u{1f600}", 30.0));
        assert_eq!((leaf.pressure_to_size, leaf.pressure_to_flow), (1.0, -0.5));
        assert!(leaf.follows_stroke);

        // An empty slot with or without a colour.
        for empty in [&[0, 0, 0, 0, 0][..], &[0]] {
            let colors = [&[1, 255, 149, 231, 255][..], empty, &[1, 1, 2, 3, 4]].concat();
            let body = [&[0; 4][..], &text(b"Sample"), &[0, 0, 0, 3], &colors].concat();
            let content = [b"IPCP\0\x01\xfc\x3d", &block(PALETTE, &body)[..]].concat();
            let Code::Palette(palette) = read_code(&content).unwrap() else {
                panic!("this is a palette")
            };
            assert_eq!(palette.name, "Sample");
            let expected = [Some([255, 149, 231, 255]), None, Some([1, 2, 3, 4])];
            assert_eq!(palette.colors, expected);
        }
    }

    #[test]
    fn other_and_damaged_codes_are_errors() {
        assert_eq!(read_code(b"https://example.com"), Err(Error::WrongKind));
        let body = brush_body(b"Leaf", 30.0, [9; 16], None);
        let good = brush_code(&block(BRUSH, &body));
        for length in 0..good.len() {
            assert!(read_code(&good[..length]).is_err(), "cut at {length}");
        }
        for i in 0..good.len() {
            for flip in [1, 0x80, 0xff] {
                let mut bad = good.clone();
                bad[i] ^= flip;
                let _ = read_code(&bad);
            }
        }
        let bomb = brush_code(&vec![0; MAX_CODE_BYTES as usize + 1]);
        assert_eq!(read_code(&bomb), Err(Error::TooLarge));
    }

    /// `IBIS_CODES=folder cargo test -p switch-io -- --ignored --nocapture`
    #[test]
    #[ignore = "needs real pictures with codes"]
    fn what_is_in_real_codes() {
        let folder = std::env::var_os("IBIS_CODES").expect("set IBIS_CODES");
        let mut folders = vec![std::path::PathBuf::from(folder)];
        let (mut pictures, mut read) = (0, 0);
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    folders.push(path);
                    continue;
                }
                let kind = path.extension().and_then(|e| e.to_str());
                if !matches!(kind, Some("png" | "jpg" | "jpeg")) {
                    continue;
                }
                let started = std::time::Instant::now();
                let codes = crate::qr::read_codes(&std::fs::read(&path).unwrap());
                let time = started.elapsed().as_millis();
                pictures += 1;
                let name = path.file_name().unwrap().to_string_lossy();
                match codes {
                    Ok(codes) => {
                        println!("{name}: {} unreadable, {time} ms", codes.unreadable);
                        for content in &codes.contents {
                            let code = read_code(content);
                            read += code.is_ok() as usize;
                            println!("    {code:?}");
                        }
                    }
                    Err(e) => println!("{name}: {e}"),
                }
            }
        }
        println!("{read} codes in {pictures} pictures");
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
