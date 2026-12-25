use crate::image::{read_png, write_png};
use crate::{Error, Picture, temporary_path};
use core_engine::{
    Background, BlendMode, CanvasSize, Layer, LayerId, LayerKind, LayerStack, Mask, TILE_SIZE,
    TileCoord, TileId,
};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

/// Goes up when older versions of the app could no longer read new files correctly.
const VERSION: u32 = 2;
/// Of files without folders and masks, so that older versions can go on using them.
const FLAT_VERSION: u32 = 1;
const TILE_BYTES: usize = (TILE_SIZE * TILE_SIZE * 4) as usize;
/// Far more than any document needs, but not enough to exhaust memory.
const MAX_META_BYTES: u64 = 16 << 20;
const MAX_SIDE: u32 = 32768;
const MAX_PICTURE_BYTES: u64 = 64 << 20;
const PREVIEW: &str = "preview.png";
const LARGE: &str = "large.png";
const TIMELAPSE: &str = "timelapse";
const MAX_TIMELAPSE_BYTES: u64 = 256 << 20;
const REFERENCE: &str = "reference.png";

/// Everything about a document except its pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct Meta {
    pub size: CanvasSize,
    pub layers: LayerStack,
    /// Free for the app to use. Kept as it is.
    pub note: Option<String>,
    /// Seconds spent on it so far.
    pub painted: u64,
}

#[derive(Serialize, Deserialize)]
struct FileMeta {
    version: u32,
    width: u32,
    height: u32,
    background: FileBackground,
    /// Bottom first.
    layers: Vec<FileLayer>,
    active: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    note: Option<String>,
    #[serde(default)]
    painted: u64,
}

#[derive(Serialize, Deserialize)]
struct FileBackground {
    color: [f32; 3],
    visible: bool,
}

#[derive(Serialize, Deserialize)]
struct FileLayer {
    id: u32,
    name: String,
    visible: bool,
    opacity: f32,
    blend: String,
    #[serde(default)]
    clip: bool,
    #[serde(default)]
    lock_alpha: bool,
    /// Only folders have this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    folder: Option<FileFolder>,
    /// The id of the folder it is in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parent: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mask: Option<FileMask>,
    /// What its paint says. As older versions show it just the same, it takes no newer one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    text: Option<serde_json::Value>,
}

#[derive(Serialize, Deserialize)]
struct FileFolder {
    open: bool,
    through: bool,
}

#[derive(Serialize, Deserialize)]
struct FileMask {
    /// Of its tiles.
    id: u32,
    on: bool,
}

/// Writes next to the target and replaces it only once everything is on disk, so a crash or a
/// full disk never costs the previous version.
pub struct DocumentWriter {
    /// `None` once finished.
    zip: Option<ZipWriter<BufWriter<File>>>,
    temporary: PathBuf,
    target: PathBuf,
}

impl DocumentWriter {
    /// `large` is for showing the document without loading it, if that is worth the space.
    pub fn create(
        target: &Path,
        meta: &Meta,
        preview: &Picture,
        large: Option<&Picture>,
    ) -> Result<Self, Error> {
        let temporary = temporary_path(target);
        let file = BufWriter::with_capacity(1 << 20, File::create(&temporary)?);
        let mut writer = Self {
            zip: Some(ZipWriter::new(file)),
            temporary,
            target: target.to_owned(),
        };
        let meta =
            serde_json::to_vec_pretty(&FileMeta::from(meta)).map_err(std::io::Error::from)?;
        writer
            .entry("document.json", CompressionMethod::Deflated)?
            .write_all(&meta)?;
        write_png(preview, writer.entry(PREVIEW, CompressionMethod::Stored)?)?;
        if let Some(large) = large {
            write_png(large, writer.entry(LARGE, CompressionMethod::Stored)?)?;
        }
        Ok(writer)
    }

