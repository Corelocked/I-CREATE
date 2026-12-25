use super::records::Area;
use super::*;
use core_engine::{
    CanvasSize, Layer, LayerId, LayerKind, LayerStack, Spot, TILE_SIZE, TileCoord, TileId,
};
use flate2::Compression;
use flate2::write::ZlibEncoder;
use std::collections::BTreeMap;
use std::io::{Cursor, Write};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

static GO_ON: AtomicBool = AtomicBool::new(false);
const TILE_BYTES: usize = (TILE_SIZE * TILE_SIZE * 4) as usize;

type Tiles = BTreeMap<TileId, Vec<u8>>;

fn open(file: &[u8]) -> Result<Drawing<'static, Cursor<&[u8]>>, Problem> {
    let limits = Limits {
        side: 8192,
        stop: &GO_ON,
    };
    Drawing::open(Cursor::new(file), limits)
}

fn read(drawing: &mut Drawing<'_, Cursor<&[u8]>>) -> Result<Tiles, Problem> {
    let mut tiles = Tiles::new();
    drawing.read_tiles(&mut |id, rgba| {
        assert_eq!(rgba.len(), TILE_BYTES);
        assert!(drawn(rgba).all(|p| p[..3].iter().all(|&v| v <= p[3])));
        assert!(tiles.insert(id, rgba.to_vec()).is_none(), "{id:?} twice");
        Ok(())
    })?;
    Ok(tiles)
}

fn drawn(rgba: &[u8]) -> impl Iterator<Item = &[u8; 4]> {
    rgba.as_chunks::<4>().0.iter()
}

fn pixel(tiles: &Tiles, layer: LayerId, x: u32, y: u32) -> [u8; 4] {
    let coord = TileCoord {
        x: x / TILE_SIZE,
        y: y / TILE_SIZE,
    };
    let at = ((y % TILE_SIZE * TILE_SIZE + x % TILE_SIZE) * 4) as usize;
    tiles
        .get(&TileId { layer, coord })
        .map_or([0; 4], |tile| tile[at..at + 4].try_into().unwrap())
}

/// Pictures as a test sees them: a value for each place.
type Value = dyn Fn(u32, u32) -> u8;

#[derive(Clone, Copy, PartialEq, Debug)]
enum How {
    Plain,
    Packed,
    Zip,
    Predicted,
}

const ALL: [How; 4] = [How::Plain, How::Packed, How::Zip, How::Predicted];

/// What a file is like, for all layers.
#[derive(Clone, Copy)]
struct Form {
    large: bool,
    bits: u16,
    how: How,
}

const SIMPLE: Form = Form {
    large: false,
    bits: 8,
    how: How::Packed,
};

impl Form {
    fn length(&self, length: usize) -> Vec<u8> {
        if self.large {
            (length as u64).to_be_bytes().to_vec()
        } else {
            (length as u32).to_be_bytes().to_vec()
        }
    }

    fn row(&self, width: u32, value: impl Fn(u32) -> u8) -> Vec<u8> {
        let values = (0..width).map(value);
        match self.bits {
            8 => values.collect(),
            16 => values.flat_map(|v| [v, v]).collect(),
            32 => values
                .flat_map(|v| (v as f32 / 255.0).to_be_bytes())
                .collect(),
            _ => unreachable!(),
        }
    }

    fn predict(&self, row: &[u8]) -> Vec<u8> {
        if self.bits == 16 {
            let values: Vec<u16> = (row.as_chunks::<2>().0.iter())
                .map(|v| u16::from_be_bytes(*v))
                .collect();
            let before = |i: usize| if i == 0 { 0 } else { values[i - 1] };
            let steps = (0..values.len()).map(|i| values[i].wrapping_sub(before(i)));
            return steps.flat_map(u16::to_be_bytes).collect();
        }
        let mut row = row.to_vec();
        if self.bits == 32 {
            let width = row.len() / 4;
            row = (0..row.len())
                .map(|i| row[i % width * 4 + i / width])
                .collect();
        }
        (0..row.len())
            .map(|i| row[i].wrapping_sub(if i == 0 { 0 } else { row[i - 1] }))
            .collect()
    }

    /// Channels of one size, stored together.
    fn planes(&self, width: u32, height: u32, values: &[&Value]) -> Vec<u8> {
        let rows = values
            .iter()
            .flat_map(|value| (0..height).map(move |y| self.row(width, |x| value(x, y))));
        let kind = ALL.iter().position(|how| *how == self.how).unwrap() as u16;
        let mut bytes = kind.to_be_bytes().to_vec();
        match self.how {
            How::Plain => bytes.extend(rows.flatten()),
            How::Packed => {
                let mut data = Vec::new();
                for row in rows {
                    let before = data.len();
                    pack::pack(&row, &mut data);
                    let length = data.len() - before;
                    if self.large {
                        bytes.extend((length as u32).to_be_bytes());
                    } else {
                        bytes.extend((length as u16).to_be_bytes());
                    }
                }
                bytes.extend(data);
            }
            How::Zip | How::Predicted => {
                let mut zip = ZlibEncoder::new(bytes, Compression::fast());
                for row in rows {
                    let row = match self.how {
                        How::Predicted => self.predict(&row),
                        _ => row,
                    };
                    zip.write_all(&row).unwrap();
                }
                bytes = zip.finish().unwrap();
            }
        }
        bytes
    }
}

struct Part {
    area: Area,
    channels: Vec<(i16, Vec<u8>)>,
    blend: [u8; 4],
    opacity: u8,
    clip: u8,
    flags: u8,
    mask: Vec<u8>,
    name: &'static str,
    settings: Vec<([u8; 4], Vec<u8>)>,
}

fn area(left: i32, top: i32, width: i32, height: i32) -> Area {
    Area {
        left,
        top,
        right: left + width,
        bottom: top + height,
    }
}

fn corners(area: Area) -> Vec<u8> {
    let sides = [area.top, area.left, area.bottom, area.right];
    sides.iter().flat_map(|v| v.to_be_bytes()).collect()
}

/// Red, green, blue, and how opaque it is, if it says so.
fn layer(form: Form, name: &'static str, area: Area, values: &[&Value]) -> Part {
    let (width, height) = (area.width(), area.height());
    let ids = [0, 1, 2, -1].into_iter().zip(values);
    let channels = ids.map(|(id, value)| (id, form.planes(width, height, &[*value])));
    Part {
        area,
        channels: channels.collect(),
        blend: *b"norm",
        opacity: 255,
        clip: 0,
        flags: 8,
        mask: Vec::new(),
        name,
        settings: Vec::new(),
    }
}

