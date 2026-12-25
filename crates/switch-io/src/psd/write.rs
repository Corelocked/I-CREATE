use super::pack::pack;
use super::{PAPER, key_of};
use core_engine::{
    BlendMode, CanvasSize, LayerId, LayerKind, LayerStack, TILE_SIZE, TileCoord, TileId,
};
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

const LINE_BYTES: usize = TILE_SIZE as usize * 4;
const TILE_BYTES: usize = LINE_BYTES * TILE_SIZE as usize;
/// Other programs give up on more.
const MAX_FILE: u64 = i32::MAX as u64;
const MAX_SIDE: u32 = 30_000;
const TOO_LARGE: &str = "it is too large for a Photoshop file. Merge layers, or make it smaller";
const PACKED: u16 = 1;
/// Pixels per inch, for programs that want to know how large it is on paper.
const RESOLUTION: u32 = 72;

/// The channels of a tile: how opaque it is, red, green, blue.
const CHANNELS: usize = 4;

#[derive(Clone, Copy)]
struct Packed {
    /// Where each channel starts: the length of its rows, and then these.
    at: [u64; CHANNELS],
}

/// Writes drawings that Photoshop can open.
///
/// Tiles may come in any order and are packed right away, into a file of their own. The drawing
/// is put together from that in the end, so only a row of tiles is ever in memory. It is
/// written next to the target and replaces it only once it is complete.
pub struct Writer {
    size: CanvasSize,
    layers: LayerStack,
    /// `None` once finished.
    spool: Option<BufWriter<File>>,
    spooled: u64,
    tiles: HashMap<TileId, Packed>,
    /// The length of all rows of the finished picture, one channel after the other.
    picture: Vec<u16>,
    target: PathBuf,
}

fn beside(target: &Path, ending: &str) -> PathBuf {
    let mut name = target.file_name().unwrap_or_default().to_owned();
    name.push(ending);
    target.with_file_name(name)
}

/// The colour itself, however transparent it is.
fn straight(value: u8, alpha: u8) -> u8 {
    match alpha {
        0 => 0,
        255 => value,
        a => ((value as u32 * 255 + a as u32 / 2) / a as u32).min(255) as u8,
    }
}

impl Writer {
    /// `picture` shows the whole drawing as RGBA8, not premultiplied.
    pub fn create(
        target: &Path,
        size: CanvasSize,
        layers: LayerStack,
        picture: &[u8],
    ) -> io::Result<Self> {
        assert_eq!(
            picture.len() as u64,
            size.width as u64 * size.height as u64 * 4
        );
        if size.width.max(size.height) > MAX_SIDE {
            return Err(io::Error::other(TOO_LARGE));
        }
        let file = File::options()
            .create(true)
            .truncate(true)
            .read(true)
            .write(true)
            .open(beside(target, ".parts"))?;
        let mut writer = Self {
            size,
            layers,
            spool: Some(BufWriter::with_capacity(1 << 18, file)),
            spooled: 0,
            tiles: HashMap::new(),
            picture: Vec::new(),
            target: target.to_owned(),
        };
        writer.spool_picture(picture)?;
        Ok(writer)
    }

    fn spool(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.spooled += bytes.len() as u64;
        let spool = self.spool.as_mut().expect("only `finish` takes it");
        spool.write_all(bytes)
    }

    fn has_paper(&self) -> bool {
        self.layers.background.visible
    }

    fn spool_picture(&mut self, picture: &[u8]) -> io::Result<()> {
        let channels = if self.has_paper() { 3 } else { 4 };
        let (mut row, mut packed) = (Vec::new(), Vec::new());
        for channel in 0..channels {
            for line in picture.chunks_exact(self.size.width as usize * 4) {
                let pixels = line.as_chunks::<4>().0.iter();
                row.clear();
                row.extend(pixels.map(|pixel| match (channel, pixel[3]) {
                    (3, a) => a,
                    (_, 255) => pixel[channel],
                    // This is how it looks on white, which is what others expect here.
                    (_, a) => {
                        let ink = (255 - pixel[channel] as u32) * a as u32;
                        255 - ((ink + 127) / 255) as u8
                    }
                }));
                packed.clear();
                pack(&row, &mut packed);
                self.picture.push(packed.len() as u16);
                self.spool(&packed)?;
            }
        }
        Ok(())
    }

