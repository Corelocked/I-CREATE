//! Brushes from Procreate: single ones (`.brush`) and sets of them (`.brushset`).
//!
//! There is no official description. This follows from files that people offer. Both kinds are
//! zip archives. Each brush has its settings in `Brush.archive`, next to `Shape.png` for the
//! tip and `Grain.png` for the paper, in both of which white paints. Pictures that come with
//! Procreate are only named, not included. A set has a folder for each brush, and a list of
//! them in `brushset.plist`.

use crate::bplist::{Archive, Object};
use crate::{Error, Found, MAX_BRUSHES};
use brush_engine::{Brush, DualMode, Follow, Second, TipImage};
use std::io::{Cursor, Read};
use std::sync::Arc;
use zip::ZipArchive;

const SETTINGS: &str = "Brush.archive";
const LIST: &str = "brushset.plist";
const MAX_SETTINGS_BYTES: u64 = 4 << 20;
const MAX_PICTURE_FILE_BYTES: u64 = 64 << 20;
/// There are no pixels in the files. This makes most brushes about as large as they look there.
const FULL_SIZE: f32 = 256.0;

type Zip<'a> = ZipArchive<Cursor<&'a [u8]>>;

/// `name` is that of the file, for brushes that have none.
pub fn read_brushes(file: &[u8], name: &str) -> Result<Found, Error> {
    let mut zip = ZipArchive::new(Cursor::new(file)).map_err(|_| Error::WrongKind)?;
    let folders = folders(&mut zip)?;
    if folders.is_empty() {
        return Err(Error::WrongKind);
    }
    let mut found = Found::default();
    for folder in folders.iter().take(MAX_BRUSHES) {
        match brush(&mut zip, folder, name) {
            Ok((brush, simpler)) => {
                found.add(brush)?;
                found.simplified += simpler as usize;
            }
            Err(Error::TooLarge) => return Err(Error::TooLarge),
            Err(_) => found.unreadable += 1,
        }
    }
    if found.brushes.is_empty() {
        return Err(Error::Unreadable);
    }
    Ok(found)
}

/// Those with a brush, in order, each with the slash at its end.
fn folders(zip: &mut Zip<'_>) -> Result<Vec<String>, Error> {
    let names: Vec<String> = zip
        .file_names()
        .filter_map(|name| Some(name.ok()?.into_owned()))
        .collect();
    let mut folders: Vec<String> = names
        .iter()
        .filter_map(|name| name.strip_suffix(SETTINGS))
        .filter(|folder| folder.is_empty() || folder.ends_with('/'))
        // Copies for going back, second brushes, and leftovers of the Mac.
        .filter(|folder| {
            let mut parts = folder.split('/');
            !parts.any(|part| matches!(part, "Reset" | "Sub01" | "__MACOSX"))
        })
        .map(str::to_owned)
        .collect();
    folders.sort_unstable();
    folders.dedup();
    let list = names.iter().find(|name| {
        let folder = name.strip_suffix(LIST);
        folder.is_some_and(|f| (f.is_empty() || f.ends_with('/')) && !f.starts_with("__MACOSX"))
    });
    if let Some(list) = list {
        let list = entry(zip, list, MAX_SETTINGS_BYTES)?;
        // It is XML with the names of the folders.
        let list = String::from_utf8_lossy(&list);
        let place = |folder: &String| {
            let name = folder.trim_end_matches('/').rsplit('/').next();
            let name = name.filter(|name| !name.is_empty())?;
            list.find(&format!(">{name}<"))
        };
        folders.sort_by_key(|folder| place(folder).unwrap_or(usize::MAX));
    }
    Ok(folders)
}

fn entry(zip: &mut Zip<'_>, name: &str, limit: u64) -> Result<Vec<u8>, Error> {
    let file = zip.by_name(name).map_err(|_| Error::Unreadable)?;
    let mut bytes = Vec::new();
    // One more, to notice what is too long.
    let mut file = file.take(limit + 1);
    file.read_to_end(&mut bytes)
        .map_err(|_| Error::Unreadable)?;
    if bytes.len() as u64 > limit {
        return Err(Error::TooLarge);
    }
    Ok(bytes)
}