fn solid(name: &'static str, area: Area, [r, g, b, a]: [u8; 4]) -> Part {
    let values: [&Value; 4] = [
        &move |_, _| r,
        &move |_, _| g,
        &move |_, _| b,
        &move |_, _| a,
    ];
    layer(SIMPLE, name, area, &values)
}

fn nothing(name: &'static str) -> Part {
    let mut part = solid(name, Area::default(), [0; 4]);
    part.channels.iter_mut().for_each(|c| c.1 = vec![0, 0]);
    part
}

impl Part {
    fn blend(mut self, key: &[u8; 4]) -> Self {
        self.blend = *key;
        self
    }

    fn setting(mut self, key: &[u8; 4], bytes: &[u8]) -> Self {
        self.settings.push((*key, bytes.to_vec()));
        self
    }

    fn clipped(mut self) -> Self {
        self.clip = 1;
        self
    }

    fn masked(mut self, area: Area, outside: u8, flags: u8, value: &Value) -> Self {
        self.mask = corners(area);
        self.mask.extend([outside, flags, 0, 0]);
        let data = SIMPLE.planes(area.width(), area.height(), &[value]);
        self.channels.push((-2, data));
        self
    }
}

fn start() -> Part {
    nothing("</Layer group>").setting(b"lsct", &[0, 0, 0, 3])
}

fn end(name: &'static str, kind: u8, blend: &[u8; 4]) -> Part {
    let settings = [&[0, 0, 0, kind][..], b"8BIM", blend].concat();
    nothing(name).blend(blend).setting(b"lsct", &settings)
}

struct Whole<'a> {
    form: Form,
    size: (u32, u32),
    mode: u16,
    /// Comes before the picture at the end.
    colors: Vec<u8>,
    resources: Vec<(u16, Vec<u8>)>,
    parts: Vec<Part>,
    /// The picture at the end has a channel for how opaque it is.
    has_alpha: bool,
    picture: Vec<&'a Value>,
}

const ZERO: &Value = &|_, _| 0;

fn whole(form: Form, size: (u32, u32), parts: Vec<Part>) -> Whole<'static> {
    Whole {
        form,
        size,
        mode: 3,
        colors: Vec::new(),
        resources: Vec::new(),
        parts,
        has_alpha: false,
        picture: vec![ZERO; 3],
    }
}

impl Whole<'_> {
    fn layer_info(&self) -> Vec<u8> {
        let form = self.form;
        let count = self.parts.len() as i16;
        let count = if self.has_alpha { -count } else { count };
        let mut bytes = count.to_be_bytes().to_vec();
        for part in &self.parts {
            bytes.extend(corners(part.area));
            bytes.extend((part.channels.len() as u16).to_be_bytes());
            for (id, data) in &part.channels {
                bytes.extend(id.to_be_bytes());
                bytes.extend(form.length(data.len()));
            }
            bytes.extend(b"8BIM");
            bytes.extend(part.blend);
            bytes.extend([part.opacity, part.clip, part.flags, 0]);
            let mut more = (part.mask.len() as u32).to_be_bytes().to_vec();
            more.extend(&part.mask);
            // Some ranges for blending, which are of no interest.
            more.extend([0, 0, 0, 8, 0, 0, 255, 255, 0, 0, 255, 255]);
            more.push(part.name.len() as u8);
            more.extend(part.name.as_bytes());
            more.resize(more.len() + (part.name.len() + 1).wrapping_neg() % 4, 0);
            for (key, data) in &part.settings {
                more.extend(b"8BIM");
                more.extend(key);
                more.extend((data.len() as u32).to_be_bytes());
                more.extend(data);
                // Some programs do this, and some do not.
                more.resize(more.len().next_multiple_of(2), 0);
            }
            bytes.extend((more.len() as u32).to_be_bytes());
            bytes.extend(more);
        }
        for (_, data) in self.parts.iter().flat_map(|part| &part.channels) {
            bytes.extend(data);
        }
        bytes.resize(bytes.len().next_multiple_of(4), 0);
        bytes
    }

    fn bytes(&self) -> Vec<u8> {
        let form = self.form;
        let mut bytes = b"8BPS\0".to_vec();
        bytes.push(1 + form.large as u8);
        bytes.extend([0; 6]);
        bytes.extend((self.picture.len() as u16).to_be_bytes());
        bytes.extend(self.size.1.to_be_bytes());
        bytes.extend(self.size.0.to_be_bytes());
        bytes.extend(form.bits.to_be_bytes());
        bytes.extend(self.mode.to_be_bytes());
        bytes.extend((self.colors.len() as u32).to_be_bytes());
        bytes.extend(&self.colors);
        let mut resources = Vec::new();
        for (id, data) in &self.resources {
            resources.extend(b"8BIM");
            resources.extend(id.to_be_bytes());
            resources.extend([0, 0]);
            resources.extend((data.len() as u32).to_be_bytes());
            resources.extend(data);
            resources.resize(resources.len().next_multiple_of(2), 0);
        }
        bytes.extend((resources.len() as u32).to_be_bytes());
        bytes.extend(resources);
        let info = self.layer_info();
        let mut section = Vec::new();
        if self.parts.is_empty() {
        } else if form.bits == 8 {
            section.extend(form.length(info.len()));
            section.extend(info);
            section.extend([0; 4]);
        } else {
            section.extend(form.length(0));
            section.extend([0; 4]);
            section.extend(b"8BIMPatt\0\0\0\x03abc\08BIM");
            section.extend(if form.bits == 16 { b"Lr16" } else { b"Lr32" });
            section.extend(form.length(info.len()));
            section.extend(info);
        }
        bytes.extend(form.length(section.len()));
        bytes.extend(section);
        bytes.extend(form.planes(self.size.0, self.size.1, &self.picture));
        bytes
    }
}

fn names(layers: &LayerStack) -> Vec<&str> {
    layers.layers().iter().map(|l| l.name.as_str()).collect()
}

