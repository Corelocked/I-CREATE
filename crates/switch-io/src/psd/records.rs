//! Everything in the file except for pixels.

use super::Problem;
use super::span::{Source, Span};
use crate::bytes::Bytes;
use crate::photoshop::{self, Value};
use std::io::{Read, Seek};
use std::ops::Range;

/// The most that Photoshop allows.
const MAX_RECORDS: usize = 8000;
const MAX_CHANNELS: u16 = 56;
/// Far more than the settings of a layer need that are looked at here.
const MAX_SETTINGS: u64 = 4 << 20;
/// In characters.
const MAX_NAME: u64 = 255;
/// In pixels, either way.
pub const MAX_SIDE: i64 = 300_000;
/// Pixels of one layer. Some layers are larger than the canvas, but never by that much.
const MAX_AREA: i64 = 1 << 30;

pub struct Head {
    pub large: bool,
    pub channels: u16,
    pub width: u32,
    pub height: u32,
    pub bits: u16,
    pub mode: Mode,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Bitmap,
    Gray,
    Indexed,
    Rgb,
    Cmyk,
    Lab,
}

/// Where the parts of a file are.
pub struct File<R> {
    pub source: Source<R>,
    pub head: Head,
    /// The colours of an indexed picture.
    pub palette: Vec<u8>,
    /// Which of these is no colour.
    pub clear: Option<u8>,
    pub has_other_profile: bool,
    /// Whether the picture at the end shows the drawing.
    pub is_real: bool,
    pub layers: Range<u64>,
    pub picture: Range<u64>,
}

/// A setting with its name.
type Block<R> = ([u8; 4], Span<R>);

impl<R: Read + Seek> File<R> {
    pub fn open(file: R) -> Result<Self, Problem> {
        let source = Source::new(file)?;
        let mut span = source.span(0..source.length)?;
        if span.array()? != *b"8BPS" {
            return Err(Problem::WrongKind);
        }
        let large = match span.u16()? {
            1 => false,
            2 => true,
            _ => return Err(Problem::WrongKind),
        };
        span.skip(6)?;
        let channels = span.u16()?;
        let (height, width) = (span.u32()?, span.u32()?);
        let bits = span.u16()?;
        let mode = match span.u16()? {
            0 => Mode::Bitmap,
            // Of duotones, only Photoshop knows more than their brightness.
            1 | 8 => Mode::Gray,
            2 => Mode::Indexed,
            3 => Mode::Rgb,
            4 => Mode::Cmyk,
            9 => Mode::Lab,
            7 => return Err(Problem::Unsupported("of the multichannel kind")),
            _ => return Err(Problem::Damaged),
        };
        let sides = 1..=MAX_SIDE as u32;
        let fits = sides.contains(&width)
            && sides.contains(&height)
            && (1..=MAX_CHANNELS).contains(&channels)
            && match mode {
                Mode::Bitmap => bits == 1,
                Mode::Indexed => bits == 8,
                _ => matches!(bits, 8 | 16 | 32),
            };
        if !fits {
            return Err(Problem::Damaged);
        }
        let length = span.u32()?;
        let mut palette = span.part(length as u64)?;
        let palette = if mode == Mode::Indexed {
            palette.array::<768>()?.to_vec()
        } else {
            Vec::new()
        };
        let length = span.u32()?;
        let mut file = Self {
            head: Head {
                large,
                channels,
                width,
                height,
                bits,
                mode,
            },
            palette,
            clear: None,
            has_other_profile: false,
            is_real: true,
            layers: 0..0,
            picture: 0..0,
            source,
        };
        // The drawing is worth having without them.
        if let Err(Problem::Io(e)) = file.read_resources(span.part(length as u64)?) {
            return Err(Problem::Io(e));
        }
        let length = span.length(large)?;
        let start = span.position();
        // A file that was cut off may still have all of its layers.
        file.layers = start..start + length.min(span.left());
        file.picture = file.layers.end..file.source.length;
        Ok(file)
    }