    /// How much of a tile is on the canvas.
    fn tile_size(&self, coord: TileCoord) -> (usize, usize) {
        let [x, y] = coord.origin();
        let side = |all: u32, start| all.saturating_sub(start).min(TILE_SIZE) as usize;
        (side(self.size.width, x), side(self.size.height, y))
    }

    /// `rgba` is premultiplied. Empty tiles are left out.
    pub fn tile(&mut self, id: TileId, rgba: &[u8]) -> io::Result<()> {
        assert_eq!(rgba.len(), TILE_BYTES);
        let (width, height) = self.tile_size(id.coord);
        if width == 0 || height == 0 || rgba.iter().all(|&v| v == 0) {
            return Ok(());
        }
        let mut layers = self.layers.layers().iter();
        let is_mask = layers.any(|l| l.mask.is_some_and(|mask| mask.id == id.layer));
        let mut at = [0; CHANNELS];
        let mut row = vec![0; width];
        for (channel, at) in at
            .iter_mut()
            .enumerate()
            .take(if is_mask { 1 } else { CHANNELS })
        {
            let (mut lengths, mut packed) = (Vec::new(), Vec::new());
            for line in rgba.as_chunks::<LINE_BYTES>().0.iter().take(height) {
                for (value, pixel) in row.iter_mut().zip(line.as_chunks::<4>().0) {
                    *value = match channel {
                        0 if is_mask => 255 - pixel[3],
                        0 => pixel[3],
                        color => straight(pixel[color - 1], pixel[3]),
                    };
                }
                let before = packed.len();
                pack(&row, &mut packed);
                lengths.extend(((packed.len() - before) as u16).to_be_bytes());
            }
            *at = self.spooled;
            self.spool(&lengths)?;
            self.spool(&packed)?;
        }
        self.tiles.insert(id, Packed { at });
        Ok(())
    }

    pub fn finish(mut self) -> io::Result<()> {
        let spool = self.spool.take().expect("only `finish` takes it");
        let written = self.put_together(spool);
        if written.is_err() {
            // The first error is the one that matters.
            let _ = std::fs::remove_file(beside(&self.target, ".saving"));
        }
        let _ = std::fs::remove_file(beside(&self.target, ".parts"));
        written
    }

    fn put_together(&self, spool: BufWriter<File>) -> io::Result<()> {
        let spool = spool.into_inner().map_err(|e| e.into_error())?;
        let mut spool = BufReader::with_capacity(1 << 16, spool);
        let temporary = beside(&self.target, ".saving");
        let file = File::create(&temporary)?;
        let mut out = Output {
            file: BufWriter::with_capacity(1 << 18, file),
            position: 0,
        };
        self.head(&mut out)?;
        self.all_layers(&mut out, &mut spool)?;
        out.u16(PACKED)?;
        for length in &self.picture {
            out.u16(*length)?;
        }
        spool.seek(SeekFrom::Start(0))?;
        let size = self.picture.iter().map(|&length| length as u64).sum();
        let copied = io::copy(&mut spool.take(size), &mut out)?;
        if copied != size {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        out.check()?;
        let file = out.file.into_inner().map_err(|e| e.into_error())?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temporary, &self.target)
    }

    fn head(&self, out: &mut Output) -> io::Result<()> {
        out.write_all(b"8BPS\0\x01\0\0\0\0\0\0")?;
        out.u16(if self.has_paper() { 3 } else { 4 })?;
        out.u32(self.size.height)?;
        out.u32(self.size.width)?;
        // Bits, and that it is RGB.
        out.u16(8)?;
        out.u16(3)?;
        out.u32(0)?;

        let mut resolution = Vec::new();
        for _ in 0..2 {
            resolution.extend((RESOLUTION << 16).to_be_bytes());
            // Per inch, and to be shown in inches.
            resolution.extend([0, 1, 0, 1]);
        }
        // The picture at the end shows the drawing. Then who wrote it, and who can read it.
        let mut version = vec![0, 0, 0, 1, 1];
        for _ in 0..2 {
            version.extend(unicode("iCreate"));
        }
        version.extend([0, 0, 0, 1]);
        out.section(|out| {
            for (id, bytes) in [(1005, &resolution), (1057, &version)] {
                out.write_all(b"8BIM")?;
                out.u16(id)?;
                out.u16(0)?;
                out.u32(bytes.len() as u32)?;
                out.write_all(bytes)?;
                out.pad(2, bytes.len())?;
            }
            Ok(())
        })
    }

