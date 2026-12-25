//! A single font of a file.

use core_engine::FontRef;
use kurbo::BezPath;
use serde::{Deserialize, Serialize};
use skrifa::instance::{Location, LocationRef, Size};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::raw::FileRef;
use skrifa::string::StringId;
use skrifa::{GlyphId, MetadataProvider, Tag};
use std::sync::Arc;

pub type Bytes = Arc<dyn AsRef<[u8]> + Send + Sync>;

const WEIGHT: Tag = Tag::new(b"wght");
/// In fonts that can have any weight.
pub(crate) const REGULAR: f32 = 400.0;
pub(crate) const BOLD: f32 = 700.0;
/// Fonts in one file. The largest collections have about 40.
const MOST_FACES: u32 = 64;

/// What there is to know about a font without reading it again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FaceInfo {
    /// The fonts of a family are its bold and italic ones, at most four. Others, like light
    /// ones, are a family of their own.
    pub family: String,
    pub style: String,
    pub bold: bool,
    pub italic: bool,
    /// It can be as bold as one likes, and is regular until it has to be bold.
    pub any_weight: bool,
    /// Of the whole file.
    pub hash: u64,
    /// In the file.
    pub index: u32,
}

impl FaceInfo {
    pub fn font_ref(&self) -> FontRef {
        FontRef {
            family: self.family.clone(),
            style: self.style.clone(),
            hash: self.hash,
            index: self.index,
        }
    }

    pub fn is(&self, font: &FontRef) -> bool {
        (self.hash, self.index) == (font.hash, font.index)
    }
}

pub struct Face {
    pub info: FaceInfo,
    data: Bytes,
    index: u32,
    pub(crate) shaper: harfrust::Font,
    pub(crate) units: f32,
    /// In font sizes, down from the top of a line to the letters' feet, and how high it is.
    pub(crate) ascent: f32,
    pub(crate) height: f32,
}

/// The same for the same file, on every device.
pub fn font_hash(data: &[u8]) -> u64 {
    // FNV-1a.
    let start = 0xcbf2_9ce4_8422_2325u64;
    data.iter().fold(start, |hash, byte| {
        (hash ^ *byte as u64).wrapping_mul(0x100_0000_01b3)
    })
}

impl Face {
    /// All fonts in a file, or why there are none.
    pub fn read(data: Bytes) -> Result<Vec<Self>, String> {
        let bytes: &[u8] = (*data).as_ref();
        let count = match FileRef::new(bytes) {
            Ok(FileRef::Font(_)) => 1,
            Ok(FileRef::Collection(all)) => all.len().min(MOST_FACES),
            Err(_) => return Err("it is not a font, or it is damaged".into()),
        };
        let hash = font_hash(bytes);
        let mut faces = Vec::new();
        let mut problem = None;
        for index in 0..count {
            match Self::new(data.clone(), index, hash) {
                Ok(face) => faces.push(face),
                Err(e) => problem = Some(e),
            }
        }
        if faces.is_empty() {
            return Err(problem.unwrap_or("there is no font in it").into());
        }
        Ok(faces)
    }