struct Settings(Archive);

impl Settings {
    fn number(&self, name: &str) -> Option<f32> {
        match self.0.get(name)? {
            Object::Number(number) if number.is_finite() => Some(*number as f32),
            Object::Flag(flag) => Some(*flag as u32 as f32),
            _ => None,
        }
    }

    /// 0 if it is not there.
    fn amount(&self, name: &str) -> f32 {
        self.number(name).unwrap_or(0.0)
    }

    fn flag(&self, name: &str) -> bool {
        self.amount(name) != 0.0
    }

    fn text(&self, name: &str) -> Option<&str> {
        match self.0.get(name)? {
            Object::Text(text) => Some(text.trim()).filter(|text| !text.is_empty()),
            _ => None,
        }
    }

    /// The exponent that is closest to one of its curves for the pressure.
    fn gamma(&self, name: &str) -> f32 {
        let points = self.0.texts(name, "points");
        let mut points: Vec<[f32; 2]> = points
            .iter()
            .filter_map(|point| {
                let (x, y) = point.trim_matches(['{', '}', ' ']).split_once(',')?;
                Some([x.trim().parse().ok()?, y.trim().parse().ok()?])
            })
            .filter(|point: &[f32; 2]| point.iter().all(|v| (0.0..=1.0).contains(v)))
            .collect();
        points.sort_by(|a, b| a[0].total_cmp(&b[0]));
        let middle = points.windows(2).find(|w| w[0][0] <= 0.5 && w[1][0] >= 0.5);
        let Some([[x0, y0], [x1, y1]]) = middle.and_then(|w| w.as_array()) else {
            return 1.0;
        };
        let at = if x1 > x0 { (0.5 - x0) / (x1 - x0) } else { 0.0 };
        let y = (y0 + (y1 - y0) * at).clamp(0.03, 0.87);
        y.ln() / 0.5f32.ln()
    }
}

/// The one in `folder`, with the brush inside of it. Also returns whether it does things that
/// this app cannot.
fn brush(zip: &mut Zip<'_>, folder: &str, file_name: &str) -> Result<(Brush, bool), Error> {
    let (mut brush, mut simpler, s) = one_brush(zip, folder, file_name)?;
    let inner = format!("{folder}Sub01/");
    if zip.index_for_name(&format!("{inner}{SETTINGS}")).is_some() {
        match one_brush(zip, &inner, "") {
            Ok((second, more, _)) => {
                let (mode, same) = dual_mode(&s);
                // What only some brushes have is not there for the second one.
                let plain = second.missing_tip.is_none()
                    && second.grain == 0.0
                    && (second.min_size, second.min_flow) == (1.0, 1.0)
                    && (second.mixing, second.wet_edges) == (0.0, 0.0);
                simpler |= more || !same || !plain;
                brush.second = Some(as_second(second, mode, brush.size));
            }
            Err(Error::TooLarge) => return Err(Error::TooLarge),
            Err(_) => simpler = true,
        }
    }
    Ok((brush, simpler))
}

fn as_second(brush: Brush, mode: DualMode, size: f32) -> Second {
    Second {
        mode,
        tip: brush.tip,
        hardness: brush.hardness,
        size: brush.size / size,
        size_jitter: brush.size_jitter,
        spacing: brush.spacing,
        scatter: brush.scatter,
        count: brush.count,
        count_jitter: brush.count_jitter,
        roundness: brush.roundness,
        angle: brush.angle,
        angle_jitter: brush.angle_jitter,
        follow: brush.follow,
        flip_x: brush.flip_x,
        flip_y: brush.flip_y,
    }
}