#[test]
fn every_way_to_store_pixels_works() {
    let r: &Value = &|x, y| (x * 3 + y) as u8;
    let g: &Value = &|x, _| (x / 40) as u8;
    let b: &Value = &|x, y| if (x + y) % 31 < 20 { 7 } else { (x * y) as u8 };
    let a: &Value = &|x, y| if x % 50 < 25 { 255 } else { (x ^ y) as u8 };
    for large in [false, true] {
        for bits in [8, 16] {
            for how in ALL {
                let form = Form { large, bits, how };
                let place = area(13, 250, 301, 77);
                let parts = vec![layer(form, "Paint", place, &[r, g, b, a])];
                let file = whole(form, (331, 391), parts).bytes();
                let mut drawing = open(&file).unwrap();
                assert_eq!(drawing.size, CanvasSize::new(331, 391));
                assert_eq!(names(&drawing.layers), ["Paint"]);
                assert!(!drawing.layers.background.visible);
                let id = drawing.layers.active().id;
                let tiles = read(&mut drawing).unwrap();
                assert_eq!(drawing.left_out, LeftOut::default());
                for y in 0..391 {
                    for x in 0..331 {
                        let inside = (13..314).contains(&x) && (250..327).contains(&y);
                        let mut expected = [0; 4];
                        if inside {
                            let (x, y) = (x - 13, y - 250);
                            let alpha = a(x, y) as u32;
                            let mixed = |v: u8| ((v as u32 * alpha + 127) / 255) as u8;
                            expected =
                                [mixed(r(x, y)), mixed(g(x, y)), mixed(b(x, y)), alpha as u8];
                        }
                        assert_eq!(pixel(&tiles, id, x, y), expected, "{x} {y} {how:?} {bits}");
                    }
                }
            }
        }
    }
}

#[test]
fn drawings_without_layers_are_one() {
    let (r, g, b): (&Value, &Value, &Value) =
        (&|x, _| x as u8, &|_, y| y as u8, &|x, y| (x + y) as u8);
    for bits in [8, 16] {
        for how in ALL {
            let form = Form {
                bits,
                how,
                ..SIMPLE
            };
            let mut file = whole(form, (70, 41), Vec::new());
            file.picture = vec![r, g, b];
            let bytes = file.bytes();
            let mut drawing = open(&bytes).unwrap();
            assert!(drawing.layers.background.visible && !drawing.has_layers());
            let tiles = read(&mut drawing).unwrap();
            assert_eq!(pixel(&tiles, LayerId(1), 60, 30), [60, 30, 90, 255]);
            assert_eq!(drawing.left_out.to_string(), "");
        }
    }
}

#[test]
fn other_colors_are_converted() {
    let show = |file: Whole<'_>| {
        let bytes = file.bytes();
        let mut drawing = open(&bytes).unwrap();
        let tiles = read(&mut drawing).unwrap();
        (
            pixel(&tiles, drawing.layers.layers()[0].id, 3, 1),
            drawing.left_out.to_string(),
        )
    };
    let size = (9, 3);
    let gray: &Value = &|x, _| x as u8 * 20;
    let plain = |mode, picture: Vec<&'static Value>| Whole {
        mode,
        picture,
        ..whole(SIMPLE, size, Vec::new())
    };
    for mode in [1, 8] {
        let mut file = plain(mode, Vec::new());
        file.picture = vec![gray];
        assert_eq!(show(file).0, [60, 60, 60, 255]);
    }
    // Greys can have layers.
    let mut file = plain(1, vec![ZERO]);
    let mut part = solid("Grey", area(0, 0, 9, 3), [90, 0, 0, 255]);
    part.channels.retain(|(id, _)| *id < 1);
    file.parts.push(part);
    assert_eq!(show(file).0, [90, 90, 90, 255]);

    // Colours by number, one of which is none.
    let mut file = plain(2, vec![&|x, _| x as u8]);
    file.colors = (0..768).map(|i| (i % 256 + i / 256 * 10) as u8).collect();
    assert_eq!(show(file).0, [3, 13, 23, 255]);
    let mut file = plain(2, vec![&|x, _| x as u8]);
    file.colors = vec![9; 768];
    file.resources = vec![(1047, vec![0, 3])];
    assert_eq!(show(file).0, [0; 4]);

    // Half of the black ink, and all of the yellow one.
    let cmyk = || plain(4, vec![&|_, _| 255, &|_, _| 255, ZERO, &|_, _| 127]);
    assert_eq!(show(cmyk()).0, [127, 127, 0, 255]);
    let mut file = cmyk();
    file.parts.push(solid("Ink", area(0, 0, 9, 3), [0; 4]));
    let (color, text) = show(file);
    assert_eq!(color, [127, 127, 0, 255]);
    assert!(text.starts_with("It uses CMYK colours"), "{text}");
    // Without the picture, there is nothing to show.
    let mut file = cmyk();
    file.parts.push(solid("Ink", area(0, 0, 9, 3), [0; 4]));
    file.resources = vec![(1057, vec![0, 0, 0, 1, 0, 0])];
    let bytes = file.bytes();
    let problem = open(&bytes).err().unwrap();
    assert!(matches!(problem, Problem::Unsupported(_)), "{problem}");

    let mut file = plain(9, vec![&|_, _| 255, &|_, _| 128, &|_, _| 128]);
    file.mode = 9;
    assert_eq!(show(file).0, [255, 255, 255, 255]);

    // Linear light, so the middle is brighter.
    for how in ALL {
        let form = Form {
            bits: 32,
            how,
            ..SIMPLE
        };
        let mut file = whole(form, size, vec![nothing("Deep")]);
        file.picture = vec![&|_, _| 255, &|x, _| if x == 3 { 55 } else { 9 }, ZERO];
        let (color, text) = show(file);
        assert_eq!(color, [255, 128, 0, 255], "{how:?}");
        assert!(text.contains("32 bit"), "{text}");
    }

    // One bit each, and 1 is ink.
    let mut file = plain(0, vec![ZERO]);
    file.form.how = How::Plain;
    let mut bytes = file.bytes();
    let rows = bytes.len() - 27;
    bytes[23] = 1;
    bytes.truncate(rows);
    bytes.extend([0b0001_0000, 0, 0b0001_0000, 0, 0, 0]);
    let mut drawing = open(&bytes).unwrap();
    let tiles = read(&mut drawing).unwrap();
    assert_eq!(pixel(&tiles, LayerId(1), 3, 1), [0, 0, 0, 255]);
    assert_eq!(pixel(&tiles, LayerId(1), 4, 1), [255; 4]);
}

#[test]
fn transparent_pictures_are_freed_from_the_white_below_them() {
    let mut file = whole(SIMPLE, (9, 3), Vec::new());
    // Half of a dark red on white.
    file.picture = vec![&|_, _| 191, &|_, _| 127, &|_, _| 127, &|_, _| 128];
    file.parts = vec![nothing("Paint")];
    file.has_alpha = true;
    let bytes = file.bytes();
    let mut drawing = open(&bytes).unwrap();
    assert!(drawing.has_layers());
    assert!(read(&mut drawing).unwrap().is_empty());
    drawing.flatten("Too much").unwrap();
    assert!(!drawing.has_layers() && !drawing.layers.background.visible);
    let tiles = read(&mut drawing).unwrap();
    assert_eq!(pixel(&tiles, LayerId(1), 3, 1), [64, 0, 0, 128]);
    assert_eq!(drawing.left_out.to_string(), "Too much");
}