    fn all_layers(&self, out: &mut Output, spool: &mut (impl Read + Seek)) -> io::Result<()> {
        let entries = self.entries();
        out.section(|out| {
            out.section(|out| {
                let start = out.position;
                let count = entries.len() as i16;
                // Negative, as the picture at the end has a channel for how opaque it is.
                let count = if self.has_paper() { count } else { -count };
                out.write_all(&count.to_be_bytes())?;
                let mut places = Vec::new();
                for entry in &entries {
                    places.push(self.record(out, entry)?);
                }
                for (entry, places) in entries.iter().zip(places) {
                    for (channel, place) in entry.channels.iter().zip(places) {
                        out.check()?;
                        let start = out.position;
                        self.channel(out, spool, entry, channel)?;
                        out.patch(place, (out.position - start) as u32)?;
                    }
                }
                out.pad(4, (out.position - start) as usize)
            })?;
            // Nothing about how masks are shown.
            out.u32(0)
        })
    }

    /// The part of the canvas where a layer or mask has tiles.
    fn area(&self, layer: LayerId) -> Area {
        let mut coords = self.tiles.keys().filter(|id| id.layer == layer);
        let Some(first) = coords.next() else {
            return Area::default();
        };
        let start = Area {
            left: first.coord.x,
            top: first.coord.y,
            right: first.coord.x + 1,
            bottom: first.coord.y + 1,
        };
        coords.fold(start, |area, TileId { coord, .. }| Area {
            left: area.left.min(coord.x),
            top: area.top.min(coord.y),
            right: area.right.max(coord.x + 1),
            bottom: area.bottom.max(coord.y + 1),
        })
    }

    /// Everything that gets a record, bottom first.
    fn entries(&self) -> Vec<Entry> {
        let layers = &self.layers;
        let mut entries = Vec::new();
        let start = |entries: &mut Vec<Entry>| {
            entries.push(Entry {
                folder: Some(Folder::Start),
                ..Entry::named("</Layer group>")
            });
        };
        if self.has_paper() {
            let (columns, rows) = self.size.tile_counts();
            entries.push(Entry {
                area: Area {
                    left: 0,
                    top: 0,
                    right: columns,
                    bottom: rows,
                },
                channels: (0..3).map(|color| (color, Pixels::Paper)).collect(),
                lock_alpha: true,
                ..Entry::named(PAPER)
            });
        }
        for (index, layer) in layers.layers().iter().enumerate() {
            // The folders that begin right below this one, from the outside.
            let begins = |folder: &&core_engine::Layer| {
                let folder = layers.index_of(folder.id).expect("it is in there");
                layers.range(folder).start == index
            };
            let around = layers.ancestors(layer.id).filter(begins).count();
            let is_empty_folder = layer.is_folder() && layers.range(index).len() == 1;
            for _ in 0..around + is_empty_folder as usize {
                start(&mut entries);
            }
            let folder = match layer.kind {
                LayerKind::Paint => None,
                LayerKind::Folder { open, .. } => Some(Folder::End {
                    open,
                    through: layers.is_through(index),
                }),
            };
            let mut channels: Vec<_> = (-1..3).map(|id| (id, Pixels::Tiles(layer.id))).collect();
            let mask = layer.mask.map(|mask| {
                channels.push((-2, Pixels::Tiles(mask.id)));
                (self.area(mask.id), mask.on)
            });
            entries.push(Entry {
                area: self.area(layer.id),
                channels,
                blend: layer.blend,
                opacity: (layer.opacity * 255.0).round() as u8,
                clip: layers.is_clipped(index),
                visible: layer.visible,
                lock_alpha: layer.lock_alpha,
                mask,
                folder,
                name: layer.name.clone(),
            });
        }
        entries
    }

