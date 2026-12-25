//! Brushes from Photoshop (`.abr`).
//!
//! Only the oldest versions of the file are described by Adobe. The rest follows from files
//! and agrees with what others found out. All of it is big-endian. The old kind is a plain list
//! of brushes. The new kind has sections: pictures of tips (`samp`), papers (`patt`), and the
//! settings (`desc`), which refer to the first two by their ids. If the settings contain
//! something unknown, the tips still are worth having.

use crate::bytes::Bytes;
use crate::{Error, Found, MAX_BRUSHES};
use brush_engine::{Brush, DualMode, Follow, Second, TipImage};
use std::collections::HashMap;
use std::sync::Arc;

/// Settings contain other settings, though never this deep.
const MAX_DEPTH: usize = 24;
/// From the start of a tip to its picture, in case the list in between cannot be read.
const TIP_HEAD: usize = 264;

/// Whether it begins like one of these files.
pub fn is_brushes(file: &[u8]) -> bool {
    matches!(file, [0, 1 | 2 | 6 | 7 | 9 | 10, _, _, ..])
}

pub fn read_brushes(file: &[u8]) -> Result<Found, Error> {
    let mut bytes = Bytes(file);
    let found = match bytes.u16()? {
        version @ (1 | 2) => old_brushes(bytes, version)?,
        6 | 7 | 9 | 10 => new_brushes(bytes)?,
        _ => return Err(Error::WrongKind),
    };
    if found.brushes.is_empty() {
        return Err(Error::Unreadable);
    }
    Ok(found)
}

/// One channel of a picture.
struct Plane {
    width: usize,
    height: usize,
    pixels: Vec<u8>,
}

impl Plane {
    fn tip(&self) -> Option<Arc<TipImage>> {
        let tip = TipImage::new(self.width as u32, self.height as u32, &self.pixels);
        tip.map(Arc::new)
    }

    fn mirror(&mut self, across: bool, down: bool) {
        if across {
            let rows = self.pixels.chunks_exact_mut(self.width);
            rows.for_each(|row| row.reverse());
        }
        if down {
            let rows = self.pixels.chunks_exact(self.width).rev();
            self.pixels = rows.flatten().copied().collect();
        }
    }
}

/// Top, left, bottom and right, then how the pixels are stored, then the pixels.
fn plane(bytes: &mut Bytes<'_>) -> Result<Plane, Error> {
    let [top, left, bottom, right] = [bytes.i32()?, bytes.i32()?, bytes.i32()?, bytes.i32()?];
    let side = |from: i32, to: i32| {
        let side = to as i64 - from as i64;
        let most = TipImage::MAX_SOURCE_SIDE as i64;
        match side {
            ..=0 => Err(Error::Unreadable),
            side if side > most => Err(Error::TooLarge),
            side => Ok(side as usize),
        }
    };
    let (width, height) = (side(left, right)?, side(top, bottom)?);
    let depth = match bytes.u16()? {
        depth @ (8 | 16) => depth as usize / 8,
        _ => return Err(Error::Unreadable),
    };
    let row = width * depth;
    let samples = match bytes.u8()? {
        0 => bytes.take(row * height)?.to_vec(),
        1 => {
            let mut lengths = bytes.part(height * 2)?;
            let mut samples = Vec::with_capacity((row * height).min(bytes.0.len() * 128));
            for _ in 0..height {
                let length = lengths.u16()? as usize;
                unpack(bytes.take(length)?, row, &mut samples)?;
            }
            samples
        }
        _ => return Err(Error::Unreadable),
    };
    let pixels = if depth == 1 {
        samples
    } else {
        let values = samples.as_chunks::<2>().0.iter();
        let values: Vec<u32> = values.map(|v| u16::from_be_bytes(*v) as u32).collect();
        // Photoshop stops at 32768, others do not.
        let full = if values.iter().any(|&v| v > 32768) {
            65535
        } else {
            32768
        };
        values.iter().map(|v| (v * 255 / full) as u8).collect()
    };
    Ok(Plane {
        width,
        height,
        pixels,
    })
}

/// Undo PackBits for one row.
fn unpack(packed: &[u8], row: usize, out: &mut Vec<u8>) -> Result<(), Error> {
    let end = out.len() + row;
    let mut bytes = Bytes(packed);
    while out.len() < end && !bytes.is_empty() {
        let count = bytes.u8()? as usize;
        match count {
            0..=127 => out.extend_from_slice(bytes.take(count + 1)?),
            128 => {}
            _ => {
                let value = bytes.u8()?;
                out.extend(std::iter::repeat_n(value, 257 - count));
            }
        }
    }
    if out.len() == end {
        Ok(())
    } else {
        Err(Error::Unreadable)
    }
}

/// A length in characters, then these in UTF-16.
fn text(bytes: &mut Bytes<'_>) -> Result<String, Error> {
    let length = bytes.u32()? as usize;
    let units = bytes.take(length.checked_mul(2).ok_or(Error::Unreadable)?)?;
    let units = units.as_chunks::<2>().0.iter();
    let units: Vec<u16> = units.map(|u| u16::from_be_bytes(*u)).collect();
    let text = String::from_utf16_lossy(&units);
    Ok(text.trim_end_matches('\0').to_owned())
}

/// Some names are references with the name at the end.
fn display_name(name: &str) -> String {
    let name = match name.strip_prefix("$$$/") {
        Some(reference) => reference.rsplit('=').next().unwrap_or(reference),
        None => name,
    };
    name.trim().to_owned()
}

fn numbered(name: &str, index: usize) -> String {
    match display_name(name) {
        name if name.is_empty() => format!("Photoshop brush {}", index + 1),
        name => name,
    }
}