/// With more than 8 bits, Photoshop says in another place that the picture is transparent.
#[test]
fn transparent_pictures_of_16_bits_are_known_as_well() {
    let form = Form { bits: 16, ..SIMPLE };
    let paint = layer(form, "A", area(0, 0, 9, 9), &[ZERO, ZERO, ZERO, ZERO]);
    let mut file = whole(form, (9, 9), vec![paint]);
    file.picture = vec![&|_, _| 205, &|_, _| 155, &|_, _| 155, &|_, _| 100];
    let mut bytes = file.bytes();
    let place = bytes.windows(4).position(|key| key == b"Patt").unwrap();
    bytes[place..][..4].copy_from_slice(b"Mt16");
    let mut drawing = open(&bytes).unwrap();
    drawing.flatten("").unwrap();
    assert!(!drawing.layers.background.visible);
    let tiles = read(&mut drawing).unwrap();
    assert_eq!(pixel(&tiles, LayerId(1), 4, 4), [50, 0, 0, 100]);
}

#[test]
fn settings_of_layers_are_kept() {
    let place = area(0, 0, 20, 20);
    let paint = |name| solid(name, place, [200, 0, 0, 255]);
    let mut parts = Vec::new();
    for (key, _) in MODES {
        parts.push(paint("Mode").blend(key));
    }
    let mut odd = paint("caf\u{e9}").blend(b"diss").clipped();
    (odd.opacity, odd.flags) = (128, 1 | 2);
    parts.push(odd.setting(b"iOpa", &[51, 0, 0, 0]));
    let unicode = "\0\0\0\x05\0F\0o\0x\0\n\u{0}\0";
    parts.push(paint("Fo_").setting(b"luni", unicode.as_bytes()));
    parts.push(paint("  ").setting(b"lspf", &[0, 0, 0, 1]));
    let bytes = whole(SIMPLE, (20, 20), parts).bytes();
    let drawing = open(&bytes).unwrap();
    let layers = drawing.layers.layers();
    for (layer, (_, mode)) in layers.iter().zip(MODES) {
        assert_eq!(
            (layer.blend, layer.clip, layer.visible),
            (mode, false, true)
        );
    }
    let odd = &layers[26];
    assert_eq!(odd.name, "caf\u{e9}");
    assert!((odd.opacity - 0.1).abs() < 0.001);
    assert!(odd.clip && odd.lock_alpha && !odd.visible);
    assert_eq!(odd.blend, BlendMode::Normal);
    assert!(drawing.left_out.modes);
    assert_eq!(
        (layers[27].name.as_str(), layers[27].lock_alpha),
        ("Fox", false)
    );
    assert_eq!(
        (layers[28].name.as_str(), layers[28].lock_alpha),
        ("Layer 29", true)
    );
    assert!(MODES.iter().all(|(key, mode)| key_of(*mode) == *key));
    assert!(
        BlendMode::ALL
            .iter()
            .all(|mode| mode_of(key_of(*mode)) == Some(*mode))
    );
}

#[test]
fn folders_and_masks_are_kept() {
    let place = area(0, 0, 300, 300);
    let parts = vec![
        solid("Below", place, [1, 2, 3, 255]),
        start(),
        solid("A", place, [255; 4]).masked(area(10, -5, 280, 100), 0, 0, &|x, y| (x + y) as u8),
        start(),
        solid("B", place, [255; 4]).masked(area(20, 270, 500, 100), 255, 2, &|_, _| 100),
        end("Inner", 2, b"mul ").masked(Area::default(), 0, 0, ZERO),
        end("Outer", 1, b"pass"),
        solid("Above", place, [1, 2, 3, 255]),
    ];
    let bytes = whole(SIMPLE, (300, 300), parts).bytes();
    let mut drawing = open(&bytes).unwrap();
    let layers = drawing.layers.clone();
    assert_eq!(
        names(&layers),
        ["Below", "A", "B", "Inner", "Outer", "Above"]
    );
    let get = |index: usize| &layers.layers()[index];
    let inside = |index: usize| get(index).parent.and_then(|id| layers.index_of(id));
    assert_eq!(
        [0, 1, 2, 3, 4, 5].map(inside),
        [None, Some(4), Some(3), Some(4), None, None]
    );
    let folder = |open, through| LayerKind::Folder { open, through };
    assert_eq!(
        (get(3).kind, get(3).blend),
        (folder(false, false), BlendMode::Multiply)
    );
    assert_eq!(
        (get(4).kind, get(4).blend),
        (folder(true, true), BlendMode::Normal)
    );
    assert_eq!(layers.active().name, "Above");

    let tiles = read(&mut drawing).unwrap();
    let mask = |index: usize| get(index).mask.unwrap();
    assert_eq!([1, 2, 3].map(|i| mask(i).on), [true, false, true]);
    let hidden = |index, x, y| pixel(&tiles, mask(index).id, x, y);
    // Black hides, and where nothing is said about it, it is what the mask says.
    assert_eq!(hidden(1, 9, 9), [0, 0, 0, 255]);
    assert_eq!(hidden(1, 30, 40), [0, 0, 0, 255 - 65]);
    assert_eq!(hidden(1, 30, 200), [0, 0, 0, 255]);
    assert_eq!(hidden(2, 19, 280), [0; 4]);
    assert_eq!(hidden(2, 280, 280), [0, 0, 0, 155]);
    assert_eq!(hidden(2, 280, 269), [0; 4]);
    assert_eq!(hidden(3, 299, 299), [0, 0, 0, 255]);
    assert_eq!(drawing.left_out, LeftOut::default());
}