    pub fn new(data: Bytes, index: u32, hash: u64) -> Result<Self, &'static str> {
        const DAMAGED: &str = "it is damaged";
        let font = skrifa::FontRef::from_index((*data).as_ref(), index).map_err(|_| DAMAGED)?;
        if font.outline_glyphs().format().is_none() {
            return Err("it has pictures instead of letters");
        }
        let metrics = font.metrics(Size::unscaled(), LocationRef::default());
        let units = metrics.units_per_em as f32;
        if !(16.0..=16384.0).contains(&units) || metrics.glyph_count < 2 {
            return Err(DAMAGED);
        }
        if !font.charmap().has_map() {
            return Err("it does not say which letters it has");
        }
        let shaper = harfrust::Font::new(harfrust::font::Blob::from(data.clone()), index);
        let shaper = shaper.ok_or(DAMAGED)?;
        let name = |id| {
            let name = font.localized_strings(id).english_or_first()?;
            let name: String = name.chars().filter(|c| !c.is_control()).take(80).collect();
            let name = name.trim();
            (!name.is_empty()).then(|| name.to_owned())
        };
        let attributes = font.attributes();
        let any_weight = font.axes().get_by_tag(WEIGHT);
        let any_weight =
            any_weight.is_some_and(|axis| axis.min_value() <= REGULAR && axis.max_value() >= 600.0);
        let bold = attributes.weight.value() >= 600.0 && !any_weight;
        let italic = attributes.style != skrifa::attribute::Style::Normal;
        let style = name(StringId::SUBFAMILY_NAME).filter(|_| !any_weight);
        let style = style.unwrap_or_else(|| if italic { "Italic" } else { "Regular" }.into());
        let family = name(StringId::FAMILY_NAME).or_else(|| name(StringId::FULL_NAME));
        // The first one can name the weight that it happens to have at first.
        let whole = name(StringId::TYPOGRAPHIC_FAMILY_NAME).filter(|_| any_weight);
        let family = whole.or(family);
        let family = family.unwrap_or_else(|| "Font without a name".into());
        // Some fonts have nonsense there.
        let ascent = (metrics.ascent / units).clamp(0.2, 4.0);
        let below = (-metrics.descent / units).clamp(0.0, 4.0);
        let gap = (metrics.leading / units).clamp(0.0, 1.0);
        let [ascent, below, gap] = [ascent, below, gap].map(|v| if v.is_nan() { 0.5 } else { v });
        Ok(Self {
            info: FaceInfo {
                family,
                style,
                bold,
                italic,
                any_weight,
                hash,
                index,
            },
            index,
            shaper,
            units,
            ascent: ascent + gap * 0.5,
            height: ascent + below + gap,
            data,
        })
    }

    pub fn data(&self) -> &Bytes {
        &self.data
    }

    fn font(&self) -> skrifa::FontRef<'_> {
        skrifa::FontRef::from_index((*self.data).as_ref(), self.index).expect("read before")
    }

    /// Which of these characters it has.
    pub(crate) fn has(&self, characters: &[char]) -> Vec<bool> {
        let map = self.font().charmap();
        let has = |c: &char| map.map(*c).is_some_and(|glyph| glyph.to_u32() != 0);
        characters.iter().map(has).collect()
    }

    pub(crate) fn has_shape(&self, c: char) -> bool {
        let glyph = self.font().charmap().map(c);
        glyph.is_some_and(|glyph| !self.outline(glyph.to_u32(), None).elements().is_empty())
    }

    /// For shaping.
    pub(crate) fn weighing(&self, weight: f32) -> harfrust::Font {
        let builder = self.shaper.instance_builder();
        builder.variations([(WEIGHT, weight)]).build()
    }

    /// The shape of a glyph in font sizes, with y down. Empty if it has none.
    pub(crate) fn outline(&self, glyph: u32, weight: Option<f32>) -> BezPath {
        let font = self.font();
        let mut pen = Pen {
            path: BezPath::new(),
            scale: 1.0 / self.units as f64,
        };
        let location = weight.map_or_else(Location::default, |weight| {
            font.axes().location([(WEIGHT, weight)])
        });
        if let Some(outline) = font.outline_glyphs().get(GlyphId::new(glyph)) {
            let settings = DrawSettings::unhinted(Size::unscaled(), &location);
            if outline.draw(settings, &mut pen).is_err() || !pen.path.is_finite() {
                return BezPath::new();
            }
        }
        pen.path
    }
}

struct Pen {
    path: BezPath,
    scale: f64,
}

impl Pen {
    fn at(&self, x: f32, y: f32) -> kurbo::Point {
        kurbo::Point::new(x as f64 * self.scale, -y as f64 * self.scale)
    }

    /// Whether there is a line to go on with.
    fn is_open(&self) -> bool {
        let last = self.path.elements().last();
        !matches!(last, None | Some(kurbo::PathEl::ClosePath))
    }
}

impl OutlinePen for Pen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.path.move_to(self.at(x, y));
    }

    fn line_to(&mut self, x: f32, y: f32) {
        if self.is_open() {
            self.path.line_to(self.at(x, y));
        }
    }

    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        if self.is_open() {
            self.path.quad_to(self.at(cx, cy), self.at(x, y));
        }
    }

    fn curve_to(&mut self, ax: f32, ay: f32, bx: f32, by: f32, x: f32, y: f32) {
        if self.is_open() {
            let (a, b) = (self.at(ax, ay), self.at(bx, by));
            self.path.curve_to(a, b, self.at(x, y));
        }
    }

    fn close(&mut self) {
        if self.is_open() {
            self.path.close_path();
        }
    }
}