/// How this app draws without being told otherwise is not how Photoshop does.
fn plain() -> Brush {
    Brush {
        min_size: 1.0,
        pressure_gamma: 1.0,
        spacing: 0.25,
        follow: Follow::Nothing,
        ..Brush::default()
    }
}

fn round(brush: Brush, diameter: f32, hardness: f32) -> Brush {
    Brush {
        // Soft edges reach a bit farther there.
        size: diameter * (1.0 + 0.1 * ((1.0 - hardness) * 4.0).min(1.0)),
        hardness,
        ..brush
    }
}

fn old_brushes(mut bytes: Bytes<'_>, version: u16) -> Result<Found, Error> {
    let count = bytes.u16()? as usize;
    let mut found = Found::default();
    for index in 0..count.min(MAX_BRUSHES) {
        let kind = bytes.u16()?;
        let mut entry = bytes.sized()?;
        match old_brush(&mut entry, kind, version, index) {
            Ok(brush) => found.add(brush)?,
            Err(_) => found.unreadable += 1,
        }
    }
    Ok(found)
}

fn old_brush(bytes: &mut Bytes<'_>, kind: u16, version: u16, index: usize) -> Result<Brush, Error> {
    bytes.u32()?;
    let spacing = match bytes.u16()? {
        0 => 0.25,
        percent => percent as f32 / 100.0,
    };
    let named = version == 2 && (kind == 2 || bytes.0.len() > 8);
    let name = if named { text(bytes)? } else { String::new() };
    let brush = Brush {
        name: numbered(&name, index),
        spacing,
        ..plain()
    };
    match kind {
        1 => {
            let (diameter, roundness) = (bytes.u16()?, bytes.u16()?);
            let (angle, hardness) = (bytes.i16()?, bytes.u16()?);
            let brush = Brush {
                roundness: roundness as f32 / 100.0,
                angle: -(angle as f32).to_radians(),
                ..brush
            };
            let hardness = (hardness as f32 / 100.0).min(1.0);
            Ok(round(brush, diameter as f32, hardness))
        }
        2 => {
            // Whether it is smoothed, and the size once more.
            bytes.take(1 + 4 * 2)?;
            let plane = plane(bytes)?;
            Ok(Brush {
                size: plane.width.max(plane.height) as f32,
                tip: Some(plane.tip().ok_or(Error::Unreadable)?),
                ..brush
            })
        }
        _ => Err(Error::Unreadable),
    }
}

fn new_brushes(mut bytes: Bytes<'_>) -> Result<Found, Error> {
    let kind = bytes.u16()?;
    if !(1..=2).contains(&kind) {
        return Err(Error::Unreadable);
    }
    let (mut tips, mut papers, mut settings) = (Vec::new(), HashMap::new(), None);
    while bytes.0.len() >= 12 {
        if bytes.take(4)? != b"8BIM" {
            return Err(Error::Unreadable);
        }
        let key = bytes.take(4)?;
        // The last one may be cut a little short.
        let length = bytes.u32()? as usize;
        let section = bytes.part(length.min(bytes.0.len()))?;
        let padding = length.wrapping_neg() % 4;
        bytes.take(padding.min(bytes.0.len()))?;
        match key {
            b"samp" => tips = tip_entries(section),
            b"patt" => papers = paper_entries(section),
            b"desc" => settings = Some(section),
            _ => {}
        }
    }
    let presets = settings.and_then(|mut section| {
        section.u32().ok()?;
        let Ok(Value::Object(all)) = object(&mut section, 0).map(Value::Object) else {
            return None;
        };
        match all.0.into_iter().find(|(key, _)| key == "Brsh") {
            Some((_, Value::List(presets))) => Some(presets),
            _ => None,
        }
    });
    let mut found = Found::default();
    let mut shared = Shared {
        kind,
        entries: tips.iter().copied().collect(),
        papers,
        tips: HashMap::new(),
        used_papers: HashMap::new(),
    };
    let Some(presets) = presets else {
        for (index, (id, _)) in tips.iter().take(MAX_BRUSHES).enumerate() {
            match shared.tip(id, [false; 2]) {
                Some((tip, size)) => found.add(Brush {
                    name: numbered("", index),
                    size,
                    tip: Some(tip),
                    ..plain()
                })?,
                None => found.unreadable += 1,
            }
        }
        return Ok(found);
    };
    for (index, preset) in presets.iter().take(MAX_BRUSHES).enumerate() {
        let Value::Object(preset) = preset else {
            continue;
        };
        match shared.brush(preset, index) {
            Some((brush, simpler)) => {
                found.add(brush)?;
                found.simplified += simpler as usize;
            }
            None => found.unreadable += 1,
        }
    }
    Ok(found)
}

/// The id of each tip and what follows it.
fn tip_entries(mut section: Bytes<'_>) -> Vec<(&[u8], Bytes<'_>)> {
    let mut entries = Vec::new();
    while let Ok(length) = section.u32() {
        let length = length as usize;
        let Ok(mut entry) = section.part(length) else {
            break;
        };
        let padding = length.wrapping_neg() % 4;
        section.take(padding.min(section.0.len())).expect("checked");
        let id = entry.u8().and_then(|length| entry.take(length as usize));
        entries.extend(id.map(|id| (id, entry)));
    }
    entries
}

struct Paper<'a> {
    mode: u32,
    planes: Bytes<'a>,
}