#[test]
fn folders_that_do_not_fit_together_still_show_everything() {
    let paint = |name| solid(name, area(0, 0, 5, 5), [9, 9, 9, 200]);
    let open_names = |parts: Vec<Part>| {
        let bytes = whole(SIMPLE, (5, 5), parts).bytes();
        let mut drawing = open(&bytes).unwrap();
        read(&mut drawing).unwrap();
        let names = names(&drawing.layers).join(" ");
        (names, drawing.left_out.folders)
    };
    // One end is missing.
    let parts = vec![start(), paint("A"), start(), paint("B")];
    assert_eq!(open_names(parts), ("A B".into(), false));
    let parts = vec![paint("A"), end("F", 1, b"pass"), paint("B")];
    assert_eq!(open_names(parts), ("A F B".into(), false));
    // Nothing but a folder.
    let parts = vec![start(), end("F", 1, b"pass")];
    assert_eq!(open_names(parts), ("F".into(), false));
    // In too many others.
    let deep = |depth: usize| {
        let mut parts: Vec<_> = (0..depth).map(|_| start()).collect();
        parts.push(paint("A"));
        parts.extend((0..depth).map(|_| end("F", 1, b"pass")));
        open_names(parts)
    };
    assert_eq!(deep(8), ("A F F F F F F F F".into(), false));
    assert_eq!(deep(11), ("A F F F F F F F F".into(), true));
}

#[test]
fn a_plain_background_is_the_paper() {
    let size = (300, 30);
    let everything = area(0, 0, 300, 30);
    let back = |[r, g, b]: [u8; 3]| {
        let mut part = solid("Background", everything, [r, g, b, 255]);
        part.channels.retain(|(id, _)| *id >= 0);
        part
    };
    let paint = |blend: &[u8; 4]| solid("Paint", area(0, 0, 5, 5), [9, 9, 9, 200]).blend(blend);
    let show = |parts: Vec<Part>| {
        let bytes = whole(SIMPLE, size, parts).bytes();
        let mut drawing = open(&bytes).unwrap();
        read(&mut drawing).unwrap();
        let paper = drawing.layers.background;
        let color = paper.color.map(|v| (v * 255.0).round() as u8);
        (names(&drawing.layers).join(" "), color, paper.visible)
    };
    let paint_on = |color, visible| ("Paint".to_owned(), color, visible);
    const BLUE: [u8; 3] = [10, 20, 200];
    const WHITE: [u8; 3] = [255; 3];
    assert_eq!(show(vec![back(BLUE), paint(b"norm")]), paint_on(BLUE, true));
    let mut hidden = back(BLUE);
    hidden.flags = 2;
    assert_eq!(show(vec![hidden, paint(b"norm")]), paint_on(BLUE, false));
    // Blend modes see the paper there as well as here.
    let in_folder = vec![back(BLUE), start(), paint(b"over"), end("F", 1, b"pass")];
    assert_eq!(show(in_folder), ("Paint F".into(), BLUE, true));
    // On the paper, everything shows.
    let clipped = || paint(b"norm").clipped();
    let bytes = whole(SIMPLE, size, vec![back(BLUE), clipped(), clipped()]).bytes();
    let drawing = open(&bytes).unwrap();
    assert!(drawing.layers.layers().iter().all(|layer| !layer.clip));
    // Only the paper.
    assert_eq!(show(vec![back(BLUE)]), ("Layer 1".into(), BLUE, true));
    // Without its pixels there is no mask.
    let mut unmasked = back(BLUE);
    unmasked.mask = vec![0; 20];
    assert_eq!(show(vec![unmasked, paint(b"norm")]), paint_on(BLUE, true));
    // One that is painted on is a layer.
    let spot: &Value = &|x, y| (x == 299 && y == 29) as u8;
    let painted = layer(SIMPLE, "Photo", everything, &[spot, ZERO, ZERO]);
    assert_eq!(show(vec![painted]), ("Photo".into(), WHITE, true));
}

/// A name in a descriptor.
fn word(word: &str) -> Vec<u8> {
    let mut bytes = 0u32.to_be_bytes().to_vec();
    assert_eq!(word.len(), 4);
    bytes.extend(word.as_bytes());
    bytes
}

fn described(class: &str, items: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut bytes = vec![0; 4];
    bytes.extend(word(class));
    bytes.extend((items.len() as u32).to_be_bytes());
    for (key, value) in items {
        bytes.extend((if key.len() == 4 { 0 } else { key.len() as u32 }).to_be_bytes());
        bytes.extend(key.as_bytes());
        bytes.extend(value);
    }
    bytes
}

#[test]
fn what_cannot_be_kept_is_left_out_or_turned_to_paint() {
    let place = area(0, 0, 20, 20);
    let paint = |name| solid(name, place, [200, 0, 0, 255]);
    let number = |v: f64| [&b"doub"[..], &v.to_be_bytes()].concat();
    let color = described(
        "RGBC",
        &[
            ("Rd  ", number(255.0)),
            ("Grn ", number(127.6)),
            ("Bl  ", number(0.0)),
        ],
    );
    let fill = described("null", &[("Clr ", [&b"Objc"[..], &color].concat())]);
    let fill = [&16u32.to_be_bytes()[..], &fill].concat();
    let effects = |on: u8| {
        let glow = described("OrGl", &[("enab", [&b"bool"[..], &[on]].concat())]);
        let all = [
            ("masterFXSwitch", b"bool\x01".to_vec()),
            ("OrGl", [&b"Objc"[..], &glow].concat()),
        ];
        [&[0, 0, 0, 0, 0, 0, 0, 16][..], &described("null", &all)].concat()
    };
    let mut parts = vec![
        paint("Base"),
        nothing("Curves").setting(b"curv", &[1, 2, 3]),
        paint("On curves").clipped(),
        paint("Too").clipped(),
        paint("Glow off").setting(b"lfx2", &effects(0)),
        nothing("Levels").clipped().setting(b"levl", &[]),
        paint("Clipped").clipped(),
        paint("Title").setting(b"TySh", &[0; 9]),
        nothing("Blue").setting(b"SoCo", &fill),
        nothing("Shape")
            .setting(b"SoCo", &fill)
            .setting(b"vmsk", &[0; 8]),
        nothing("Fade").setting(b"GdFl", &[]),
    ];
    let show = |parts: Vec<Part>| {
        let bytes = whole(SIMPLE, (20, 20), parts).bytes();
        let mut drawing = open(&bytes).unwrap();
        let tiles = read(&mut drawing).unwrap();
        (drawing.layers.clone(), tiles, drawing.left_out.to_string())
    };
    let (layers, _, text) = show(vec![paint("Glow").setting(b"lfx2", &effects(1))]);
    assert_eq!(
        (layers.layers().len(), text.as_str()),
        (1, "Left out: layer effects")
    );
    let mut soft = paint("Soft").masked(place, 255, 16, ZERO);
    soft.mask
        .splice(18.., [3, 255, 0x40, 0x14, 0, 0, 0, 0, 0, 0]);
    parts.push(soft);
    parts.push(solid("Wide", area(-9, 0, 20, 20), [9, 9, 9, 255]));
    let (layers, tiles, text) = show(parts);
    let clips: Vec<_> = (layers.layers().iter())
        .map(|l| (l.name.as_str(), l.clip))
        .collect();
    let expected = [
        ("Base", false),
        ("On curves", false),
        ("Too", false),
        ("Glow off", false),
        ("Clipped", true),
        ("Title", false),
        ("Blue", false),
        ("Soft", false),
        ("Wide", false),
    ];
    assert_eq!(clips, expected);
    let blue = layers.layers()[6].id;
    assert_eq!(pixel(&tiles, blue, 19, 19), [255, 128, 0, 255]);
    assert_eq!(pixel(&tiles, blue, 20, 19), [0; 4], "beyond the edge");
    assert_eq!(
        text,
        "Left out: 2 adjustment layers, 2 fill layers, soft edges of masks and paint beyond the \
         edges. Text and linked pictures are paint now"
    );
}