    fn entry(&mut self, name: &str, method: CompressionMethod) -> Result<impl Write, Error> {
        // Level 1 is several times faster than the default, for files a little larger.
        let level = (method == CompressionMethod::Deflated).then_some(1);
        let options = SimpleFileOptions::default()
            .compression_method(method)
            .compression_level(level);
        let zip = self.zip.as_mut().expect("only `finish` takes it");
        zip.start_file(name, options)?;
        Ok(zip)
    }

    /// How the document came to be. Kept as it is.
    pub fn timelapse(&mut self, bytes: &[u8]) -> Result<(), Error> {
        self.entry(TIMELAPSE, CompressionMethod::Stored)?
            .write_all(bytes)?;
        Ok(())
    }

    /// A PNG picture to look at while painting. Older versions of the app leave it out.
    pub fn reference(&mut self, png: &[u8]) -> Result<(), Error> {
        self.entry(REFERENCE, CompressionMethod::Stored)?
            .write_all(png)?;
        Ok(())
    }

    /// `rgba` is premultiplied. Empty tiles are left out.
    pub fn tile(&mut self, id: TileId, rgba: &[u8]) -> Result<(), Error> {
        assert_eq!(rgba.len(), TILE_BYTES);
        if rgba.iter().any(|&v| v != 0) {
            let TileCoord { x, y } = id.coord;
            let name = format!("tiles/{}/{x}_{y}", id.layer.0);
            self.entry(&name, CompressionMethod::Deflated)?
                .write_all(rgba)?;
        }
        Ok(())
    }

    pub fn finish(mut self) -> Result<(), Error> {
        let zip = self.zip.take().expect("only `finish` takes it");
        let saved = zip.finish().map_err(Error::from).and_then(|file| {
            let file = file.into_inner().map_err(|e| e.into_error())?;
            file.sync_all()?;
            drop(file);
            Ok(std::fs::rename(&self.temporary, &self.target)?)
        });
        if saved.is_err() {
            self.discard();
        }
        saved
    }

    fn discard(&self) {
        if let Err(e) = std::fs::remove_file(&self.temporary) {
            eprintln!("could not remove {}: {e}", self.temporary.display());
        }
    }
}

impl Drop for DocumentWriter {
    fn drop(&mut self) {
        if let Some(zip) = self.zip.take() {
            // Has to close the file first, or Windows will not remove it.
            drop(zip);
            self.discard();
        }
    }
}

/// Reads documents without trusting them: whatever the file says, this returns valid data or
/// an error.
pub struct DocumentReader {
    zip: ZipArchive<BufReader<File>>,
    pub meta: Meta,
    tiles: std::vec::IntoIter<(usize, TileId)>,
}

impl DocumentReader {
    pub fn open(path: &Path) -> Result<Self, Error> {
        let mut zip = ZipArchive::new(BufReader::with_capacity(1 << 20, File::open(path)?))?;
        let meta = parse_meta(&mut zip)?;

        let (columns, rows) = meta.size.tile_counts();
        let mut tiles = Vec::new();
        for index in 0..zip.len() {
            let Some(name) = zip.name_for_index(index) else {
                continue;
            };
            let name = name?;
            if let Some(name) = name.strip_prefix("tiles/") {
                let id = parse_tile(name)
                    .filter(|id| meta.layers.owns_tiles(id.layer))
                    .filter(|id| id.coord.x < columns && id.coord.y < rows)
                    .ok_or_else(|| Error::Invalid(format!("unexpected tile {name}")))?;
                tiles.push((index, id));
            }
        }
        Ok(Self {
            zip,
            meta,
            tiles: tiles.into_iter(),
        })
    }

    pub fn tiles_left(&self) -> usize {
        self.tiles.len()
    }