    fn read_resources(&mut self, mut span: Span<R>) -> Result<(), Problem> {
        while span.left() >= 12 {
            // Others write kinds of their own.
            let _kind: [u8; 4] = span.array()?;
            let id = span.u16()?;
            let name = span.u8()? as u64;
            span.skip(name + (name + 1) % 2)?;
            let length = span.u32()? as u64;
            let mut own = span.part(length)?;
            span.skip((length % 2).min(span.left()))?;
            match id {
                1039 if length <= MAX_SETTINGS => {
                    self.has_other_profile = !is_srgb(&own.rest(MAX_SETTINGS)?);
                }
                1047 if length >= 2 => self.clear = u8::try_from(own.u16()?).ok(),
                1057 if length >= 5 => {
                    own.skip(4)?;
                    self.is_real = own.u8()? != 0;
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Bottom first. Returns as well whether the first channel at the end is how opaque the
    /// whole picture is.
    pub fn records(&self) -> Result<(Vec<Record>, bool), Problem> {
        let mut span = self.source.span(self.layers.clone())?;
        if span.left() < 4 {
            return Ok((Vec::new(), false));
        }
        let length = span.length(self.head.large)?;
        if length >= 2 {
            return self.layer_info(span.part(length)?);
        }
        span.skip(length)?;
        if span.left() < 4 {
            return Ok((Vec::new(), false));
        }
        let mask = span.u32()?;
        span.skip(mask as u64)?;
        // Those with more than 8 bits are here instead.
        let (mut records, mut has_alpha) = (Vec::new(), false);
        while let Some((key, block)) = self.block(&mut span)? {
            match &key {
                b"Layr" | b"Lr16" | b"Lr32" if block.left() >= 2 => {
                    let (found, is_clear) = self.layer_info(block)?;
                    records = found;
                    has_alpha |= is_clear;
                }
                // Says the same as the number of layers does otherwise.
                b"Mtrn" | b"Mt16" | b"Mt32" => has_alpha = true,
                _ => {}
            }
        }
        Ok((records, has_alpha))
    }

    /// The next setting with its name, or `None` at the end.
    fn block(&self, span: &mut Span<R>) -> Result<Option<Block<R>>, Problem> {
        /// These have more room for their length in large files.
        const LONG: [&[u8; 4]; 14] = [
            b"LMsk", b"Lr16", b"Lr32", b"Layr", b"Mt16", b"Mt32", b"Mtrn", b"Alph", b"FMsk",
            b"lnk2", b"FEid", b"FXid", b"PxSD", b"lnkE",
        ];
        if span.left() < 12 {
            return Ok(None);
        }
        let mut start: [u8; 4] = span.array()?;
        // Nobody agrees on how these are aligned.
        for _ in 0..3 {
            if is_signature(&start) || span.left() < 9 {
                break;
            }
            start.rotate_left(1);
            start[3] = span.u8()?;
        }
        if !is_signature(&start) {
            return Ok(None);
        }
        let key: [u8; 4] = span.array()?;
        let long = &start == b"8B64" || LONG.contains(&&key);
        let length = span.length(self.head.large && long)?;
        Ok(Some((key, span.part(length)?)))
    }

    fn layer_info(&self, mut span: Span<R>) -> Result<(Vec<Record>, bool), Problem> {
        let count = span.i16()?;
        let has_alpha = count < 0;
        let count = count.unsigned_abs() as usize;
        if count > MAX_RECORDS {
            return Err(Problem::Damaged);
        }
        let mut records = Vec::new();
        for _ in 0..count {
            records.push(self.record(&mut span)?);
        }
        for channel in records.iter_mut().flat_map(|r| &mut r.channels) {
            let length = channel.data.end;
            let start = span.position();
            span.skip(length)?;
            channel.data = start..start + length;
        }
        Ok((records, has_alpha))
    }

    fn record(&self, span: &mut Span<R>) -> Result<Record, Problem> {
        let area = Area::read(span)?;
        let count = span.u16()?;
        if count > MAX_CHANNELS {
            return Err(Problem::Damaged);
        }
        let mut channels = Vec::new();
        for _ in 0..count {
            channels.push(Channel {
                id: span.i16()?,
                // Where it starts is only known after all records.
                data: 0..span.length(self.head.large)?,
            });
        }
        if !is_signature(&span.array()?) {
            return Err(Problem::Damaged);
        }
        let mut record = Record {
            area,
            channels,
            blend: span.array()?,
            opacity: span.u8()?,
            clip: span.u8()? != 0,
            lock_alpha: false,
            hidden: false,
            mask: None,
            name: String::new(),
            folder: None,
            kind: Kind::Pixels,
            fill: 255,
            has_effects: false,
            has_shape: false,
        };
        let flags = span.u8()?;
        (record.lock_alpha, record.hidden) = (flags & 1 != 0, flags & 2 != 0);
        span.skip(1)?;
        let length = span.u32()? as u64;
        let mut more = span.part(length)?;
        let length = more.u32()? as u64;
        record.mask = LayerMask::read(more.part(length)?)?;
        let ranges = more.u32()? as u64;
        more.skip(ranges)?;
        let length = more.u8()? as u64;
        let name = more.part(length)?.rest(255)?;
        record.name = String::from_utf8(name)
            .unwrap_or_else(|e| e.into_bytes().into_iter().map(char::from).collect());
        more.skip(((length + 1).wrapping_neg() % 4).min(more.left()))?;
        while let Some((key, block)) = self.block(&mut more)? {
            // What is odd about it only matters if that is needed.
            record.read_setting(&key, block)?;
        }
        // Some programs write that there is one, and then there is not.
        record.mask = record.mask.filter(|_| record.channel(-2).is_some());
        Ok(record)
    }
}

fn is_signature(bytes: &[u8; 4]) -> bool {
    matches!(bytes, b"8BIM" | b"8B64")
}

/// Goes by its name, which is all that tells it from others.
fn is_srgb(profile: &[u8]) -> bool {
    let has = |name: &[u8]| profile.windows(name.len()).any(|part| part == name);
    has(b"sRGB") || has(b"s\0R\0G\0B") || has(b"Gray") || has(b"Dot Gain")
}

/// In pixels of the canvas, and maybe beyond its edges.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Area {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Area {
    fn read<R: Read + Seek>(span: &mut Span<R>) -> Result<Self, Problem> {
        let (top, left) = (span.i32()?, span.i32()?);
        let (bottom, right) = (span.i32()?, span.i32()?);
        let sides = [left, top, right, bottom].map(i64::from);
        let (width, height) = (sides[2] - sides[0], sides[3] - sides[1]);
        if width <= 0 || height <= 0 {
            return Ok(Self::default());
        }
        if sides.iter().any(|side| side.abs() > 2 * MAX_SIDE)
            || width > MAX_SIDE
            || height > MAX_SIDE
            || width * height > MAX_AREA
        {
            return Err(Problem::Damaged);
        }
        Ok(Self {
            left,
            top,
            right,
            bottom,
        })
    }

    pub fn width(&self) -> u32 {
        (self.right - self.left) as u32
    }

    pub fn height(&self) -> u32 {
        (self.bottom - self.top) as u32
    }

    pub fn is_empty(&self) -> bool {
        self.width() == 0
    }
}

#[derive(Clone, Debug)]
pub struct Channel {
    /// 0 and up for colours, -1 for how opaque it is, and -2 for the mask.
    pub id: i16,
    pub data: Range<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Folder {
    Start,
    End {
        open: bool,
        /// If it has one of its own here, it is this one that counts.
        blend: Option<[u8; 4]>,
    },
}

/// What Photoshop makes the pixels from, if they are not just painted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Pixels,
    Text,
    /// A picture in the picture.
    Object,
    Fill(Option<[u8; 3]>),
    Adjustment,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayerMask {
    pub area: Area,
    /// Everywhere else.
    pub outside: u8,
    pub off: bool,
    /// Photoshop makes it softer or weaker.
    pub is_changed: bool,
}

impl LayerMask {
    fn read<R: Read + Seek>(mut span: Span<R>) -> Result<Option<Self>, Problem> {
        if span.left() < 18 {
            return Ok(None);
        }
        let area = Area::read(&mut span)?;
        let outside = span.u8()?;
        let flags = span.u8()?;
        let mut mask = Self {
            area,
            outside,
            off: flags & 2 != 0,
            is_changed: false,
        };
        if flags & 16 != 0 && span.left() > 0 {
            let which = span.u8()?;
            if which & 1 != 0 && span.left() >= 1 {
                mask.is_changed |= span.u8()? != 255;
            }
            if which & 2 != 0 && span.left() >= 8 {
                mask.is_changed |= f64::from_be_bytes(span.array()?) > 0.0;
            }
        }
        Ok(Some(mask))
    }
}

pub struct Record {
    pub area: Area,
    pub channels: Vec<Channel>,
    pub blend: [u8; 4],
    pub opacity: u8,
    /// Like the opacity, but effects are left as they are.
    pub fill: u8,
    pub clip: bool,
    pub lock_alpha: bool,
    pub hidden: bool,
    pub mask: Option<LayerMask>,
    pub name: String,
    pub folder: Option<Folder>,
    pub kind: Kind,
    pub has_effects: bool,
    /// An outline hides parts of it.
    pub has_shape: bool,
}

impl Record {
    pub fn channel(&self, id: i16) -> Option<&Channel> {
        self.channels.iter().find(|channel| channel.id == id)
    }

    fn read_setting<R: Read + Seek>(
        &mut self,
        key: &[u8; 4],
        mut span: Span<R>,
    ) -> Result<(), Problem> {
        match key {
            b"luni" if span.left() >= 4 => {
                let units = (span.u32()? as u64).min(MAX_NAME) * 2;
                let units = span.part(units.min(span.left()))?.rest(MAX_NAME * 2)?;
                let units = units.as_chunks::<2>().0.iter();
                let units: Vec<u16> = units.map(|u| u16::from_be_bytes(*u)).collect();
                self.name = String::from_utf16_lossy(&units);
            }
            b"lsct" | b"lsdk" if span.left() >= 4 => {
                let kind = span.u32()?;
                let mut blend = None;
                if span.left() >= 8 {
                    span.skip(4)?;
                    blend = Some(span.array()?);
                }
                self.folder = match kind {
                    1 | 2 => Some(Folder::End {
                        open: kind == 1,
                        blend,
                    }),
                    3 => Some(Folder::Start),
                    _ => self.folder,
                };
            }
            b"lspf" if span.left() >= 4 => self.lock_alpha |= span.u32()? & 1 != 0,
            b"iOpa" if span.left() >= 1 => self.fill = span.u8()?,
            b"vmsk" | b"vsms" => self.has_shape = true,
            b"TySh" | b"tySh" => self.kind = Kind::Text,
            b"SoLd" | b"SoLE" | b"PlLd" | b"plLd" => self.kind = Kind::Object,
            b"SoCo" => {
                let settings = span.rest(MAX_SETTINGS).unwrap_or_default();
                self.kind = Kind::Fill(fill_color(&settings));
            }
            b"GdFl" | b"PtFl" => self.kind = Kind::Fill(None),
            b"lfx2" | b"lmfx" => {
                let settings = span.rest(MAX_SETTINGS).unwrap_or_default();
                self.has_effects |= has_effects(&settings);
            }
            b"brit" | b"levl" | b"curv" | b"expA" | b"vibA" | b"hue " | b"hue2" | b"blnc"
            | b"blwh" | b"phfl" | b"mixr" | b"clrL" | b"nvrt" | b"post" | b"thrs" | b"grdm"
            | b"selc" => self.kind = Kind::Adjustment,
            _ => {}
        }
        Ok(())
    }
}

/// Of a layer that is nothing but one colour.
fn fill_color(settings: &[u8]) -> Option<[u8; 3]> {
    let mut bytes = Bytes(settings);
    bytes.u32().ok()?;
    let all = photoshop::object(&mut bytes, 0).ok()?;
    let color = all.object("Clr ")?;
    let part = |key| Some(color.number(key)?.round().clamp(0.0, 255.0) as u8);
    Some([part("Rd  ")?, part("Grn ")?, part("Bl  ")?])
}

/// Whether any of the effects is on. They stay in the file if they are not.
fn has_effects(settings: &[u8]) -> bool {
    let mut bytes = Bytes(settings);
    let all = bytes.take(8).and_then(|_| photoshop::object(&mut bytes, 0));
    let Ok(all) = all else {
        return true;
    };
    let is_on = |value: &Value| match value {
        Value::Object(effect) => effect.flag("enab") == Some(true),
        _ => false,
    };
    all.flag("masterFXSwitch") != Some(false)
        && all.0.iter().any(|(_, value)| match value {
            Value::List(effects) => effects.iter().any(is_on),
            value => is_on(value),
        })
}