fn paper_entries(mut section: Bytes<'_>) -> HashMap<String, Paper<'_>> {
    let mut papers = HashMap::new();
    while let Ok(length) = section.u32() {
        let length = length as usize;
        let Ok(mut entry) = section.part(length) else {
            break;
        };
        let padding = length.wrapping_neg() % 4;
        section.take(padding.min(section.0.len())).expect("checked");
        let paper = (|| {
            let (_version, mode) = (entry.u32()?, entry.u32()?);
            // Its size, which the planes have as well.
            entry.take(4)?;
            text(&mut entry)?;
            let length = entry.u8()? as usize;
            let id = String::from_utf8_lossy(entry.take(length)?).into_owned();
            let planes = entry;
            Ok::<_, Error>((id, Paper { mode, planes }))
        })();
        papers.extend(paper);
    }
    papers
}

/// The channels in a "virtual memory array list", up to `most` of them.
fn planes(mut bytes: Bytes<'_>, most: usize) -> Result<Vec<Plane>, Error> {
    if bytes.u32()? != 3 {
        return Err(Error::Unreadable);
    }
    let mut list = bytes.sized()?;
    list.take(16)?;
    let count = list.u32()? as usize;
    let mut planes = Vec::new();
    // One more for each of two masks.
    for _ in 0..count.min(256) + 2 {
        if planes.len() == most || list.is_empty() {
            break;
        }
        if list.u32()? == 0 {
            continue;
        }
        let mut channel = list.sized()?;
        if channel.is_empty() {
            continue;
        }
        // The depth, which comes again after the size.
        channel.take(4)?;
        planes.push(plane(&mut channel)?);
    }
    Ok(planes)
}

/// A picture, and how many pixels it measures in the other app.
type Measured = (Arc<TipImage>, f32);

/// What presets refer to. Several often use the same.
struct Shared<'a> {
    kind: u16,
    entries: HashMap<&'a [u8], Bytes<'a>>,
    papers: HashMap<String, Paper<'a>>,
    tips: HashMap<(Vec<u8>, [bool; 2]), Option<Measured>>,
    used_papers: HashMap<(String, [i32; 3]), Option<Measured>>,
}

