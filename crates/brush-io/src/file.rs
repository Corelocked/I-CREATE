use crate::Error;
use crate::picture::{read_tip, write_tip};
use brush_engine::{Brush, DualMode, Follow, Second, TipImage};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{Cursor, Read, Write};
use std::sync::Arc;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

/// Goes up when older versions of the app could no longer read new files correctly.
const VERSION: u32 = 1;
const MAX_SETTINGS_BYTES: u64 = 16 << 20;
const MAX_TIP_BYTES: u64 = 4 << 20;
const MAX_BRUSHES: usize = 2000;
/// Bounds the memory a file can ask for: a tip takes up to 1.4 MB.
const MAX_TIPS: usize = 500;
const MAX_NAME_CHARS: usize = 100;

#[derive(Serialize, Deserialize)]
struct Contents {
    version: u32,
    brushes: Vec<FileBrush>,
}

#[derive(Deserialize)]
struct FileVersion {
    version: u32,
}

/// Settings missing from a file, because it is older than they are, are those of a plain pen.
#[derive(Serialize, Deserialize)]
#[serde(default)]
struct FileBrush {
    name: String,
    /// Which of the `tips`.
    #[serde(skip_serializing_if = "Option::is_none")]
    tip: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    missing_tip: Option<String>,
    /// The paper, also one of the `tips`.
    #[serde(skip_serializing_if = "Option::is_none")]
    paper: Option<usize>,
    size: f32,
    min_size: f32,
    pressure_gamma: f32,
    hardness: f32,
    flow: f32,
    min_flow: f32,
    opacity: f32,
    spacing: f32,
    grain: f32,
    grain_scale: f32,
    grain_moves: bool,
    tilt_widening: f32,
    roundness: f32,
    angle: f32,
    follow: FileFollow,
    angle_jitter: f32,
    size_jitter: f32,
    flow_jitter: f32,
    scatter: f32,
    count: u32,
    count_jitter: f32,
    flip_x: bool,
    flip_y: bool,
    speed_size: f32,
    hue_jitter: f32,
    saturation_jitter: f32,
    value_jitter: f32,
    stabilizer: f32,
    taper_start: f32,
    taper_end: f32,
    // Older versions of the app do not know these and leave them out. They are only there if
    // they are used, so that other brushes are saved as ever.
    #[serde(skip_serializing_if = "is_zero")]
    mixing: f32,
    #[serde(skip_serializing_if = "is_zero")]
    drying: f32,
    #[serde(skip_serializing_if = "is_zero")]
    wet_edges: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    second: Option<FileSecond>,
}

fn is_zero(v: &f32) -> bool {
    *v == 0.0
}

/// The brush inside of a brush.
#[derive(Serialize, Deserialize)]
#[serde(default)]
struct FileSecond {
    mode: FileMode,
    /// Which of the `tips`.
    #[serde(skip_serializing_if = "Option::is_none")]
    tip: Option<usize>,
    hardness: f32,
    size: f32,
    size_jitter: f32,
    spacing: f32,
    scatter: f32,
    count: u32,
    count_jitter: f32,
    roundness: f32,
    angle: f32,
    angle_jitter: f32,
    follow: FileFollow,
    flip_x: bool,
    flip_y: bool,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum FileMode {
    Darken,
    Subtract,
    Overlay,
    Burn,
    /// Also for those that later versions may have.
    #[serde(other)]
    Multiply,
}

const MODES: [(FileMode, DualMode); 5] = [
    (FileMode::Multiply, DualMode::Multiply),
    (FileMode::Darken, DualMode::Darken),
    (FileMode::Subtract, DualMode::Subtract),
    (FileMode::Overlay, DualMode::Overlay),
    (FileMode::Burn, DualMode::Burn),
];

impl Default for FileSecond {
    fn default() -> Self {
        Self::new(&Second::default(), None)
    }
}

impl FileSecond {
    fn new(second: &Second, tip: Option<usize>) -> Self {
        let mode = MODES.iter().find(|(_, mode)| *mode == second.mode);
        Self {
            mode: mode.map_or(FileMode::Multiply, |(mode, _)| *mode),
            tip,
            hardness: second.hardness,
            size: second.size,
            size_jitter: second.size_jitter,
            spacing: second.spacing,
            scatter: second.scatter,
            count: second.count,
            count_jitter: second.count_jitter,
            roundness: second.roundness,
            angle: second.angle,
            angle_jitter: second.angle_jitter,
            follow: second.follow.into(),
            flip_x: second.flip_x,
            flip_y: second.flip_y,
        }
    }