    /// Returns where the length of each channel has to be filled in.
    fn record(&self, out: &mut Output, entry: &Entry) -> io::Result<Vec<u64>> {
        self.write_area(out, &entry.area)?;
        out.u16(entry.channels.len() as u16)?;
        let mut places = Vec::new();
        for (id, _) in &entry.channels {
            out.write_all(&id.to_be_bytes())?;
            places.push(out.position);
            out.u32(0)?;
        }
        let through = matches!(entry.folder, Some(Folder::End { through: true, .. }));
        let blend = if through {
            b"pass"
        } else {
            key_of(entry.blend)
        };
        out.write_all(b"8BIM")?;
        out.write_all(blend)?;
        // Of the flags, 8 says that 16 means something: that there are no pixels.
        let flags = entry.lock_alpha as u8
            | (!entry.visible as u8) << 1
            | 8
            | (entry.folder.is_some() as u8) << 4;
        out.write_all(&[entry.opacity, entry.clip as u8, flags, 0])?;
        out.section(|out| {
            out.section(|out| {
                if let Some((area, on)) = &entry.mask {
                    self.write_area(out, area)?;
                    out.write_all(&[255, (!on as u8) << 1, 0, 0])?;
                }
                Ok(())
            })?;
            // No blending ranges.
            out.u32(0)?;
            let short: Vec<u8> = (entry.name.chars().take(60))
                .map(|c| if c.is_ascii() { c as u8 } else { b'_' })
                .collect();
            out.write_all(&[short.len() as u8])?;
            out.write_all(&short)?;
            out.pad(4, short.len() + 1)?;
            out.setting(b"luni", &unicode(&entry.name))?;
            let mut section = Vec::new();
            match entry.folder {
                Some(Folder::Start) => section.extend([0, 0, 0, 3]),
                Some(Folder::End { open, .. }) => {
                    section.extend([0, 0, 0, if open { 1 } else { 2 }]);
                    section.extend(b"8BIM");
                    section.extend(blend);
                }
                None => {}
            }
            if !section.is_empty() {
                out.setting(b"lsct", &section)?;
            }
            if entry.lock_alpha {
                out.setting(b"lspf", &[0, 0, 0, 1])?;
            }
            Ok(())
        })?;
        Ok(places)
    }

    /// In pixels, up to the edges of the canvas.
    fn write_area(&self, out: &mut Output, area: &Area) -> io::Result<()> {
        out.u32(area.top * TILE_SIZE)?;
        out.u32(area.left * TILE_SIZE)?;
        out.u32((area.bottom * TILE_SIZE).min(self.size.height))?;
        out.u32((area.right * TILE_SIZE).min(self.size.width))
    }

    fn channel(
        &self,
        out: &mut Output,
        spool: &mut (impl Read + Seek),
        entry: &Entry,
        (id, pixels): &(i16, Pixels),
    ) -> io::Result<()> {
        let area = match pixels {
            Pixels::Tiles(layer) if *id == -2 => self.area(*layer),
            _ => entry.area,
        };
        if area == Area::default() {
            return out.u16(0);
        }
        out.u16(PACKED)?;
        let height = (area.bottom * TILE_SIZE).min(self.size.height) - area.top * TILE_SIZE;
        let table = out.position;
        out.write_all(&vec![0; height as usize * 2])?;
        let mut lengths = Vec::new();
        for y in area.top..area.bottom {
            let coords = (area.left..area.right).map(|x| TileCoord { x, y });
            let tiles = coords.map(|coord| self.read_part(spool, coord, *id, pixels));
            let tiles = tiles.collect::<io::Result<Vec<_>>>()?;
            for row in 0..self.tile_size(TileCoord { x: 0, y }).1 {
                let before = out.position;
                for tile in &tiles {
                    out.write_all(tile.row(row))?;
                }
                lengths.extend(((out.position - before) as u16).to_be_bytes());
            }
        }
        let end = out.position;
        out.file.seek(SeekFrom::Start(table))?;
        out.file.write_all(&lengths)?;
        out.file.seek(SeekFrom::Start(end))?;
        Ok(())
    }

    /// One channel of a tile.
    fn read_part(
        &self,
        spool: &mut (impl Read + Seek),
        coord: TileCoord,
        id: i16,
        pixels: &Pixels,
    ) -> io::Result<Part> {
        let (width, height) = self.tile_size(coord);
        let layer = match pixels {
            Pixels::Tiles(layer) => *layer,
            Pixels::Paper => {
                let value = self.layers.background.color[id as usize];
                return Ok(Part::plain((value * 255.0).round() as u8, width));
            }
        };
        let Some(packed) = self.tiles.get(&TileId { layer, coord }) else {
            return Ok(Part::plain(if id == -2 { 255 } else { 0 }, width));
        };
        let channel = if id == -2 { 0 } else { (id + 1) as usize };
        spool.seek(SeekFrom::Start(packed.at[channel]))?;
        let mut lengths = vec![0; height * 2];
        spool.read_exact(&mut lengths)?;
        let mut ends = Vec::with_capacity(height);
        let mut end = 0;
        for length in lengths.as_chunks::<2>().0 {
            end += u16::from_be_bytes(*length) as usize;
            ends.push(end);
        }
        let mut packed = vec![0; end];
        spool.read_exact(&mut packed)?;
        Ok(Part { ends, packed })
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        if let Some(spool) = self.spool.take() {
            // Has to close the file first, or Windows will not remove it.
            drop(spool);
            let _ = std::fs::remove_file(beside(&self.target, ".parts"));
        }
    }
}