impl Shared<'_> {
    /// With how large it is.
    fn tip(&mut self, id: &[u8], mirror: [bool; 2]) -> Option<Measured> {
        let key = (id.to_vec(), mirror);
        if let Some(known) = self.tips.get(&key) {
            return known.clone();
        }
        let tip = self.entries.get(id).and_then(|entry| {
            let mut plane = self.tip_plane(*entry).ok()?;
            plane.mirror(mirror[0], mirror[1]);
            Some((plane.tip()?, plane.width.max(plane.height) as f32))
        });
        self.tips.insert(key, tip.clone());
        tip
    }

    fn tip_plane(&self, mut entry: Bytes<'_>) -> Result<Plane, Error> {
        if self.kind == 1 {
            entry.take(10)?;
            return plane(&mut entry);
        }
        let mut list = entry;
        list.take(4)?;
        let first = planes(list, 1).ok().and_then(|mut planes| planes.pop());
        first.map_or_else(
            || {
                entry.take(TIP_HEAD)?;
                plane(&mut entry)
            },
            Ok,
        )
    }

    /// With the size after which it repeats. `look` is whether it is inverted, its brightness
    /// and its contrast.
    fn paper(&mut self, id: &str, look: [i32; 3]) -> Option<Measured> {
        let key = (id.to_owned(), look);
        if let Some(known) = self.used_papers.get(&key) {
            return known.clone();
        }
        let paper = self.papers.get(id).and_then(|paper| {
            let channels = match paper.mode {
                1 | 8 => 1,
                3 => 3,
                _ => return None,
            };
            let mut planes = planes(paper.planes, channels).ok()?;
            if planes.len() < channels {
                return None;
            }
            let mut gray = planes.remove(0);
            if let [green, blue] = planes.as_slice() {
                if [green, blue]
                    .iter()
                    .any(|p| p.pixels.len() != gray.pixels.len())
                {
                    return None;
                }
                let others = green.pixels.iter().zip(&blue.pixels);
                for (r, (&g, &b)) in gray.pixels.iter_mut().zip(others) {
                    *r = crate::qr::gray(&[*r, g, b]) as u8;
                }
            }
            let [inverted, brightness, contrast] = look;
            let c = contrast.clamp(-100, 99) as f32 / 100.0;
            let steeper = if c < 0.0 { 1.0 + c } else { 1.0 / (1.0 - c) };
            for v in &mut gray.pixels {
                let from = if inverted == 0 { *v } else { 255 - *v } as f32;
                *v = ((from + brightness as f32 - 127.0) * steeper + 127.0) as u8;
            }
            let (width, height) = (gray.width as u32, gray.height as u32);
            let tile = TipImage::tile(width, height, &gray.pixels)?;
            Some((Arc::new(tile), width.max(height) as f32))
        });
        self.used_papers.insert(key, paper.clone());
        paper
    }

    /// Also returns whether it does things that this app cannot.
    fn brush(&mut self, preset: &Object, index: usize) -> Option<(Brush, bool)> {
        let tip = preset.object("Brsh")?;
        let mut simpler = matches!(tip.1.as_str(), "dBrush" | "dTips");
        let share = |object: &Object, key: &str| object.number(key).map(|v| v / 100.0);
        let mut brush = Brush {
            name: numbered(preset.text("Nm  ").unwrap_or_default(), index),
            angle: -tip.number("Angl").unwrap_or(0.0).to_radians(),
            roundness: share(tip, "Rndn").unwrap_or(1.0),
            ..plain()
        };
        if tip.flag("Intr") != Some(false)
            && let Some(spacing) = share(tip, "Spcn").filter(|v| *v > 0.0)
        {
            brush.spacing = spacing;
        }
        let diameter = tip.number("Dmtr");
        if let Some(id) = tip.text("sampledData") {
            let mirror = ["flipX", "flipY"].map(|key| tip.flag(key) == Some(true));
            let (image, size) = self.tip(id.as_bytes(), mirror)?;
            brush.size = diameter.unwrap_or(size);
            brush.tip = Some(image);
        } else {
            let hardness = share(tip, "Hrdn").unwrap_or(1.0).clamp(0.0, 1.0);
            brush = round(brush, diameter.unwrap_or(30.0), hardness);
        }

        let on = |key: &str| preset.flag(key) == Some(true);
        let options = preset.object("toolOptions");
        let option = |key: &str| options.is_some_and(|o| o.flag(key) == Some(true));
        if on("useTipDynamics") {
            if let Some(size) = preset.object("szVr") {
                brush.size_jitter = share(size, "jitter").unwrap_or(0.0);
                if size.control() == PRESSURE {
                    brush.min_size = share(preset, "minimumDiameter").unwrap_or(0.0);
                } else if size.control() == TILT {
                    brush.tilt_widening = share(preset, "tiltScale").unwrap_or(1.0);
                }
            }
            if let Some(angle) = preset.object("angleDynamics") {
                // Up to a full turn either way, which is as random as half a turn.
                brush.angle_jitter = 2.0 * share(angle, "jitter").unwrap_or(0.0);
                brush.follow = match angle.control() {
                    5 | 6 => Follow::Stroke,
                    TILT | 7 | 8 => Follow::Pen,
                    _ => Follow::Nothing,
                };
            }
            (brush.flip_x, brush.flip_y) = (on("flipX"), on("flipY"));
        }
        if option("usePressureOverridesSize") && brush.min_size == 1.0 {
            brush.min_size = 0.0;
        }
        if on("useScatter") {
            let scatter = preset.object("scatterDynamics");
            brush.scatter = scatter.and_then(|s| share(s, "jitter")).unwrap_or(0.0) / 2.0;
            brush.count = preset.number("Cnt ").unwrap_or(1.0).round() as u32;
            let count = preset.object("countDynamics");
            brush.count_jitter = count.and_then(|c| share(c, "jitter")).unwrap_or(0.0);
        }
        if on("usePaintDynamics") {
            // Of the flow, and of the opacity, which works on single dabs as well.
            for dynamics in ["prVr", "opVr"].iter().filter_map(|key| preset.object(key)) {
                let jitter = share(dynamics, "jitter").unwrap_or(0.0);
                brush.flow_jitter = brush.flow_jitter.max(jitter);
                if dynamics.control() == PRESSURE {
                    let least = share(dynamics, "Mnm ").unwrap_or(0.0);
                    brush.min_flow = brush.min_flow.min(least);
                }
            }
        }
        if option("usePressureOverridesOpacity") {
            brush.min_flow = 0.0;
        }
        if let Some(options) = options {
            brush.opacity = share(options, "Opct").unwrap_or(1.0);
            brush.flow = share(options, "flow").unwrap_or(1.0);
            if option("smoothing") {
                brush.stabilizer = share(options, "smoothingValue").unwrap_or(0.0);
            }
            if options.1 == "MixB" {
                let amount = |key, usual| share(options, key).unwrap_or(usual).clamp(0.0, 1.0);
                // Without the mix, wet paint is only thinner.
                brush.mixing = amount("wetness", 0.5) * (0.3 + 0.7 * amount("mix", 0.5));
                brush.drying = 0.6 * (1.0 - amount("dryness", 1.0));
                // It also gets dirty and is cleaned, which ours never is.
                simpler = true;
            }
        }
        if on("useColorDynamics") {
            let jitter = |key: &str| share(preset, key).unwrap_or(0.0);
            brush.hue_jitter = jitter("H   ");
            brush.saturation_jitter = jitter("Strt");
            brush.value_jitter = jitter("Brgh");
            // The colour only changes from stroke to stroke here.
            simpler |= preset.flag("colorDynamicsPerTip") != Some(false);
        }
        if on("useTexture") {
            simpler |= !self.put_on_paper(&mut brush, preset);
        }
        let dual = preset.object("dualBrush");
        if let Some(dual) = dual.filter(|dual| dual.flag("useDualBrush") == Some(true)) {
            let second = self.second(dual, brush.size);
            simpler |= second.as_ref().is_none_or(|(_, simpler)| *simpler);
            brush.second = second.map(|(second, _)| second);
        }
        if on("Wtdg") {
            // The inside is about as dense as theirs with this.
            brush.wet_edges = 0.65;
        }
        simpler |= on("Nose");
        Some((brush, simpler))
    }

    /// The brush inside of one of this size. Also returns whether it does things that this app
    /// cannot.
    fn second(&mut self, dual: &Object, size: f32) -> Option<(Second, bool)> {
        let tip = dual.object("Brsh")?;
        let share = |object: &Object, key: &str| object.number(key).map(|v| v / 100.0);
        let on = |object: &Object, key: &str| object.flag(key) == Some(true);
        let (mode, same) = dual_mode(dual.text("BlnM").unwrap_or("Mltp"));
        let mut simpler = !same || matches!(tip.1.as_str(), "dBrush" | "dTips");
        let mut second = Second {
            mode,
            hardness: share(tip, "Hrdn").unwrap_or(1.0).clamp(0.0, 1.0),
            // The one next to the tips counts, and that of the tip is what it began with.
            spacing: (share(dual, "Spcn").or_else(|| share(tip, "Spcn")))
                .filter(|v| *v > 0.0)
                .unwrap_or(0.25),
            scatter: 0.0,
            count: 1,
            roundness: share(tip, "Rndn").unwrap_or(1.0),
            angle: -tip.number("Angl").unwrap_or(0.0).to_radians(),
            // Theirs is mirrored at random.
            flip_x: on(dual, "Flip"),
            flip_y: on(dual, "Flip"),
            ..Second::default()
        };
        let mut diameter = tip.number("Dmtr");
        if let Some(id) = tip.text("sampledData") {
            let mirror = ["flipX", "flipY"].map(|key| on(tip, key));
            match self.tip(id.as_bytes(), mirror) {
                Some((image, size)) => {
                    diameter = diameter.or(Some(size));
                    second.tip = Some(image);
                }
                // Then a round one has to do.
                None => simpler = true,
            }
        }
        second.size = diameter.unwrap_or(30.0) / size.max(1.0);
        if on(dual, "useScatter") {
            let scatter = dual.object("scatterDynamics");
            second.scatter = scatter.and_then(|s| share(s, "jitter")).unwrap_or(0.0) / 2.0;
            second.count = dual.number("Cnt ").unwrap_or(1.0).round() as u32;
            let count = dual.object("countDynamics");
            second.count_jitter = count.and_then(|c| share(c, "jitter")).unwrap_or(0.0);
        }
        Some((second, simpler))
    }

    /// Returns false if its paper is not in the file.
    fn put_on_paper(&mut self, brush: &mut Brush, preset: &Object) -> bool {
        // How dark parts of the paper work depends on this.
        let mode = preset.text("textureBlendMode").unwrap_or("Mltp");
        let raised = ["Sbtr", "subtract", "height", "linearHeight"].contains(&mode);
        let inverted = preset.flag("InvT") == Some(true);
        let number = |key: &str| preset.number(key).unwrap_or(0.0) as i32;
        let look = [
            (raised != inverted) as i32,
            number("textureBrightness"),
            number("textureContrast"),
        ];
        brush.grain = preset.number("textureDepth").unwrap_or(100.0) / 100.0;
        let id = preset.object("Txtr").and_then(|paper| paper.text("Idnt"));
        let Some((paper, size)) = id.and_then(|id| self.paper(id, look)) else {
            return false;
        };
        brush.grain_image = Some(paper);
        brush.grain_scale = size * preset.number("textureScale").unwrap_or(100.0) / 100.0;
        true
    }
}