#[test]
fn layers_reach_beyond_the_canvas() {
    let value: &Value = &|x, y| (x / 2 + y / 3) as u8;
    let show = |place: Area, alpha: &Value, form: Form| {
        let part = layer(form, "Paint", place, &[value, value, value, alpha]);
        let bytes = whole(form, (300, 280), vec![part]).bytes();
        let mut drawing = open(&bytes).unwrap();
        let id = drawing.layers.active().id;
        let tiles = read(&mut drawing).unwrap();
        (tiles, id, drawing.left_out.outside)
    };
    let opaque: &Value = &|_, _| 255;
    for how in ALL {
        let form = Form { how, ..SIMPLE };
        let (tiles, id, outside) = show(area(-50, -20, 400, 350), opaque, form);
        assert!(outside && tiles.len() == 4);
        for (x, y) in [(0, 0), (299, 279), (256, 255), (100, 256)] {
            let v = value(x + 50, y + 20);
            assert_eq!(pixel(&tiles, id, x, y), [v, v, v, 255], "{x} {y} {how:?}");
        }
        // Nothing of it is on the canvas.
        for place in [
            area(-50, 0, 50, 50),
            area(300, 0, 50, 50),
            area(0, -700, 50, 700),
            area(0, 280, 50, 50),
        ] {
            let (tiles, _, outside) = show(place, opaque, form);
            assert!(tiles.is_empty() && outside, "{place:?} {how:?}");
        }
        // Only the empty part is beyond the edges.
        let inside: &Value = &|x, y| 255 * ((50..350).contains(&x) && y >= 20) as u8;
        let (tiles, _, outside) = show(area(-50, -20, 400, 300), inside, form);
        assert!(tiles.len() == 4 && !outside);
    }
}

#[test]
fn too_much_is_refused_or_becomes_one_layer() {
    let file = whole(SIMPLE, (8193, 1), Vec::new()).bytes();
    assert!(matches!(open(&file), Err(Problem::TooLarge(8193, 1))));
    let many = || {
        (0..129)
            .map(|_| solid("A", area(0, 0, 2, 2), [9; 4]))
            .collect()
    };
    let mut file = whole(SIMPLE, (2, 2), many());
    file.picture = vec![&|_, _| 77, ZERO, ZERO];
    let bytes = file.bytes();
    let mut drawing = open(&bytes).unwrap();
    assert!(
        drawing
            .left_out
            .to_string()
            .starts_with("It has too many layers")
    );
    let tiles = read(&mut drawing).unwrap();
    assert_eq!(pixel(&tiles, LayerId(1), 1, 1), [77, 0, 0, 255]);
    file.resources = vec![(1057, vec![0, 0, 0, 1, 0, 0])];
    assert!(open(&file.bytes()).is_err());
    assert!(matches!(open(b"8BPX"), Err(Problem::WrongKind)));
    assert!(matches!(open(b""), Err(Problem::Damaged)));
    assert!(is_drawing(&bytes) && !is_drawing(b"8BPS\0\x03") && !is_drawing(b"8B"));

    let stop = AtomicBool::new(true);
    let limits = Limits {
        side: 10,
        stop: &stop,
    };
    let mut drawing = Drawing::open(Cursor::new(&bytes[..]), limits).unwrap();
    let stopped = drawing.read_tiles(&mut |_, _| Ok(()));
    assert!(matches!(stopped, Err(Problem::Stopped)));
}

/// Whatever is in the file, it takes neither long nor much memory, and nothing panics.
#[test]
fn damaged_files_are_errors_or_partly_read() {
    let place = area(-3, 5, 40, 30);
    let value: &Value = &|x, y| (x * y) as u8;
    let mut files = Vec::new();
    for (large, bits, how) in [
        (false, 8, How::Packed),
        (true, 8, How::Zip),
        (false, 16, How::Predicted),
        (true, 16, How::Plain),
    ] {
        let form = Form { large, bits, how };
        let paint = || layer(form, "A", place, &[value; 4]);
        let mask = form.planes(40, 30, &[value]);
        let mut masked = paint();
        masked.mask = [corners(place), vec![0, 16, 3, 255]].concat();
        masked.channels.push((-2, mask));
        let parts = vec![
            start(),
            masked,
            end("F", 1, b"pass"),
            paint().blend(b"over"),
        ];
        let mut file = whole(form, (50, 40), parts);
        file.resources = vec![(1057, vec![0, 0, 0, 1, 1, 0]), (1039, vec![1, 2, 3])];
        files.push(file.bytes());
    }
    let started = Instant::now();
    let mut seed = 1u32;
    let mut random = |most: usize| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as usize % most
    };
    let (mut fine, mut count) = (0, 0);
    for good in &files {
        for round in 0..1500 {
            let mut bad = good.clone();
            if round % 5 == 0 {
                bad.truncate(random(good.len()));
            }
            for _ in 0..random(4) {
                if !bad.is_empty() {
                    // Mostly in the settings, where it matters more.
                    let most = if round % 3 == 0 {
                        bad.len()
                    } else {
                        bad.len().min(700)
                    };
                    let at = random(most);
                    bad[at] = [0, 1, 2, 127, 128, 255, random(256) as u8][random(7)];
                }
            }
            count += 1;
            let limits = Limits {
                side: 1024,
                stop: &GO_ON,
            };
            let Ok(mut drawing) = Drawing::open(Cursor::new(&bad[..]), limits) else {
                continue;
            };
            let mut tiles = 0;
            let mut read = |drawing: &mut Drawing<'_, _>| {
                drawing.read_tiles(&mut |id, _| {
                    tiles += 1;
                    assert!(tiles <= 2 * 16 * 128 * 2, "{id:?}");
                    Ok(())
                })
            };
            let result = read(&mut drawing);
            if result.is_err() && drawing.has_layers() && drawing.flatten("").is_ok() {
                let _ = read(&mut drawing);
            }
            fine += result.is_ok() as usize;
        }
    }
    assert!(fine > count / 10 && fine < count, "{fine} of {count}");
    assert!(started.elapsed() < Duration::from_secs(60));
}