/// How the two brushes are combined, and whether that is just the same here. They have the same
/// numbers as for layers.
fn dual_mode(s: &Settings) -> (DualMode, bool) {
    let number = s.number("dualBlendModeExtended");
    let number = number.or_else(|| s.number("dualBlendMode"));
    match number.map(|v| v as i32) {
        Some(1) => (DualMode::Multiply, true),
        Some(19) => (DualMode::Darken, true),
        Some(7) => (DualMode::Subtract, true),
        Some(11) => (DualMode::Overlay, true),
        Some(8) => (DualMode::Burn, true),
        Some(25) => (DualMode::Darken, false),
        Some(10 | 20) => (DualMode::Burn, false),
        Some(12 | 17) => (DualMode::Overlay, false),
        _ => (DualMode::Multiply, false),
    }
}

/// How much is picked up, how soon there is no more paint, and how dense the edges are.
fn wetness(s: &Settings) -> [f32; 3] {
    let share = |name: &str, usual: f32| s.number(name).unwrap_or(usual).clamp(0.0, 1.0);
    // Even diluted paint hardly moves what is there unless it pulls.
    let mixing = share("dynamicsMix", 0.0) * (0.5 + 0.5 * share("dynamicsSmudgeAccumulation", 0.5));
    let drying = 0.5 * mixing * (1.0 - share("dynamicsLoad", 1.0));
    // Burnt edges are darker instead of denser, which looks alike.
    let burnt = 0.8 * share("burntEdgesAmount", 0.0);
    [mixing, drying, share("wetEdgesAmount", 0.0).max(burnt)]
}