/// How two brushes are combined, by its short or its long name, and whether it is just the same
/// here.
fn dual_mode(name: &str) -> (DualMode, bool) {
    match name {
        "Mltp" | "multiply" => (DualMode::Multiply, true),
        "Drkn" | "darken" => (DualMode::Darken, true),
        "Ovrl" | "overlay" => (DualMode::Overlay, true),
        "linearBurn" => (DualMode::Burn, true),
        "blendSubtraction" | "Sbtr" | "subtract" => (DualMode::Subtract, true),
        "CBrn" | "colorBurn" | "hardMix" => (DualMode::Burn, false),
        "CDdg" | "colorDodge" => (DualMode::Overlay, false),
        "height" | "linearHeight" => (DualMode::Subtract, false),
        _ => (DualMode::Multiply, false),
    }
}

const PRESSURE: i32 = 2;
const TILT: i32 = 3;

/// Settings by their keys, and what kind of thing they describe.
pub(crate) struct Object(pub(crate) Vec<(String, Value)>, String);

pub(crate) enum Value {
    Object(Object),
    List(Vec<Value>),
    Number(f64),
    Flag(bool),
    /// Text, or the name of one of several choices.
    Text(String),
    Other,
}

impl Object {
    fn get(&self, key: &str) -> Option<&Value> {
        let found = self.0.iter().find(|(other, _)| other == key);
        found.map(|(_, value)| value)
    }

    pub(crate) fn object(&self, key: &str) -> Option<&Object> {
        match self.get(key)? {
            Value::Object(object) => Some(object),
            _ => None,
        }
    }

    pub(crate) fn number(&self, key: &str) -> Option<f32> {
        match self.get(key)? {
            Value::Number(number) if number.is_finite() => Some(*number as f32),
            _ => None,
        }
    }

    pub(crate) fn flag(&self, key: &str) -> Option<bool> {
        match self.get(key)? {
            Value::Flag(flag) => Some(*flag),
            _ => None,
        }
    }

    fn text(&self, key: &str) -> Option<&str> {
        match self.get(key)? {
            Value::Text(text) => Some(text),
            _ => None,
        }
    }

    /// What a setting changes with.
    fn control(&self) -> i32 {
        self.number("bVTy").unwrap_or(0.0) as i32
    }
}

pub(crate) fn object(bytes: &mut Bytes<'_>, depth: usize) -> Result<Object, Error> {
    if depth > MAX_DEPTH {
        return Err(Error::Unreadable);
    }
    text(bytes)?;
    let class = word(bytes)?;
    let count = bytes.u32()?;
    let mut items = Vec::new();
    for _ in 0..count {
        let key = word(bytes)?;
        items.push((key, value(bytes, depth)?));
    }
    Ok(Object(items, class))
}

/// Four letters, or any number of them after their count.
fn word(bytes: &mut Bytes<'_>) -> Result<String, Error> {
    let length = match bytes.u32()? {
        0 => 4,
        length => length as usize,
    };
    Ok(String::from_utf8_lossy(bytes.take(length)?).into_owned())
}