    /// The next tile as premultiplied RGBA8, or `None` at the end.
    pub fn next_tile(&mut self) -> Result<Option<(TileId, Vec<u8>)>, Error> {
        let Some((index, id)) = self.tiles.next() else {
            return Ok(None);
        };
        let mut rgba = Vec::with_capacity(TILE_BYTES + 1);
        // One byte more than needed, to notice tiles that are too long. Reading to the end is
        // also what verifies the checksum.
        let mut entry = self.zip.by_index(index)?.take(TILE_BYTES as u64 + 1);
        entry
            .read_to_end(&mut rgba)
            .map_err(|e| Error::Invalid(format!("{id:?}: {e}")))?;
        if rgba.len() != TILE_BYTES {
            return Err(Error::Invalid(format!("{id:?} has the wrong size")));
        }
        Ok(Some((id, rgba)))
    }
}

fn parse_meta(zip: &mut ZipArchive<BufReader<File>>) -> Result<Meta, Error> {
    let mut text = Vec::new();
    zip.by_name("document.json")?
        .take(MAX_META_BYTES)
        .read_to_end(&mut text)?;
    let invalid = |e: serde_json::Error| Error::Invalid(e.to_string());
    // On its own first: the rest of a newer file may well not parse.
    let version: FileVersion = serde_json::from_slice(&text).map_err(invalid)?;
    if version.version > VERSION {
        return Err(Error::TooNew);
    }
    let meta: FileMeta = serde_json::from_slice(&text).map_err(invalid)?;
    Meta::try_from(meta)
}

/// What a document is like, without reading its pixels.
pub fn read_meta(path: &Path) -> Result<Meta, Error> {
    parse_meta(&mut ZipArchive::new(BufReader::new(File::open(path)?))?)
}

/// The picture of the whole document that is stored with it. Older files only have a small one.
pub fn read_preview(path: &Path, large: bool) -> Result<Picture, Error> {
    let mut zip = ZipArchive::new(BufReader::new(File::open(path)?))?;
    let name = if large && zip.index_for_name(LARGE).is_some() {
        LARGE
    } else {
        PREVIEW
    };
    let mut bytes = Vec::new();
    zip.by_name(name)?
        .take(MAX_PICTURE_BYTES)
        .read_to_end(&mut bytes)?;
    read_png(&bytes)
}