    fn into_second(self, tip: Option<Arc<TipImage>>) -> Second {
        let known = |mode: &FileMode| *mode as usize == self.mode as usize;
        let mode = MODES.iter().find(|(mode, _)| known(mode));
        Second {
            mode: mode.map_or(DualMode::Multiply, |(_, mode)| *mode),
            tip,
            hardness: self.hardness,
            size: self.size,
            size_jitter: self.size_jitter,
            spacing: self.spacing,
            scatter: self.scatter,
            count: self.count,
            count_jitter: self.count_jitter,
            roundness: self.roundness,
            angle: self.angle,
            angle_jitter: self.angle_jitter,
            follow: self.follow.into(),
            flip_x: self.flip_x,
            flip_y: self.flip_y,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum FileFollow {
    Nothing,
    Pen,
    Stroke,
}

impl From<Follow> for FileFollow {
    fn from(follow: Follow) -> Self {
        match follow {
            Follow::Nothing => Self::Nothing,
            Follow::Pen => Self::Pen,
            Follow::Stroke => Self::Stroke,
        }
    }
}

impl From<FileFollow> for Follow {
    fn from(follow: FileFollow) -> Self {
        match follow {
            FileFollow::Nothing => Self::Nothing,
            FileFollow::Pen => Self::Pen,
            FileFollow::Stroke => Self::Stroke,
        }
    }
}

impl Default for FileBrush {
    fn default() -> Self {
        Self::new(&Brush::default(), None, None, None)
    }
}

impl FileBrush {
    fn new(
        brush: &Brush,
        tip: Option<usize>,
        paper: Option<usize>,
        second_tip: Option<usize>,
    ) -> Self {
        Self {
            name: brush.name.clone(),
            tip,
            missing_tip: brush.missing_tip.clone(),
            paper,
            size: brush.size,
            min_size: brush.min_size,
            pressure_gamma: brush.pressure_gamma,
            hardness: brush.hardness,
            flow: brush.flow,
            min_flow: brush.min_flow,
            opacity: brush.opacity,
            spacing: brush.spacing,
            grain: brush.grain,
            grain_scale: brush.grain_scale,
            grain_moves: brush.grain_moves,
            tilt_widening: brush.tilt_widening,
            roundness: brush.roundness,
            angle: brush.angle,
            follow: brush.follow.into(),
            angle_jitter: brush.angle_jitter,
            size_jitter: brush.size_jitter,
            flow_jitter: brush.flow_jitter,
            scatter: brush.scatter,
            count: brush.count,
            count_jitter: brush.count_jitter,
            flip_x: brush.flip_x,
            flip_y: brush.flip_y,
            speed_size: brush.speed_size,
            hue_jitter: brush.hue_jitter,
            saturation_jitter: brush.saturation_jitter,
            value_jitter: brush.value_jitter,
            stabilizer: brush.stabilizer,
            taper_start: brush.taper_start,
            taper_end: brush.taper_end,
            mixing: brush.mixing,
            drying: brush.drying,
            wet_edges: brush.wet_edges,
            second: (brush.second.as_ref()).map(|second| FileSecond::new(second, second_tip)),
        }
    }

    fn into_brush(
        self,
        tip: Option<Arc<TipImage>>,
        paper: Option<Arc<TipImage>>,
        second_tip: Option<Arc<TipImage>>,
    ) -> Brush {
        let brush = Brush {
            name: self.name.chars().take(MAX_NAME_CHARS).collect(),
            tip,
            missing_tip: self.missing_tip,
            size: self.size,
            min_size: self.min_size,
            pressure_gamma: self.pressure_gamma,
            hardness: self.hardness,
            flow: self.flow,
            min_flow: self.min_flow,
            opacity: self.opacity,
            spacing: self.spacing,
            grain: self.grain,
            grain_image: paper,
            grain_scale: self.grain_scale,
            grain_moves: self.grain_moves,
            tilt_widening: self.tilt_widening,
            roundness: self.roundness,
            angle: self.angle,
            follow: self.follow.into(),
            angle_jitter: self.angle_jitter,
            size_jitter: self.size_jitter,
            flow_jitter: self.flow_jitter,
            scatter: self.scatter,
            count: self.count,
            count_jitter: self.count_jitter,
            flip_x: self.flip_x,
            flip_y: self.flip_y,
            speed_size: self.speed_size,
            hue_jitter: self.hue_jitter,
            saturation_jitter: self.saturation_jitter,
            value_jitter: self.value_jitter,
            stabilizer: self.stabilizer,
            taper_start: self.taper_start,
            taper_end: self.taper_end,
            mixing: self.mixing,
            drying: self.drying,
            wet_edges: self.wet_edges,
            second: self.second.map(|second| second.into_second(second_tip)),
        };
        brush.in_range()
    }
}

pub fn write_brushes<'a>(brushes: impl IntoIterator<Item = &'a Brush>) -> Result<Vec<u8>, Error> {
    // Brushes that share a tip in memory share it in the file.
    let mut tips: Vec<&Arc<TipImage>> = Vec::new();
    let mut file_brushes = Vec::new();
    for brush in brushes {
        let mut number = |image: &'a Option<Arc<TipImage>>| {
            let image = image.as_ref()?;
            let known = tips
                .iter()
                .position(|t| Arc::ptr_eq(t, image) || t == &image);
            Some(known.unwrap_or_else(|| {
                tips.push(image);
                tips.len() - 1
            }))
        };
        let (tip, paper) = (number(&brush.tip), number(&brush.grain_image));
        let second = brush.second.as_ref().and_then(|second| number(&second.tip));
        file_brushes.push(FileBrush::new(brush, tip, paper, second));
    }
    if file_brushes.len() > MAX_BRUSHES || tips.len() > MAX_TIPS {
        return Err(Error::TooLarge);
    }
    let contents = Contents {
        version: VERSION,
        brushes: file_brushes,
    };
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default();
    zip.start_file(
        "brushes.json",
        options.compression_method(CompressionMethod::Deflated),
    )?;
    zip.write_all(&serde_json::to_vec_pretty(&contents)?)?;
    for (i, tip) in tips.into_iter().enumerate() {
        // PNG is compressed already.
        zip.start_file(
            format!("tips/{i}.png"),
            options.compression_method(CompressionMethod::Stored),
        )?;
        zip.write_all(&write_tip(tip)?)?;
    }
    Ok(zip.finish()?.into_inner())
}

/// Whatever is in the file, the brushes returned are safe to draw with.
pub fn read_brushes(bytes: &[u8]) -> Result<Vec<Brush>, Error> {
    let mut zip = ZipArchive::new(Cursor::new(bytes))?;
    let mut entry = |name: &str, limit: u64| -> Result<Vec<u8>, Error> {
        let mut bytes = Vec::new();
        // One byte more, to notice what is too long.
        zip.by_name(name)?
            .take(limit + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| Error::Invalid(format!("{name}: {e}")))?;
        if bytes.len() as u64 > limit {
            return Err(Error::TooLarge);
        }
        Ok(bytes)
    };
    let settings = entry("brushes.json", MAX_SETTINGS_BYTES)?;
    // On its own first: the rest of a newer file may well not parse.
    let version: FileVersion = serde_json::from_slice(&settings)?;
    if version.version > VERSION {
        return Err(Error::TooNew);
    }
    let contents: Contents = serde_json::from_slice(&settings)?;
    if contents.brushes.len() > MAX_BRUSHES {
        return Err(Error::TooLarge);
    }
    let mut tips: HashMap<usize, Arc<TipImage>> = HashMap::new();
    let mut brushes = Vec::new();
    let mut image = |number: Option<usize>| -> Result<Option<Arc<TipImage>>, Error> {
        let Some(i) = number else { return Ok(None) };
        if let Some(tip) = tips.get(&i) {
            return Ok(Some(tip.clone()));
        }
        if tips.len() == MAX_TIPS {
            return Err(Error::TooLarge);
        }
        let tip = Arc::new(read_tip(&entry(&format!("tips/{i}.png"), MAX_TIP_BYTES)?)?);
        tips.insert(i, tip.clone());
        Ok(Some(tip))
    };
    for brush in contents.brushes {
        let (tip, paper) = (image(brush.tip)?, image(brush.paper)?);
        let second = image(brush.second.as_ref().and_then(|second| second.tip))?;
        brushes.push(brush.into_brush(tip, paper, second));
    }
    Ok(brushes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, bytes) in entries {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    fn read_settings(json: &str) -> Result<Vec<Brush>, Error> {
        read_brushes(&archive(&[("brushes.json", json.as_bytes())]))
    }

    #[test]
    fn brushes_survive_and_share_their_tips() {
        let mut brushes = Brush::presets();
        let mut copy = brushes[5].clone();
        copy.missing_tip = Some("elsewhere".into());
        copy.name = "Blätter 🍃".into();
        copy.tip = Some(Arc::new(TipImage::clone(copy.tip.as_ref().unwrap())));
        copy.grain_image = copy.tip.clone();
        copy.grain_scale = 300.0;
        (copy.grain_moves, copy.flip_x) = (true, true);
        (copy.speed_size, copy.hue_jitter) = (-0.5, 0.25);
        (copy.count_jitter, copy.value_jitter) = (0.5, 0.75);
        brushes.push(copy);
        let bytes = write_brushes(&brushes).unwrap();
        let read = read_brushes(&bytes).unwrap();
        assert_eq!(read, brushes);
        let tip = |i: usize| read[i].tip.as_ref().unwrap();
        assert!(Arc::ptr_eq(tip(5), tip(brushes.len() - 1)));
    }

    #[test]
    fn what_is_new_is_only_in_brushes_that_use_it() {
        let settings = |brush: &Brush| {
            let file = write_brushes([brush]).unwrap();
            let mut zip = ZipArchive::new(Cursor::new(file)).unwrap();
            let mut json = String::new();
            let mut entry = zip.by_name("brushes.json").unwrap();
            entry.read_to_string(&mut json).unwrap();
            json
        };
        let mut brush = Brush::default();
        let plain = settings(&brush);
        for key in ["mixing", "drying", "wet_edges", "second"] {
            assert!(!plain.contains(key), "{key}");
        }
        for mode in DualMode::ALL {
            brush.second = Some(Second {
                mode,
                tip: Brush::presets()[5].tip.clone(),
                follow: Follow::Stroke,
                flip_x: true,
                ..Second::default()
            });
            let json = settings(&brush);
            // Still the same version, as others can use the brush without it.
            assert!(json.contains("\"version\": 1"));
            let read = read_brushes(&write_brushes([&brush]).unwrap()).unwrap();
            assert_eq!(read[0], brush);
        }
    }

    #[test]
    fn damaged_second_brushes_are_brought_into_range() {
        let json = r#"{"version":1,"brushes":[{"mixing":7,"drying":-1,"wet_edges":2,
            "second":{"mode":"from later","size":1e30,"spacing":0,"count":99}}]}"#;
        let brush = read_settings(json).unwrap().remove(0);
        assert_eq!(
            (brush.mixing, brush.drying, brush.wet_edges),
            (1.0, 0.0, 1.0)
        );
        let second = brush.second.unwrap();
        assert_eq!((second.mode, second.size), (DualMode::Multiply, 5.0));
        assert_eq!((second.spacing, second.count), (0.01, Brush::MAX_COUNT));
        let no_tip = r#"{"version":1,"brushes":[{"second":{"tip":3}}]}"#;
        assert!(matches!(read_settings(no_tip), Err(Error::Invalid(_))));
    }