fn one_brush(
    zip: &mut Zip<'_>,
    folder: &str,
    file_name: &str,
) -> Result<(Brush, bool, Settings), Error> {
    let settings = entry(zip, &format!("{folder}{SETTINGS}"), MAX_SETTINGS_BYTES)?;
    let s = Settings(Archive::read(&settings)?);
    let share = |name: &str| s.amount(name).clamp(0.0, 1.0);

    let old_spacing = s.amount("plotSpacingVersion") != 1.0;
    let wider = if old_spacing { 1.0 } else { 1.414 };
    let largest = s.number("maxSize").filter(|v| *v > 0.0).unwrap_or(1.0);
    let chosen = s.number("paintSize").unwrap_or(0.5).clamp(0.02, 1.0);
    let to_flow = share("dynamicsPressureOpacity").max(share("dynamicsPressureOpacityTransfer"));
    let to_size = share("dynamicsPressureSize");
    let curve = if to_size > 0.0 || to_flow == 0.0 {
        "dynamicsPressureSizeCurve"
    } else {
        "dynamicsPressureOpacityCurve"
    };
    let flow = s.number("dynamicsGlazedFlow");
    let flow = flow.or_else(|| s.number("dynamicsGlazeFlow"));
    // They do nothing on their own.
    let tapers = s.amount("pencilTaperSize") > 0.0 || s.amount("pencilTaperOpacity") > 0.0;
    let taper = |name: &str| if tapers { 6.0 * share(name) } else { 0.0 };
    let jitter = |of: &str| {
        share(&format!("dynamicsJitterStroke{of}")).max(share(&format!("dynamicsJitter{of}")))
    };
    let smooth = share("plotSmoothing").max(share("plotMovingAverageStabilization"));
    let [mixing, drying, wet_edges] = wetness(&s);
    let mut brush = Brush {
        mixing,
        drying,
        wet_edges,
        name: s.text("name").unwrap_or(file_name).to_owned(),
        size: (largest * chosen * FULL_SIZE).max(3.0),
        spacing: (s.amount("plotSpacing") * wider).max(0.02),
        min_size: 1.0 - to_size,
        min_flow: 1.0 - to_flow,
        pressure_gamma: s.gamma(curve),
        flow: flow.unwrap_or(1.0).max(0.02),
        opacity: s.number("maxOpacity").filter(|v| *v > 0.0).unwrap_or(1.0),
        angle: s.amount("shapeAngle"),
        angle_jitter: s.amount("shapeScatter"),
        follow: if s.flag("shapeAzimuth") {
            Follow::Pen
        } else if s.amount("shapeRotation") > 0.5 {
            Follow::Stroke
        } else {
            Follow::Nothing
        },
        roundness: s.number("shapeRoundness").unwrap_or(1.0),
        count: (share("shapeCount") * 16.0).round() as u32,
        count_jitter: share("shapeCountJitter"),
        flip_x: s.flag("shapeFlipXJitter"),
        flip_y: s.flag("shapeFlipYJitter"),
        scatter: s
            .amount("plotJitter")
            .max(s.amount("plotJitterLongitudinal"))
            / 2.0,
        size_jitter: share("dynamicsJitterSize"),
        flow_jitter: share("dynamicsJitterOpacity"),
        speed_size: s.amount("dynamicsSpeedSize"),
        tilt_widening: 3.0 * share("dynamicsTiltSize"),
        hue_jitter: jitter("Hue"),
        saturation_jitter: jitter("Saturation"),
        value_jitter: jitter("Lightness").max(jitter("Darkness")),
        // Half of theirs is as slow as all of ours.
        stabilizer: smooth * 0.6,
        taper_start: taper("pencilTaperStartLength"),
        taper_end: taper("pencilTaperEndLength"),
        ..Brush::default()
    };

    let picture = |zip: &mut Zip<'_>, named: &str, usual: &str| {
        let bundled = s.text(named);
        // Some name a file of their own.
        let file = format!("{folder}{}", bundled.unwrap_or(usual));
        if zip.index_for_name(&file).is_none() {
            return Ok(bundled.map(|name| Picture::BuiltIn(name.to_owned())));
        }
        let bytes = entry(zip, &file, MAX_PICTURE_FILE_BYTES)?;
        crate::qr::brightness(&bytes).map(|picture| Some(Picture::Own(picture)))
    };
    match picture(zip, "bundledShapePath", "Shape.png")? {
        Some(Picture::Own((width, height, mut pixels))) => {
            if s.flag("shapeInverted") {
                pixels.iter_mut().for_each(|v| *v = 255 - *v);
            }
            let tip = TipImage::new(width as u32, height as u32, &pixels);
            brush.tip = Some(Arc::new(tip.ok_or(Error::Unreadable)?));
        }
        Some(Picture::BuiltIn(name)) => match round_tip(&name) {
            Some((hardness, roundness)) => {
                brush.hardness = hardness;
                brush.roundness *= roundness;
            }
            None => brush.missing_tip = Some(format!("procreate {name}")),
        },
        None => {}
    }

    let depth = s.number("grainDepth").unwrap_or(1.0);
    match picture(zip, "bundledGrainPath", "Grain.png")? {
        Some(Picture::Own((width, height, mut pixels))) => {
            let (brighter, steeper) = (s.amount("textureBrightness"), s.amount("textureContrast"));
            let inverted = s.flag("textureInverted");
            for v in &mut pixels {
                let from = if inverted { 255 - *v } else { *v } as f32 / 255.0;
                let to = (from - 0.5) * (1.0 + steeper) + 0.5 + brighter;
                *v = (to * 255.0) as u8;
            }
            if let Some(paper) = TipImage::tile(width as u32, height as u32, &pixels) {
                brush.grain_image = Some(Arc::new(paper));
                brush.grain = depth;
                let scale = s.number("textureScale").unwrap_or(1.0) / 1.414;
                brush.grain_scale = width.max(height) as f32 * scale;
                let fixed = s.number("textureApplication").unwrap_or(1.0) != 0.0;
                brush.grain_moves = !fixed && s.amount("textureMovement") < 0.5;
            }
        }
        // The plain paper is better than none.
        Some(Picture::BuiltIn(name)) if name != "Brush-Preset-Blank.png" => {
            brush.grain = depth * 0.6;
        }
        _ => {}
    }
    let simpler = s.amount("burntEdgesAmount") > 0.0 || s.amount("dynamicsWetnessJitter") > 0.0;
    Ok((brush, simpler, s))
}