/// Rows that are packed already.
struct Part {
    /// Where each ends. If there are none, all are the same.
    ends: Vec<usize>,
    packed: Vec<u8>,
}

impl Part {
    fn plain(value: u8, width: usize) -> Self {
        let mut packed = Vec::new();
        pack(&vec![value; width], &mut packed);
        Self {
            ends: Vec::new(),
            packed,
        }
    }

    fn row(&self, row: usize) -> &[u8] {
        let Some(&end) = self.ends.get(row) else {
            return &self.packed;
        };
        let start = row.checked_sub(1).map_or(0, |before| self.ends[before]);
        &self.packed[start..end]
    }
}

/// In tiles.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Area {
    left: u32,
    top: u32,
    right: u32,
    bottom: u32,
}

#[derive(Clone, Copy)]
enum Pixels {
    /// Of a layer or mask.
    Tiles(LayerId),
    Paper,
}

#[derive(Clone, Copy)]
enum Folder {
    Start,
    End { open: bool, through: bool },
}

/// What a record says.
struct Entry {
    area: Area,
    channels: Vec<(i16, Pixels)>,
    blend: BlendMode,
    opacity: u8,
    clip: bool,
    visible: bool,
    lock_alpha: bool,
    /// Where it is, and whether it is on.
    mask: Option<(Area, bool)>,
    folder: Option<Folder>,
    name: String,
}

impl Entry {
    fn named(name: &str) -> Self {
        Self {
            area: Area::default(),
            // They have to be there, even if there is nothing in them.
            channels: (-1..3).map(|id| (id, Pixels::Paper)).collect(),
            blend: BlendMode::Normal,
            opacity: 255,
            clip: false,
            visible: true,
            lock_alpha: false,
            mask: None,
            folder: None,
            name: name.into(),
        }
    }
}

/// The number of characters in UTF-16, and then these.
fn unicode(text: &str) -> Vec<u8> {
    let units: Vec<u16> = text.encode_utf16().take(255).collect();
    let mut bytes = (units.len() as u32).to_be_bytes().to_vec();
    bytes.extend(units.iter().flat_map(|unit| unit.to_be_bytes()));
    bytes
}

/// A file whose lengths are only known later.
struct Output {
    file: BufWriter<File>,
    position: u64,
}

impl Output {
    fn u16(&mut self, value: u16) -> io::Result<()> {
        self.write_all(&value.to_be_bytes())
    }

    fn u32(&mut self, value: u32) -> io::Result<()> {
        self.write_all(&value.to_be_bytes())
    }

    fn check(&self) -> io::Result<()> {
        if self.position > MAX_FILE {
            return Err(io::Error::other(TOO_LARGE));
        }
        Ok(())
    }

    fn patch(&mut self, place: u64, value: u32) -> io::Result<()> {
        self.file.seek(SeekFrom::Start(place))?;
        self.file.write_all(&value.to_be_bytes())?;
        self.file.seek(SeekFrom::Start(self.position))?;
        Ok(())
    }

    /// Something after its length.
    fn section<T>(&mut self, write: impl FnOnce(&mut Self) -> io::Result<T>) -> io::Result<T> {
        let place = self.position;
        self.u32(0)?;
        let written = write(self)?;
        let length = self.position - place - 4;
        // Cut off if it is too long, but then the whole file is.
        self.patch(place, length as u32)?;
        Ok(written)
    }

    fn setting(&mut self, key: &[u8; 4], bytes: &[u8]) -> io::Result<()> {
        self.write_all(b"8BIM")?;
        self.write_all(key)?;
        self.u32(bytes.len().next_multiple_of(4) as u32)?;
        self.write_all(bytes)?;
        self.pad(4, bytes.len())
    }

    /// Fill up to a multiple of `to`.
    fn pad(&mut self, to: usize, length: usize) -> io::Result<()> {
        let missing = length.next_multiple_of(to) - length;
        self.write_all(&[0; 4][..missing])
    }
}

impl Write for Output {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let count = self.file.write(bytes)?;
        self.position += count as u64;
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}