/// Its kind comes first.
fn value(bytes: &mut Bytes<'_>, depth: usize) -> Result<Value, Error> {
    Ok(match bytes.take(4)? {
        b"Objc" | b"GlbO" => Value::Object(object(bytes, depth + 1)?),
        b"VlLs" if depth < MAX_DEPTH => {
            let count = bytes.u32()?;
            let items = (0..count).map(|_| value(bytes, depth + 1));
            Value::List(items.collect::<Result<_, _>>()?)
        }
        b"UntF" => {
            bytes.take(4)?;
            Value::Number(bytes.f64()?)
        }
        b"UnFl" => {
            bytes.take(4)?;
            Value::Number(bytes.f32()? as f64)
        }
        b"doub" => Value::Number(bytes.f64()?),
        b"long" => Value::Number(bytes.i32()? as f64),
        b"comp" => Value::Number(bytes.i64()? as f64),
        b"bool" => Value::Flag(bytes.u8()? != 0),
        b"TEXT" => Value::Text(text(bytes)?),
        b"enum" => {
            word(bytes)?;
            Value::Text(word(bytes)?)
        }
        b"tdta" | b"alis" => {
            bytes.sized()?;
            Value::Other
        }
        b"type" | b"GlbC" => {
            class(bytes)?;
            Value::Other
        }
        b"obj " => {
            for _ in 0..bytes.u32()? {
                let kind = bytes.take(4)?;
                class(bytes)?;
                match kind {
                    b"prop" => _ = word(bytes)?,
                    b"Clss" => {}
                    b"Enmr" => {
                        word(bytes)?;
                        word(bytes)?;
                    }
                    b"rele" | b"Idnt" | b"indx" => _ = bytes.u32()?,
                    b"name" => _ = text(bytes)?,
                    _ => return Err(Error::Unreadable),
                }
            }
            Value::Other
        }
        // Without its length there is no way past it.
        _ => return Err(Error::Unreadable),
    })
}