enum Picture {
    /// Width, height and pixels.
    Own((usize, usize, Vec<u8>)),
    /// One that comes with Procreate, by its name.
    BuiltIn(String),
}

/// How hard and how round a picture is that a round tip can stand in for.
fn round_tip(name: &str) -> Option<(f32, f32)> {
    let name = name.strip_prefix("Brush-Preset-")?.split('.').next()?;
    Some(match name {
        "Hard" => (0.95, 1.0),
        "Medium-Hard" => (0.75, 1.0),
        "Medium" => (0.5, 1.0),
        "Soft" => (0.0, 1.0),
        "Oval" => (0.9, 0.5),
        "Slim-Oval" => (0.9, 0.25),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::ZipWriter;
    use zip::write::SimpleFileOptions;

    enum V {
        F(f64),
        B(bool),
        T(&'static str),
        Curve([&'static str; 3]),
    }
    use V::{B, Curve, F, T};

    /// An archived object with these properties, in the binary form.
    fn archived(properties: &[(&str, V)]) -> Vec<u8> {
        let mut objects: Vec<Vec<u8>> = Vec::new();
        let text = |text: &str| {
            let units: Vec<u16> = text.encode_utf16().collect();
            let mut out = vec![0x6f, 0x11];
            out.extend((units.len() as u16).to_be_bytes());
            units.iter().for_each(|u| out.extend(u.to_be_bytes()));
            out
        };
        let uid = |i: usize| vec![0x81, (i >> 8) as u8, i as u8];
        let number = |i: usize| (i as u16).to_be_bytes();
        let map = |entries: &[(usize, usize)]| {
            let mut out = vec![0xdf, 0x11];
            out.extend(number(entries.len()));
            entries.iter().for_each(|(key, _)| out.extend(number(*key)));
            entries
                .iter()
                .for_each(|(_, value)| out.extend(number(*value)));
            out
        };
        let array = |items: &[usize]| {
            let mut out = vec![0xaf, 0x11];
            out.extend(number(items.len()));
            items.iter().for_each(|item| out.extend(number(*item)));
            out
        };
        // The archived ones start with the empty one, then the root.
        let mut list = vec![0, 1];
        objects.push(text("$null"));
        objects.push(Vec::new());
        let push = |objects: &mut Vec<Vec<u8>>, object| {
            objects.push(object);
            objects.len() - 1
        };
        let mut entries = Vec::new();
        for (name, value) in properties {
            let value = match value {
                F(v) => [vec![0x23], v.to_be_bytes().to_vec()].concat(),
                B(v) => vec![8 + *v as u8],
                T(v) => {
                    list.push(push(&mut objects, text(v)));
                    uid(list.len() - 1)
                }
                Curve(points) => {
                    let points = points.map(|point| {
                        list.push(push(&mut objects, text(point)));
                        push(&mut objects, uid(list.len() - 1))
                    });
                    let points = push(&mut objects, array(&points));
                    let key = push(&mut objects, text("NS.objects"));
                    list.push(push(&mut objects, map(&[(key, points)])));
                    let points = push(&mut objects, uid(list.len() - 1));
                    let key = push(&mut objects, text("points"));
                    list.push(push(&mut objects, map(&[(key, points)])));
                    uid(list.len() - 1)
                }
            };
            let value = push(&mut objects, value);
            entries.push((push(&mut objects, text(name)), value));
        }
        objects[1] = map(&entries);
        let list = push(&mut objects, array(&list));
        let root = push(&mut objects, uid(1));
        let key = push(&mut objects, text("root"));
        let top = push(&mut objects, map(&[(key, root)]));
        let keys = ["$objects", "$top"].map(|key| push(&mut objects, text(key)));
        let all = push(&mut objects, map(&[(keys[0], list), (keys[1], top)]));

        let mut out = b"bplist00".to_vec();
        let mut table = Vec::new();
        for object in &objects {
            table.extend((out.len() as u32).to_be_bytes());
            out.extend(object);
        }
        let place = out.len();
        out.extend(table);
        out.extend([0, 0, 0, 0, 0, 0, 4, 2]);
        for v in [objects.len(), all, place] {
            out.extend((v as u64).to_be_bytes());
        }
        out
    }

    fn png(side: u32, pixel: impl Fn(u32, u32) -> u8) -> Vec<u8> {
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, side, side);
        encoder.set_color(png::ColorType::Grayscale);
        let pixels: Vec<u8> = (0..side * side)
            .map(|i| pixel(i % side, i / side))
            .collect();
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&pixels).unwrap();
        writer.finish().unwrap();
        out
    }

    fn archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, bytes) in entries {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    fn chalk() -> Vec<u8> {
        archived(&[
            ("name", T("Chalk é ")),
            ("maxSize", F(0.5)),
            ("paintSize", F(0.5)),
            ("plotSpacing", F(0.1)),
            ("plotSpacingVersion", F(1.0)),
            ("dynamicsPressureSize", F(0.75)),
            (
                "dynamicsPressureSizeCurve",
                Curve(["{1.0, 1.0}", "{0.000000, 0.000000}", "{0.5, 0.25}"]),
            ),
            ("shapeInverted", B(true)),
            ("shapeRotation", F(1.0)),
            ("shapeCount", F(0.125)),
            ("textureScale", F(2.0)),
            ("textureApplication", F(1.0)),
            ("grainDepth", F(0.5)),
            ("plotSmoothing", F(0.5)),
        ])
    }

    #[test]
    fn a_brush_keeps_its_pictures_and_settings() {
        let shape = png(64, |x, _| if x < 16 { 0 } else { 255 });
        let grain = png(32, |_, y| if y < 16 { 255 } else { 0 });
        let file = archive(&[
            ("Shape.png", &shape),
            ("Brush.archive", &chalk()),
            ("__MACOSX/._Brush.archive", b"junk"),
            ("Reset/Brush.archive", b"junk"),
            ("Grain.png", &grain),
        ]);
        let found = read_brushes(&file, "file").unwrap();
        assert_eq!(
            (found.brushes.len(), found.simplified, found.unreadable),
            (1, 0, 0)
        );
        let brush = &found.brushes[0];
        assert_eq!((brush.name.as_str(), brush.size), ("Chalk é", 64.0));
        assert!((brush.spacing - 0.1414).abs() < 1e-4);
        assert!((brush.pressure_gamma - 2.0).abs() < 1e-3);
        assert_eq!((brush.min_size, brush.min_flow), (0.25, 1.0));
        assert_eq!((brush.follow, brush.count), (Follow::Stroke, 2));
        assert_eq!((brush.grain, brush.stabilizer), (0.5, 0.3));
        // Only the left quarter paints, and it is not cut out.
        let tip = &brush.tip.as_ref().unwrap().levels()[0];
        assert_eq!((tip.len(), tip[8], tip[40]), (64 * 64, 255, 0));
        assert!((brush.grain_scale - 45.25).abs() < 0.1 && !brush.grain_moves);
        assert_eq!(brush.grain_image.as_ref().unwrap().levels()[0][0], 255);
    }

    #[test]
    fn sets_keep_their_order_and_say_what_is_missing() {
        let named = |name, shape| {
            archived(&[
                ("name", T(name)),
                ("bundledShapePath", T(shape)),
                ("bundledGrainPath", T("Brush-Preset-Blank.png")),
            ])
        };
        let list = b"<plist><dict><key>brushes</key><array><string>B-2</string>\
            <string>A-1</string></array><key>name</key><string>Set</string></dict></plist>";
        let file = archive(&[
            ("A-1/Brush.archive", &named("Ink", "Brush-Preset-Ink.jpg")),
            ("A-1/Sub01/Brush.archive", b"second"),
            ("B-2/Brush.archive", &named("Soft", "Brush-Preset-Soft.png")),
            ("C-3/Brush.archive", b"damaged"),
            ("brushset.plist", list),
        ]);
        let found = read_brushes(&file, "file").unwrap();
        assert_eq!((found.simplified, found.unreadable), (1, 1));
        let [soft, ink] = &found.brushes[..] else {
            panic!("{found:?}")
        };
        assert_eq!((soft.name.as_str(), ink.name.as_str()), ("Soft", "Ink"));
        assert_eq!((soft.hardness, soft.grain), (0.0, 0.0));
        assert_eq!(soft.missing_tip, None);
        assert_eq!(
            ink.missing_tip.as_deref(),
            Some("procreate Brush-Preset-Ink.jpg")
        );
    }

    #[test]
    fn second_brushes_and_wet_paint_come_along() {
        let outer = |mode| {
            archived(&[
                ("name", T("Both")),
                ("paintSize", F(0.5)),
                ("dualBlendMode", F(mode)),
                ("dynamicsMix", F(0.8)),
                ("dynamicsLoad", F(0.5)),
                ("dynamicsSmudgeAccumulation", F(1.0)),
                ("wetEdgesAmount", F(0.4)),
                ("grainDepth", F(0.0)),
            ])
        };
        let inner = archived(&[
            ("paintSize", F(0.25)),
            ("plotSpacing", F(0.3)),
            ("plotJitter", F(1.0)),
            ("shapeCount", F(0.25)),
            ("grainDepth", F(0.0)),
        ]);
        let shape = png(32, |x, _| if x < 16 { 0 } else { 255 });
        let file = archive(&[
            ("A/Brush.archive", &outer(19.0)),
            ("A/Sub01/Brush.archive", &inner),
            ("A/Sub01/Shape.png", &shape),
            ("B/Brush.archive", &outer(3.0)),
            ("B/Sub01/Brush.archive", &inner),
        ]);
        let found = read_brushes(&file, "file").unwrap();
        // One mode is not known.
        assert_eq!((found.brushes.len(), found.simplified), (2, 1));
        let [a, b] = &found.brushes[..] else {
            panic!("{found:?}")
        };
        assert_eq!((a.mixing, a.wet_edges), (0.8, 0.4));
        assert!((a.drying - 0.2).abs() < 1e-5);
        let second = a.second.as_ref().unwrap();
        assert_eq!((second.mode, second.size), (DualMode::Darken, 0.5));
        assert_eq!(
            (second.spacing, second.scatter, second.count),
            (0.3, 0.5, 4)
        );
        assert!(second.tip.is_some());
        assert_eq!(b.second.as_ref().unwrap().mode, DualMode::Multiply);
    }

    #[test]
    fn damaged_and_other_files_are_refused() {
        assert_eq!(read_brushes(b"nonsense", "").unwrap_err(), Error::WrongKind);
        let other = archive(&[("brushes.json", b"{}")]);
        assert_eq!(read_brushes(&other, "").unwrap_err(), Error::WrongKind);
        let settings = chalk();
        for end in 0..settings.len() {
            let _ = Archive::read(&settings[..end]);
        }
        let mut damaged = settings.clone();
        for at in 0..settings.len() {
            for value in [0, 0x3f, 0xaf, 0xdf, 0xff] {
                damaged[at] = value;
                if let Ok(archive) = Archive::read(&damaged) {
                    Settings(archive).gamma("dynamicsPressureSizeCurve");
                }
            }
            damaged[at] = settings[at];
        }
    }

    /// `PROCREATE=file cargo test -p switch-io real_procreate -- --ignored --nocapture`
    #[test]
    #[ignore = "needs a real file"]
    fn real_procreate_files_are_read() {
        let path = std::env::var_os("PROCREATE").expect("PROCREATE names the file");
        let found = read_brushes(&std::fs::read(path).unwrap(), "file").unwrap();
        println!(
            "{} simpler, {} unreadable",
            found.simplified, found.unreadable
        );
        for brush in &found.brushes {
            println!("{brush:?}");
        }
    }
}