    #[test]
    fn missing_settings_are_those_of_a_plain_pen() {
        let read = read_settings(r#"{"version":1,"brushes":[{"name":"Old","later":1}]}"#);
        let expected = Brush {
            name: "Old".into(),
            ..Brush::default()
        };
        assert_eq!(read.unwrap(), [expected]);
    }

    #[test]
    fn extreme_settings_are_brought_into_range() {
        let json = r#"{"version":1,"brushes":[{"size":1e30,"spacing":-5,"count":4000000000,
            "roundness":0,"pressure_gamma":0,"angle":1e300,"flow":-1,"grain_scale":0,"speed_size":-9}]}"#;
        let brush = read_settings(json).unwrap().remove(0);
        assert_eq!((brush.size, brush.spacing), (Brush::MAX_SIZE, 0.01));
        assert_eq!((brush.count, brush.flow), (Brush::MAX_COUNT, 0.0));
        assert!(brush.roundness > 0.0 && brush.pressure_gamma > 0.0);
        assert!(brush.angle.abs() < 3.2);
        assert_eq!((brush.grain_scale, brush.speed_size), (16.0, -1.0));
    }

    #[test]
    fn bad_files_are_errors() {
        assert!(matches!(read_brushes(b"nonsense"), Err(Error::Invalid(_))));
        assert!(matches!(
            read_settings(r#"{"version":2,"brushes":"other"}"#),
            Err(Error::TooNew)
        ));
        let no_tip = r#"{"version":1,"brushes":[{"tip":3}]}"#;
        assert!(matches!(read_settings(no_tip), Err(Error::Invalid(_))));
        let json = br#"{"version":1,"brushes":[{"tip":0}]}"#;
        let bad_tip = archive(&[("brushes.json", json), ("tips/0.png", b"no picture")]);
        assert!(matches!(read_brushes(&bad_tip), Err(Error::Invalid(_))));
        let mut damaged = write_brushes(&Brush::presets()).unwrap();
        for at in (0..damaged.len()).step_by(97) {
            damaged[at] ^= 0x55;
            let _ = read_brushes(&damaged);
            damaged[at] ^= 0x55;
        }
    }
}