/// Far more pixels than the file is large.
#[test]
fn a_small_file_does_not_become_a_huge_one() {
    let mut part = nothing("Bomb");
    let form = Form {
        how: How::Zip,
        ..SIMPLE
    };
    for side in [32_000, 290_000] {
        part.area = area(-1000, -side + 10, side, side);
        for (_, data) in &mut part.channels {
            *data = form.planes(1000, 1000, &[ZERO]);
        }
        let bytes = whole(SIMPLE, (64, 64), vec![part]).bytes();
        let mut drawing = open(&bytes).unwrap();
        let started = Instant::now();
        assert_eq!(drawing.has_layers(), side < 100_000);
        if side < 100_000 {
            assert!(matches!(read(&mut drawing), Err(Problem::Damaged)));
        }
        assert!(started.elapsed() < Duration::from_secs(10));
        part = nothing("Bomb");
    }
}

struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn folder(name: &str) -> Folder {
    let name = format!("i-create-{}-psd-{name}", std::process::id());
    let folder = Folder(std::env::temp_dir().join(name));
    std::fs::create_dir_all(&folder.0).unwrap();
    folder
}

/// Layers with paint, masks and folders, on a canvas with tiles that are cut off.
fn artwork() -> (CanvasSize, LayerStack, Tiles) {
    let size = CanvasSize::new(700, 300);
    let mut layers = LayerStack::default();
    layers.background.color = [1.0, 0.2, 0.0];
    let paint = |tiles: &mut Tiles, id: LayerId, x: u32, y: u32, is_mask: bool| {
        let mut seed = id.0 * 7 + x;
        let mut tile = vec![0; TILE_BYTES];
        for (i, pixel) in tile.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (px, py) = (i as u32 % TILE_SIZE, i as u32 / TILE_SIZE);
            if x * TILE_SIZE + px >= 700 || y * TILE_SIZE + py >= 300 || py % 9 == 0 {
                continue;
            }
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let a = if px % 40 < 20 {
                255
            } else {
                (seed >> 24) as u8
            };
            let part = |v: u32| (v % 256 * a as u32 / 255) as u8;
            *pixel = [part(seed >> 8), part(px * 2), part(py / 3), a];
            if is_mask {
                *pixel = [0, 0, 0, a];
            }
        }
        let coord = TileCoord { x, y };
        tiles.insert(TileId { layer: id, coord }, tile);
    };
    let mut tiles = Tiles::new();
    let first = layers.active().id;
    paint(&mut tiles, first, 0, 0, false);
    paint(&mut tiles, first, 2, 1, false);
    let folder = layers.add_folder().unwrap();
    let inside = layers.add().unwrap();
    paint(&mut tiles, inside, 1, 0, false);
    let mask = layers.add_mask(inside).unwrap();
    paint(&mut tiles, mask, 1, 1, true);
    let clipped = layers.add().unwrap();
    paint(&mut tiles, clipped, 1, 1, false);
    let mask = layers.add_mask(folder).unwrap();
    paint(&mut tiles, mask, 0, 0, true);
    let empty = layers.add_folder().unwrap();
    layers.add_mask(empty).unwrap();
    layers.select(folder);
    let edit = |layers: &mut LayerStack, id, change: &dyn Fn(&mut Layer)| {
        change(layers.get_mut(id).unwrap());
    };
    edit(&mut layers, first, &|l| {
        l.name = "S\u{e4}nger \u{1F3A8}".into();
        l.opacity = 0.4;
        l.lock_alpha = true;
    });
    edit(&mut layers, clipped, &|l| {
        (l.clip, l.blend) = (true, BlendMode::Overlay);
        l.visible = false;
    });
    edit(&mut layers, inside, &|l| {
        l.mask.as_mut().unwrap().on = false
    });
    edit(&mut layers, folder, &|l| {
        l.blend = BlendMode::Multiply;
        l.kind = LayerKind::Folder {
            open: true,
            through: false,
        };
    });
    edit(&mut layers, empty, &|l| {
        l.kind = LayerKind::Folder {
            open: false,
            through: true,
        };
    });
    (size, layers, tiles)
}

fn write(path: &std::path::Path, size: CanvasSize, layers: &LayerStack, tiles: &Tiles) {
    let color = if layers.background.visible {
        [200, 100, 50, 255]
    } else {
        [200, 100, 50, 100]
    };
    let picture = color.repeat((size.width * size.height) as usize);
    let mut writer = Writer::create(path, size, layers.clone(), &picture).unwrap();
    // They come in the order of their numbers, whatever that has to do with the layers.
    for (id, rgba) in tiles.iter().rev() {
        writer.tile(*id, rgba).unwrap();
    }
    let layer = layers.layers()[0].id;
    let coord = TileCoord { x: 1, y: 1 };
    writer
        .tile(TileId { layer, coord }, &[0; TILE_BYTES])
        .unwrap();
    writer.finish().unwrap();
}