fn class(bytes: &mut Bytes<'_>) -> Result<(), Error> {
    text(bytes)?;
    word(bytes)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unicode(text: &str) -> Vec<u8> {
        let units: Vec<u16> = text.encode_utf16().chain([0]).collect();
        let mut out = (units.len() as u32).to_be_bytes().to_vec();
        units.iter().for_each(|u| out.extend(u.to_be_bytes()));
        out
    }

    fn id(word: &str) -> Vec<u8> {
        let length = if word.len() == 4 {
            0
        } else {
            word.len() as u32
        };
        [&length.to_be_bytes(), word.as_bytes()].concat()
    }

    enum V {
        O(&'static str, Vec<(&'static str, V)>),
        L(Vec<V>),
        N(f64),
        I(i32),
        B(bool),
        T(&'static str),
    }
    use V::{B, I, L, N, O, T};

    fn encode(value: &V) -> Vec<u8> {
        match value {
            O(class, items) => [b"Objc".to_vec(), described(class, items)].concat(),
            L(items) => {
                let mut out = [*b"VlLs", (items.len() as u32).to_be_bytes()].concat();
                items.iter().for_each(|item| out.extend(encode(item)));
                out
            }
            N(v) => [b"UntF#Prc".as_slice(), &v.to_be_bytes()].concat(),
            I(v) => [*b"long", v.to_be_bytes()].concat(),
            B(v) => [b"bool".as_slice(), &[*v as u8]].concat(),
            T(v) => [b"TEXT".to_vec(), unicode(v)].concat(),
        }
    }

    fn described(class: &str, items: &[(&str, V)]) -> Vec<u8> {
        let count = (items.len() as u32).to_be_bytes().to_vec();
        let mut out = [unicode(""), id(class), count].concat();
        for (key, value) in items {
            out.extend([id(key), encode(value)].concat());
        }
        out
    }

    /// The size, depth and pixels of a plane, packed or not.
    fn pixels(width: u32, height: u32, values: &[u8], packed: bool) -> Vec<u8> {
        let mut out = Vec::new();
        for v in [7, 5, 7 + height, 5 + width] {
            out.extend(v.to_be_bytes());
        }
        out.extend([0, 8, packed as u8]);
        if packed {
            let rows = values.chunks(width as usize);
            // As they are, in one run each.
            rows.clone()
                .for_each(|row| out.extend((row.len() as u16 + 1).to_be_bytes()));
            rows.for_each(|row| out.extend([&[row.len() as u8 - 1], row].concat()));
        } else {
            out.extend(values);
        }
        out
    }

    fn planes_list(channels: u32, at: u32, planes: &[Vec<u8>]) -> Vec<u8> {
        let mut list = [0; 16].to_vec();
        list.extend(channels.to_be_bytes());
        for channel in 0..channels + 2 {
            match planes.get(channel.wrapping_sub(at) as usize) {
                Some(plane) => {
                    list.extend(1u32.to_be_bytes());
                    list.extend((plane.len() as u32 + 4).to_be_bytes());
                    list.extend(8u32.to_be_bytes());
                    list.extend(plane);
                }
                None => list.extend([0; 4]),
            }
        }
        let head = [3u32.to_be_bytes(), (list.len() as u32).to_be_bytes()].concat();
        [head, list].concat()
    }

    fn padded(mut bytes: Vec<u8>) -> Vec<u8> {
        let length = (bytes.len() as u32).to_be_bytes().to_vec();
        bytes.resize(bytes.len().next_multiple_of(4), 0);
        [length, bytes].concat()
    }

    fn section(key: &[u8; 4], body: Vec<u8>) -> Vec<u8> {
        [b"8BIM".to_vec(), key.to_vec(), padded(body)].concat()
    }

    fn tip_entry(name: &str, rest: Vec<u8>) -> Vec<u8> {
        padded([vec![name.len() as u8], name.into(), rest].concat())
    }

    const TIP: &str = "12345678-1234-1234-1234-123456789abc";

    /// A tall tip with paint at the top left, a paper with one dark half, and `presets`.
    fn file(presets: Vec<V>) -> Vec<u8> {
        let tip: Vec<u8> = (0..8 * 16)
            .map(|i| if i < 64 && i % 8 < 4 { 255 } else { 0 })
            .collect();
        let list = planes_list(56, 55, &[pixels(8, 16, &tip, true)]);
        let tip = tip_entry(TIP, [vec![0, 1, 0, 0], list].concat());
        let half: Vec<u8> = (0..32 * 32)
            .map(|i| if i % 32 < 16 { 200 } else { 0 })
            .collect();
        let half = pixels(32, 32, &half, false);
        let paper = [
            [1u32, 3].map(u32::to_be_bytes).concat(),
            vec![0, 32, 0, 32],
            unicode("Half"),
            b"\x05paper".to_vec(),
            planes_list(24, 0, &[half.clone(), half.clone(), half]),
        ];
        let settings = described("null", &[("Brsh", L(presets))]);
        [
            vec![0, 6, 0, 2],
            section(b"samp", tip),
            section(b"patt", padded(paper.concat())),
            section(b"desc", [vec![0, 0, 0, 16], settings].concat()),
        ]
        .concat()
    }

    fn dynamics(control: i32, jitter: f64, least: f64) -> V {
        O(
            "brVr",
            vec![
                ("bVTy", I(control)),
                ("jitter", N(jitter)),
                ("Mnm ", N(least)),
            ],
        )
    }

    fn presets() -> Vec<V> {
        let sampled = O(
            "sampledBrush",
            vec![
                ("Dmtr", N(48.0)),
                ("Angl", N(90.0)),
                ("Rndn", N(50.0)),
                ("Spcn", N(12.0)),
                ("Intr", B(true)),
                ("flipX", B(true)),
                ("sampledData", T(TIP)),
            ],
        );
        let computed = O(
            "computedBrush",
            vec![("Dmtr", N(100.0)), ("Hrdn", N(0.0)), ("Spcn", N(25.0))],
        );
        vec![
            O(
                "brushPreset",
                vec![
                    ("Nm  ", T("$$$/Brushes/x=Grass \u{1f33f}")),
                    ("Brsh", sampled),
                    ("useTipDynamics", B(true)),
                    ("szVr", dynamics(2, 30.0, 0.0)),
                    ("minimumDiameter", N(20.0)),
                    ("angleDynamics", dynamics(6, 10.0, 0.0)),
                    ("flipY", B(true)),
                    ("useScatter", B(true)),
                    ("Cnt ", N(3.0)),
                    ("scatterDynamics", dynamics(0, 100.0, 0.0)),
                    ("usePaintDynamics", B(true)),
                    ("prVr", dynamics(2, 0.0, 40.0)),
                    ("useTexture", B(true)),
                    ("textureScale", N(200.0)),
                    ("textureDepth", N(70.0)),
                    ("Txtr", O("Ptrn", vec![("Idnt", T("paper"))])),
                    (
                        "toolOptions",
                        O("PbTl", vec![("Opct", I(80)), ("flow", I(60))]),
                    ),
                ],
            ),
            O(
                "brushPreset",
                vec![
                    ("Nm  ", T("Soft")),
                    ("Brsh", computed),
                    ("dualBrush", O("dualBrush", vec![("useDualBrush", B(true))])),
                ],
            ),
        ]
    }

    fn close(a: f32, b: f32) {
        assert!((a - b).abs() < 1e-4, "{a} is not {b}");
    }

    #[test]
    fn settings_tips_and_papers_come_along() {
        let found = read_brushes(&file(presets())).unwrap();
        assert_eq!((found.simplified, found.unreadable), (1, 0));
        let [grass, soft] = &found.brushes[..] else {
            panic!("{found:?}")
        };
        assert_eq!(grass.name, "Grass \u{1f33f}");
        close(grass.size, 48.0);
        close(grass.angle, -std::f32::consts::FRAC_PI_2);
        close(grass.roundness, 0.5);
        close(grass.spacing, 0.12);
        assert_eq!((grass.min_size, grass.min_flow), (0.2, 0.4));
        assert_eq!((grass.size_jitter, grass.angle_jitter), (0.3, 0.2));
        assert_eq!((grass.follow, grass.count), (Follow::Stroke, 3));
        assert_eq!((grass.flip_x, grass.flip_y), (false, true));
        assert_eq!((grass.scatter, grass.opacity, grass.flow), (0.5, 0.8, 0.6));
        // Mirrored, so the paint is at the top right, in the middle of a square.
        let tip = grass.tip.as_ref().unwrap();
        let at = |x: usize, y: usize| tip.levels()[0][y * 16 + x];
        assert_eq!((tip.side(), at(9, 2), at(5, 2), at(9, 12)), (16, 255, 0, 0));
        let paper = grass.grain_image.as_ref().unwrap();
        assert_eq!(
            (paper.side(), grass.grain_scale, grass.grain),
            (32, 64.0, 0.7)
        );
        assert!(paper.levels()[0][3] > 190 && paper.levels()[0][30] == 0);
        assert!(soft.tip.is_none() && soft.hardness == 0.0 && soft.size > 100.0);
        assert_eq!((soft.min_size, soft.follow), (1.0, Follow::Nothing));
    }

    #[test]
    fn second_brushes_and_wet_edges_come_along() {
        let dual = |mode, tip: V| {
            let settings = vec![
                ("useDualBrush", B(true)),
                ("Flip", B(true)),
                ("Brsh", tip),
                ("BlnM", T(mode)),
                ("useScatter", B(true)),
                ("Spcn", N(60.0)),
                ("Cnt ", N(4.0)),
                ("scatterDynamics", dynamics(0, 120.0, 0.0)),
                ("countDynamics", dynamics(0, 25.0, 0.0)),
            ];
            let tip = O("computedBrush", vec![("Dmtr", N(40.0)), ("Hrdn", N(100.0))]);
            O(
                "brushPreset",
                vec![
                    ("Brsh", tip),
                    ("Wtdg", B(true)),
                    ("dualBrush", O("dualBrush", settings)),
                ],
            )
        };
        let sampled = |name| {
            let settings = vec![
                ("Dmtr", N(20.0)),
                ("Spcn", N(10.0)),
                ("sampledData", T(name)),
            ];
            O("sampledBrush", settings)
        };
        let mixer = O(
            "brushPreset",
            vec![
                ("Brsh", O("computedBrush", vec![("Dmtr", N(40.0))])),
                (
                    "toolOptions",
                    O(
                        "MixB",
                        vec![("wetness", I(80)), ("mix", I(50)), ("dryness", I(50))],
                    ),
                ),
            ],
        );
        let presets = vec![
            dual("Ovrl", sampled(TIP)),
            dual("hardMix", sampled("not there")),
            mixer,
        ];
        let found = read_brushes(&file(presets)).unwrap();
        assert_eq!((found.brushes.len(), found.simplified), (3, 2));
        let second = |index: usize| found.brushes[index].second.as_ref().unwrap();
        assert!(second(0).tip.is_some() && second(1).tip.is_none());
        let modes = [second(0).mode, second(1).mode];
        assert_eq!(modes, [DualMode::Overlay, DualMode::Burn]);
        close(second(0).size, 0.5);
        close(second(0).spacing, 0.6);
        close(second(0).scatter, 0.6);
        assert_eq!((second(0).count, second(0).count_jitter), (4, 0.25));
        assert!(second(0).flip_x && found.brushes[0].wet_edges > 0.5);
        let mixer = &found.brushes[2];
        close(mixer.mixing, 0.52);
        close(mixer.drying, 0.3);
        assert_eq!((mixer.wet_edges, &mixer.second), (0.0, &None));
    }

    #[test]
    fn tips_are_worth_having_without_their_settings() {
        let mut bytes = file(presets());
        let at = bytes.windows(4).position(|w| w == b"UntF").unwrap();
        bytes[at] = b'?';
        let found = read_brushes(&bytes).unwrap();
        assert_eq!(found.brushes.len(), 1);
        assert_eq!(found.brushes[0].size, 16.0);
        assert!(found.brushes[0].tip.is_some());
        // The older way to store tips.
        let tip = tip_entry(
            TIP,
            [vec![0; 10], pixels(2, 2, &[1, 2, 3, 255], false)].concat(),
        );
        let bytes = [vec![0, 6, 0, 1], section(b"samp", tip)].concat();
        assert_eq!(read_brushes(&bytes).unwrap().brushes[0].size, 2.0);
    }

    #[test]
    fn very_old_files_work_too() {
        let computed = [
            vec![0, 0, 0, 0, 0, 30],
            [50u16, 40, 45, 100]
                .iter()
                .flat_map(|v| v.to_be_bytes())
                .collect(),
        ]
        .concat();
        let sampled = |name: Vec<u8>| {
            [
                vec![0, 0, 0, 0, 0, 10],
                name,
                vec![1; 9],
                pixels(3, 2, &[0, 9, 0, 255, 0, 0], true),
            ]
            .concat()
        };
        for (version, name) in [(1, Vec::new()), (2, unicode("Dots"))] {
            let mut bytes = vec![0, version, 0, 3];
            for (kind, body) in [
                (1, computed.clone()),
                (9, vec![1, 2, 3]),
                (2, sampled(name)),
            ] {
                bytes.extend([0, kind]);
                bytes.extend((body.len() as u32).to_be_bytes());
                bytes.extend(body);
            }
            let found = read_brushes(&bytes).unwrap();
            assert_eq!((found.brushes.len(), found.unreadable), (2, 1));
            let [round, dots] = &found.brushes[..] else {
                panic!()
            };
            assert_eq!(
                (round.size, round.roundness, round.spacing),
                (50.0, 0.4, 0.3)
            );
            assert_eq!((dots.size, dots.spacing), (3.0, 0.1));
            assert_eq!(dots.name == "Dots", version == 2);
        }
    }

    #[test]
    fn damaged_files_are_errors_or_partly_read() {
        let bytes = file(presets());
        for end in (0..bytes.len()).step_by(7) {
            let _ = read_brushes(&bytes[..end]);
        }
        let mut damaged = bytes.clone();
        for at in 0..bytes.len() {
            for value in [0, 0x7f, 0xff] {
                damaged[at] = value;
                let _ = read_brushes(&damaged);
            }
            damaged[at] = bytes[at];
        }
        // Settings in settings in settings.
        let mut deep = vec![0, 6, 0, 2];
        let nested = [unicode(""), id("null"), vec![0, 0, 0, 1], id("Brsh")].concat();
        let body = [nested, b"Objc".to_vec()].concat().repeat(50_000);
        deep.extend(section(b"desc", [vec![0, 0, 0, 16], body].concat()));
        assert!(read_brushes(&deep).is_err());
        assert_eq!(read_brushes(b"\0\x03..").unwrap_err(), Error::WrongKind);
    }

    /// `ABR=file.abr cargo test -p switch-io real_photoshop -- --ignored --nocapture`
    #[test]
    #[ignore = "needs a real file"]
    fn real_photoshop_files_are_read() {
        let path = std::env::var_os("ABR").expect("ABR names the file");
        let found = read_brushes(&std::fs::read(path).unwrap()).unwrap();
        println!(
            "{} simpler, {} unreadable",
            found.simplified, found.unreadable
        );
        for brush in &found.brushes {
            println!("{brush:?}");
        }
    }
}