/// What was given to [`DocumentWriter::timelapse`], or `None` if there was nothing.
pub fn read_timelapse(path: &Path) -> Result<Option<Vec<u8>>, Error> {
    let mut zip = ZipArchive::new(BufReader::new(File::open(path)?))?;
    if zip.index_for_name(TIMELAPSE).is_none() {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    let entry = zip.by_name(TIMELAPSE)?;
    entry.take(MAX_TIMELAPSE_BYTES).read_to_end(&mut bytes)?;
    Ok(Some(bytes))
}

/// What was given to [`DocumentWriter::reference`], or `None` if there was nothing.
pub fn read_reference(path: &Path) -> Result<Option<Vec<u8>>, Error> {
    let mut zip = ZipArchive::new(BufReader::new(File::open(path)?))?;
    if zip.index_for_name(REFERENCE).is_none() {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    let entry = zip.by_name(REFERENCE)?;
    entry.take(MAX_PICTURE_BYTES).read_to_end(&mut bytes)?;
    Ok(Some(bytes))
}

#[derive(Deserialize)]
struct FileVersion {
    version: u32,
}

fn parse_tile(name: &str) -> Option<TileId> {
    let (layer, coord) = name.split_once('/')?;
    let (x, y) = coord.split_once('_')?;
    Some(TileId {
        layer: LayerId(layer.parse().ok()?),
        coord: TileCoord {
            x: x.parse().ok()?,
            y: y.parse().ok()?,
        },
    })
}

impl From<&Meta> for FileMeta {
    fn from(meta: &Meta) -> Self {
        let layers = &meta.layers;
        let is_flat = |l: &Layer| !l.is_folder() && l.mask.is_none();
        Self {
            version: if layers.layers().iter().all(is_flat) {
                FLAT_VERSION
            } else {
                VERSION
            },
            width: meta.size.width,
            height: meta.size.height,
            background: FileBackground {
                color: layers.background.color,
                visible: layers.background.visible,
            },
            layers: layers
                .layers()
                .iter()
                .map(|layer| FileLayer {
                    id: layer.id.0,
                    name: layer.name.clone(),
                    visible: layer.visible,
                    opacity: layer.opacity,
                    blend: layer.blend.key().into(),
                    clip: layer.clip,
                    lock_alpha: layer.lock_alpha,
                    folder: match layer.kind {
                        LayerKind::Paint => None,
                        LayerKind::Folder { open, through } => Some(FileFolder { open, through }),
                    },
                    parent: layer.parent.map(|parent| parent.0),
                    mask: layer.mask.map(|mask| FileMask {
                        id: mask.id.0,
                        on: mask.on,
                    }),
                    text: layer.text.as_deref().and_then(crate::text::to_file),
                })
                .collect(),
            active: layers.active().id.0,
            note: meta.note.clone(),
            painted: meta.painted,
        }
    }
}

impl TryFrom<FileMeta> for Meta {
    type Error = Error;

    fn try_from(file: FileMeta) -> Result<Self, Error> {
        let invalid = |what: &str| Error::Invalid(what.into());
        let sides = 1..=MAX_SIDE;
        if !sides.contains(&file.width) || !sides.contains(&file.height) {
            return Err(invalid("impossible canvas size"));
        }
        let color = file.background.color;
        if !color.iter().all(|v| (0.0..=1.0).contains(v)) {
            return Err(invalid("impossible background colour"));
        }
        let mut layers = Vec::new();
        for layer in file.layers {
            let text = layer.text.filter(|_| layer.folder.is_none());
            layers.push(Layer {
                id: LayerId(layer.id),
                name: layer.name,
                visible: layer.visible,
                opacity: layer.opacity,
                blend: BlendMode::from_key(&layer.blend)
                    .ok_or_else(|| invalid("unknown blend mode"))?,
                clip: layer.clip,
                lock_alpha: layer.lock_alpha,
                kind: match layer.folder {
                    None => LayerKind::Paint,
                    Some(FileFolder { open, through }) => LayerKind::Folder { open, through },
                },
                parent: layer.parent.map(LayerId),
                mask: layer.mask.map(|mask| Mask {
                    id: LayerId(mask.id),
                    on: mask.on,
                }),
                text: text.and_then(crate::text::from_file).map(Arc::new),
            });
        }
        let background = Background {
            color,
            visible: file.background.visible,
        };
        let layers = LayerStack::from_parts(background, layers, LayerId(file.active))
            .ok_or_else(|| invalid("impossible layers"))?;
        Ok(Self {
            size: CanvasSize::new(file.width, file.height),
            layers,
            note: file.note,
            painted: file.painted,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// A directory that is gone after the test.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("i-create-{}-{name}", std::process::id()));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn document(layers: usize) -> (Meta, HashMap<TileId, Vec<u8>>) {
        let mut stack = LayerStack::default();
        while stack.layers().len() < layers {
            stack.add();
        }
        stack.background.color = [0.1, 1.0 / 3.0, 0.7];
        let ids: Vec<_> = stack.layers().iter().map(|l| l.id).collect();
        let mut tiles = HashMap::new();
        for (i, &id) in ids.iter().enumerate() {
            let layer = stack.get_mut(id).unwrap();
            layer.name = format!("Ebene \"{i}\" \u{1F3A8}");
            layer.opacity = 1.0 / (i + 1) as f32;
            layer.blend = BlendMode::ALL[i % BlendMode::ALL.len()];
            (layer.clip, layer.visible, layer.lock_alpha) = (i % 3 == 1, i % 4 != 2, i % 5 == 3);
            for x in 0..3 {
                let coord = TileCoord { x, y: i as u32 % 2 };
                let mut seed = (i * 3) as u32 + x + 1;
                let rgba = (0..TILE_BYTES).map(|_| {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    (seed >> 24) as u8
                });
                tiles.insert(TileId { layer: id, coord }, rgba.collect());
            }
        }
        stack.select(ids[layers / 2]);
        let meta = Meta {
            size: CanvasSize::new(700, 400),
            layers: stack,
            note: Some("hello".into()),
            painted: 4321,
        };
        (meta, tiles)
    }

    fn save(path: &Path, meta: &Meta, tiles: &HashMap<TileId, Vec<u8>>) {
        let preview = Picture {
            width: 2,
            height: 1,
            rgba: vec![255; 8],
        };
        let mut writer = DocumentWriter::create(path, meta, &preview, None).unwrap();
        for (id, rgba) in tiles {
            writer.tile(*id, rgba).unwrap();
        }
        writer.finish().unwrap();
    }

    fn load(path: &Path) -> Result<(Meta, HashMap<TileId, Vec<u8>>), Error> {
        let mut reader = DocumentReader::open(path)?;
        let mut tiles = HashMap::new();
        while let Some((id, rgba)) = reader.next_tile()? {
            tiles.insert(id, rgba);
        }
        Ok((reader.meta, tiles))
    }

    #[test]
    fn twenty_layers_survive_unchanged() {
        let folder = Folder::new("round-trip");
        let path = folder.0.join("picture.icreate");
        let (meta, mut tiles) = document(20);
        save(&path, &meta, &tiles);
        assert!(load(&path).unwrap() == (meta.clone(), tiles.clone()));
        // Saving again replaces the file, and leaves out what is empty.
        let empty = *tiles.keys().next().unwrap();
        tiles.insert(empty, vec![0; TILE_BYTES]);
        save(&path, &meta, &tiles);
        tiles.remove(&empty);
        assert!(load(&path).unwrap() == (meta, tiles));
        assert_eq!(std::fs::read_dir(&folder.0).unwrap().count(), 1);
    }

    fn json(path: &Path) -> String {
        let mut zip = ZipArchive::new(File::open(path).unwrap()).unwrap();
        let mut text = String::new();
        let mut entry = zip.by_name("document.json").unwrap();
        entry.read_to_string(&mut text).unwrap();
        text
    }

    #[test]
    fn text_survives_and_older_versions_still_read_it() {
        let folder = Folder::new("text");
        let path = folder.0.join("picture.icreate");
        let (mut meta, tiles) = document(2);
        let id = meta.layers.layers()[0].id;
        let text = core_engine::TextBlock {
            content: "Hello\nñ".into(),
            ..Default::default()
        };
        meta.layers.get_mut(id).unwrap().text = Some(Arc::new(text));
        save(&path, &meta, &tiles);
        let written = json(&path);
        assert!(written.contains("\"version\": 1,"));
        assert!(load(&path).unwrap() == (meta.clone(), tiles.clone()));

        // One that makes no sense is no reason to lose the drawing.
        let mut file: serde_json::Value = serde_json::from_str(&written).unwrap();
        file["layers"][0]["text"]["size"] = "large".into();
        let file: FileMeta = serde_json::from_value(file).unwrap();
        let read = Meta::try_from(file).unwrap();
        meta.layers.get_mut(id).unwrap().text = None;
        assert!(read == meta);
    }

    #[test]
    fn folders_and_masks_survive_and_older_versions_refuse_them() {
        let folder = Folder::new("folders");
        let path = folder.0.join("picture.icreate");
        let (meta, tiles) = document(3);
        save(&path, &meta, &tiles);
        // Just as before there were any, so that older versions can read it.
        let text = json(&path);
        assert!(text.contains("\"version\": 1,"));
        for new in ["folder", "parent", "mask"] {
            assert!(!text.contains(new), "{new}");
        }

        type Tiles = HashMap<TileId, Vec<u8>>;
        let with = |change: &dyn Fn(&mut LayerStack, &mut Tiles)| {
            let (mut meta, mut tiles) = (meta.clone(), tiles.clone());
            change(&mut meta.layers, &mut tiles);
            meta.layers.select(meta.layers.active().id);
            save(&path, &meta, &tiles);
            assert!(json(&path).contains("\"version\": 2,"));
            assert!(load(&path).unwrap() == (meta, tiles));
        };
        with(&|layers, _| {
            layers.add_folder();
        });
        with(&|layers, tiles| {
            let id = layers.active().id;
            let layer = layers.add_mask(id).unwrap();
            let coord = TileCoord { x: 1, y: 0 };
            tiles.insert(
                TileId { layer, coord },
                [0, 0, 0, 90].repeat(TILE_BYTES / 4),
            );
            layers.get_mut(id).unwrap().mask.as_mut().unwrap().on = false;
        });
        with(&|layers, _| {
            let outer = layers.add_folder().unwrap();
            layers.add();
            let inner = layers.add_folder().unwrap();
            layers.add();
            layers.open_folder(inner, false);
            layers.add_mask(outer);
            layers.get_mut(outer).unwrap().kind = LayerKind::Folder {
                open: true,
                through: false,
            };
        });
    }

    #[test]
    fn details_and_previews_are_read_on_their_own() {
        let folder = Folder::new("previews");
        let path = folder.0.join("picture.icreate");
        let (meta, _) = document(3);
        let picture = |width: u32, value: u8| Picture {
            width,
            height: 2,
            rgba: vec![value; width as usize * 8],
        };
        let (small, large) = (picture(3, 255), picture(9, 80));
        let width = |large| read_preview(&path, large).unwrap().width;
        for (given, expected) in [(None, 3), (Some(&large), 9)] {
            let writer = DocumentWriter::create(&path, &meta, &small, given).unwrap();
            writer.finish().unwrap();
            assert_eq!((width(false), width(true)), (3, expected));
        }
        assert_eq!(read_preview(&path, true).unwrap().rgba, large.rgba);
        assert_eq!(read_preview(&path, false).unwrap().rgba, small.rgba);
        assert!(read_meta(&path).unwrap() == meta);
    }

    #[test]
    fn an_abandoned_save_keeps_the_old_file() {
        let folder = Folder::new("abandoned");
        let path = folder.0.join("picture.icreate");
        let (meta, tiles) = document(2);
        save(&path, &meta, &tiles);
        let (other, _) = document(3);
        let preview = Picture {
            width: 1,
            height: 1,
            rgba: vec![0; 4],
        };
        drop(DocumentWriter::create(&path, &other, &preview, None).unwrap());
        assert!(load(&path).unwrap() == (meta, tiles));
        assert_eq!(std::fs::read_dir(&folder.0).unwrap().count(), 1);
    }

    #[test]
    fn damaged_files_give_errors_and_never_wrong_pixels() {
        let folder = Folder::new("damaged");
        let path = folder.0.join("picture.icreate");
        let (meta, tiles) = document(2);
        save(&path, &meta, &tiles);
        let good = std::fs::read(&path).unwrap();
        for i in 0..200 {
            let mut bad = good.clone();
            let at = good.len() / 200 * i + i % 7;
            if i % 2 == 0 {
                bad[at] ^= 0x55;
            } else {
                bad.truncate(at);
            }
            std::fs::write(&path, &bad).unwrap();
            if let Ok((_, loaded)) = load(&path) {
                for (id, rgba) in loaded {
                    assert!(tiles[&id] == rgba, "damage at {at} went unnoticed");
                }
            }
        }
    }

    #[test]
    fn impossible_contents_are_refused() {
        let folder = Folder::new("impossible");
        let path = folder.0.join("picture.icreate");
        let write = |json: &str, tile: Option<(&str, usize)>| {
            let mut zip = ZipWriter::new(File::create(&path).unwrap());
            let options = SimpleFileOptions::default();
            zip.start_file("document.json", options).unwrap();
            zip.write_all(json.as_bytes()).unwrap();
            if let Some((name, size)) = tile {
                zip.start_file(name, options).unwrap();
                zip.write_all(&vec![1; size]).unwrap();
            }
            zip.finish().unwrap();
        };
        let json = r#"{"version":1,"width":300,"height":300,"active":1,
            "background":{"color":[1,1,1],"visible":true},
            "layers":[{"id":1,"name":"a","visible":true,"opacity":1,"blend":"normal"}]}"#;
        write(json, Some(("tiles/1/1_1", TILE_BYTES)));
        assert_eq!(load(&path).unwrap().1.len(), 1);

        write(&json.replace(r#""version":1"#, r#""version":3"#), None);
        assert!(matches!(load(&path), Err(Error::TooNew)));
        for (from, to) in [
            (r#""width":300"#, r#""width":0"#),
            (r#""width":300"#, r#""width":4000000000"#),
            (r#""opacity":1"#, r#""opacity":7"#),
            (r#""blend":"normal""#, r#""blend":"x""#),
            (r#""active":1"#, r#""active":2"#),
            ("[1,1,1]", "[1,1,9]"),
            ("[1,1,1]", "[1,1"),
        ] {
            write(&json.replace(from, to), None);
            assert!(matches!(load(&path), Err(Error::Invalid(_))), "{to}");
        }
        for (name, size) in [
            ("tiles/2/0_0", TILE_BYTES),
            ("tiles/1/2_0", TILE_BYTES),
            ("tiles/1/x_0", TILE_BYTES),
            ("tiles/1/0_0", TILE_BYTES - 1),
            ("tiles/1/0_0", TILE_BYTES + 1),
        ] {
            write(json, Some((name, size)));
            assert!(
                matches!(load(&path), Err(Error::Invalid(_))),
                "{name} {size}"
            );
        }

        let layer = r#""visible":true,"opacity":1,"blend":"normal""#;
        let folder = r#""folder":{"open":true,"through":true}"#;
        let json = json.replace("\"version\":1", "\"version\":2");
        let json = json.replace(
            "}]}",
            &format!(r#","parent":2,"mask":{{"id":3,"on":true}}}},{{"id":2,"name":"b",{layer},{folder}}}]}}"#),
        );
        write(&json, Some(("tiles/3/1_1", TILE_BYTES)));
        assert_eq!(load(&path).unwrap().1.len(), 1);
        // A folder has no paint.
        write(&json, Some(("tiles/2/1_1", TILE_BYTES)));
        assert!(matches!(load(&path), Err(Error::Invalid(_))));
        for (from, to) in [
            (r#""parent":2"#, r#""parent":1"#),
            (r#""parent":2"#, r#""parent":4"#),
            (r#""parent":2"#, r#""parent":-1"#),
            (r#""parent":2"#, r#""parent":2,"parent":2"#),
            (folder, r#""lock_alpha":true"#),
            (folder, r#""folder":{"open":true}"#),
            (folder, &format!("{folder},\"parent\":2")),
            (folder, &format!("{folder},\"parent\":1")),
            (r#""mask":{"id":3"#, r#""mask":{"id":1"#),
            (r#""mask":{"id":3"#, r#""mask":{"id":2"#),
            (r#""mask":{"id":3"#, r#""mask":{"id":4294967295"#),
        ] {
            assert!(json.contains(from));
            write(&json.replace(from, to), None);
            assert!(matches!(load(&path), Err(Error::Invalid(_))), "{to}");
        }
        std::fs::write(&path, b"not a zip file").unwrap();
        assert!(load(&path).is_err());
    }
}