#[test]
fn drawings_come_back_as_they_were() {
    let folder = folder("round-trip");
    let path = folder.0.join("drawing.psd");
    let (size, mut layers, tiles) = artwork();
    for is_paper in [true, false] {
        layers.background.visible = is_paper;
        write(&path, size, &layers, &tiles);
        assert_eq!(
            std::fs::read_dir(&folder.0).unwrap().count(),
            1,
            "something is left"
        );
        let bytes = std::fs::read(&path).unwrap();
        let mut drawing = open(&bytes).unwrap();
        let back = read(&mut drawing).unwrap();
        assert_eq!(drawing.left_out, LeftOut::default());
        let new = &drawing.layers;
        assert_eq!(new.background.visible, is_paper);
        if is_paper {
            assert_eq!(new.background.color, [1.0, 0.2, 0.0]);
        }
        assert_eq!(names(new), names(&layers));
        for (index, (a, b)) in layers.layers().iter().zip(new.layers()).enumerate() {
            let parent = |l: &LayerStack| l.layers()[index].parent.and_then(|id| l.index_of(id));
            assert_eq!(parent(&layers), parent(new), "{}", a.name);
            assert_eq!(
                (a.kind, a.blend, a.clip),
                (b.kind, b.blend, b.clip),
                "{}",
                a.name
            );
            assert_eq!((a.visible, a.lock_alpha), (b.visible, b.lock_alpha));
            assert!((a.opacity - b.opacity).abs() < 1.0 / 500.0);
            assert_eq!(a.mask.map(|m| m.on), b.mask.map(|m| m.on));
            let masks = a.mask.map(|m| m.id).zip(b.mask.map(|m| m.id));
            for (old, new) in std::iter::once((a.id, b.id)).chain(masks) {
                let own = |tiles: &Tiles, id| -> Vec<(TileCoord, Vec<u8>)> {
                    let own = tiles.iter().filter(|(tile, _)| tile.layer == id);
                    own.map(|(tile, rgba)| (tile.coord, rgba.clone())).collect()
                };
                let (old, new) = (own(&tiles, old), own(&back, new));
                assert_eq!(old.len(), new.len());
                for ((a, old), (b, new)) in old.iter().zip(&new) {
                    assert_eq!(a, b);
                    for (old, new) in drawn(old).zip(drawn(new)) {
                        assert_eq!(old[3], new[3]);
                        // Transparent colours have fewer steps to begin with.
                        let far = old.iter().zip(new).map(|(a, b)| a.abs_diff(*b)).max();
                        assert!(far <= Some((old[3] < 255) as u8), "{old:?} {new:?}");
                    }
                }
            }
        }
        // The finished picture, for those that only know that.
        drawing.flatten("").unwrap();
        let tiles = read(&mut drawing).unwrap();
        let expected = if is_paper {
            [200, 100, 50, 255]
        } else {
            [78, 39, 20, 100]
        };
        let found = pixel(&tiles, LayerId(1), 699, 299);
        let far = found.iter().zip(expected).map(|(a, b)| a.abs_diff(b)).max();
        assert!(far <= Some(1), "{found:?}");
    }
}

/// Folders in folders, empty ones, and all kinds of settings, put together by chance.
#[test]
fn any_order_of_layers_comes_back() {
    let folder = folder("any-order");
    let path = folder.0.join("drawing.psd");
    let mut seed = 5u32;
    let mut random = |most: usize| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as usize % most
    };
    let mut deepest = 0;
    for round in 0..300 {
        let mut layers = LayerStack::default();
        layers.background.visible = round % 2 == 0;
        for _ in 0..random(90) {
            let any = layers.layers()[random(layers.layers().len())].id;
            layers.select(any);
            match random(4) {
                0 => _ = layers.add_folder(),
                1 => _ = layers.add_mask(any),
                2 => _ = layers.add(),
                _ => {
                    // Into a folder, if it is one.
                    let at = random(layers.layers().len());
                    let parent = Some(layers.layers()[at].id);
                    layers.move_to(any, Spot { parent, at });
                }
            }
        }
        for id in layers.layers().iter().map(|l| l.id).collect::<Vec<_>>() {
            let layer = layers.get_mut(id).unwrap();
            layer.clip = random(3) == 0;
            layer.visible = random(4) > 0;
            layer.opacity = random(256) as f32 / 255.0;
            layer.blend = BlendMode::ALL[random(BlendMode::ALL.len())];
            if let Some(mask) = &mut layer.mask {
                mask.on = random(2) == 0;
            }
            if let LayerKind::Folder { open, through } = &mut layer.kind {
                (*open, *through) = (random(2) == 0, random(2) == 0);
                if *through {
                    layer.blend = BlendMode::Normal;
                }
            }
        }
        write(&path, CanvasSize::new(300, 270), &layers, &Tiles::new());
        let bytes = std::fs::read(&path).unwrap();
        let drawing = open(&bytes).unwrap();
        assert_eq!(drawing.left_out, LeftOut::default());
        let look = |stack: &LayerStack| -> Vec<_> {
            let all = stack.layers().iter().enumerate();
            all.map(|(index, l)| {
                let kind = (l.is_folder(), l.is_open(), stack.is_through(index));
                let look = (l.visible, l.blend, stack.is_clipped(index), l.opacity);
                let parent = l.parent.and_then(|id| stack.index_of(id));
                (l.name.clone(), parent, kind, look, l.mask.map(|m| m.on))
            })
            .collect()
        };
        assert_eq!(look(&layers), look(&drawing.layers), "round {round}");
        let depth = layers.rows().iter().map(|(_, depth)| *depth).max();
        deepest = deepest.max(depth.unwrap());
    }
    assert!(deepest > 2, "{deepest}");
}

#[test]
fn nothing_is_left_of_a_drawing_that_is_given_up() {
    let folder = folder("given-up");
    let path = folder.0.join("drawing.psd");
    std::fs::write(&path, b"before").unwrap();
    let (size, layers, _) = artwork();
    let picture = vec![0; (size.width * size.height * 4) as usize];
    drop(Writer::create(&path, size, layers.clone(), &picture).unwrap());
    assert_eq!(std::fs::read(&path).unwrap(), b"before");
    assert_eq!(std::fs::read_dir(&folder.0).unwrap().count(), 1);
    let nowhere = folder.0.join("missing").join("drawing.psd");
    assert!(Writer::create(&nowhere, size, layers, &picture).is_err());
}

/// Look at a real file, or write one for other programs to look at:
/// `PSD_IN=a.psd cargo test -p switch-io a_real_drawing -- --ignored --nocapture`
#[test]
#[ignore = "needs a file"]
fn a_real_drawing() {
    if let Ok(path) = std::env::var("PSD_OUT") {
        let (size, layers, tiles) = artwork();
        write(path.as_ref(), size, &layers, &tiles);
    }
    let Ok(path) = std::env::var("PSD_IN") else {
        return;
    };
    let file = std::fs::File::open(path).unwrap();
    let limits = Limits {
        side: 8192,
        stop: &GO_ON,
    };
    let mut drawing = Drawing::open(file, limits).unwrap();
    let mut count = BTreeMap::new();
    let result = drawing.read_tiles(&mut |id, _| {
        *count.entry(id.layer).or_insert(0) += 1;
        Ok(())
    });
    println!("{:?}, {result:?}, \"{}\"", drawing.size, drawing.left_out);
    println!("{:?}", drawing.layers.background);
    for (index, depth) in drawing.layers.rows() {
        let layer = &drawing.layers.layers()[index];
        let tiles = |id| count.get(&id).copied().unwrap_or(0);
        let mask = layer.mask.map(|mask| tiles(mask.id));
        println!(
            "{}{layer:?} {} {mask:?}",
            "  ".repeat(depth),
            tiles(layer.id)
        );
    }
}
