use super::flat::{Alpha, Colors};
use super::plan::{Bottom, LeftOut, Plan, What, flat_plan, plan};
use super::records::{Area, Channel, File, Kind, Mode, Record};
use super::rows::{Rows, Shape};
use core_engine::{CanvasSize, LayerId, LayerStack, TILE_SIZE, TileCoord, TileId};
use std::fmt;
use std::io::{self, Read, Seek};
use std::sync::atomic::{AtomicBool, Ordering};

const TILE_BYTES: usize = (TILE_SIZE * TILE_SIZE * 4) as usize;

/// Why a drawing cannot be read.
#[derive(Debug)]
pub enum Problem {
    WrongKind,
    Damaged,
    /// Larger than a canvas can be, with its width and height.
    TooLarge(u32, u32),
    /// A kind that cannot be read, and that has nothing else to offer.
    Unsupported(&'static str),
    /// Nobody needs it any more.
    Stopped,
    Io(io::Error),
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Problem::WrongKind => f.write_str("this is not a Photoshop file"),
            Problem::Damaged => f.write_str("the file is damaged"),
            Problem::TooLarge(width, height) => write!(
                f,
                "it has {width} x {height} pixels, which is more than a canvas can have"
            ),
            Problem::Unsupported(what) => write!(
                f,
                "it is {what}, and there is no finished picture in it. In Photoshop, save it \
                 with \"Maximize compatibility\""
            ),
            Problem::Stopped => f.write_str("it is not needed any more"),
            Problem::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for Problem {}

impl From<io::Error> for Problem {
    fn from(e: io::Error) -> Self {
        match e.kind() {
            // That is how the end of the file, or packed data that make no sense, get here.
            io::ErrorKind::UnexpectedEof
            | io::ErrorKind::InvalidData
            | io::ErrorKind::InvalidInput => Problem::Damaged,
            _ => Problem::Io(e),
        }
    }
}

pub struct Limits<'a> {
    /// The most pixels either way.
    pub side: u32,
    pub stop: &'a AtomicBool,
}

impl Limits<'_> {
    fn check(&self) -> Result<(), Problem> {
        if self.stop.load(Ordering::Relaxed) {
            return Err(Problem::Stopped);
        }
        Ok(())
    }
}

type Put<'a> = dyn FnMut(TileId, &[u8]) -> Result<(), Problem> + 'a;

/// A file from Photoshop, as the layers it becomes here.
pub struct Drawing<'a, R> {
    pub size: CanvasSize,
    pub layers: LayerStack,
    /// Complete once all tiles are read.
    pub left_out: LeftOut,
    parts: Vec<(LayerId, What)>,
    records: Vec<Record>,
    file: File<R>,
    /// The picture at the end has a channel for how opaque it is.
    has_alpha: bool,
    limits: Limits<'a>,
}

impl<'a, R: Read + Seek> Drawing<'a, R> {
    /// Finds out about the layers, but does not read their pixels.
    pub fn open(file: R, limits: Limits<'a>) -> Result<Self, Problem> {
        let file = File::open(file)?;
        let head = &file.head;
        if head.width.max(head.height) > limits.side {
            return Err(Problem::TooLarge(head.width, head.height));
        }
        let start = flat_plan(true, LeftOut::default());
        let mut drawing = Self {
            size: CanvasSize::new(head.width, head.height),
            layers: start.layers,
            left_out: start.left_out,
            parts: start.parts,
            records: Vec::new(),
            has_alpha: false,
            file,
            limits,
        };
        let records = match drawing.file.records() {
            Ok((records, has_alpha)) => {
                drawing.has_alpha = has_alpha;
                records
            }
            Err(Problem::Io(e)) => return Err(Problem::Io(e)),
            Err(_) => {
                drawing.flatten("Its layers cannot be read, so this is the finished picture")?;
                return Ok(drawing);
            }
        };
        if records.is_empty() {
            let is_opaque = !drawing.has_alpha && drawing.file.clear.is_none();
            let plan = flat_plan(is_opaque, LeftOut::default());
            drawing.use_plan(plan);
            return Ok(drawing);
        }
        let colors = match (drawing.file.head.mode, drawing.file.head.bits) {
            (Mode::Rgb | Mode::Gray, 8 | 16) => None,
            (Mode::Cmyk, _) => Some("CMYK colours"),
            (Mode::Lab, _) => Some("Lab colours"),
            (_, 32) => Some("32 bit colours"),
            _ => Some("unusual colours"),
        };
        drawing.records = records;
        if let Some(colors) = colors {
            drawing.flatten(&format!(
                "It uses {colors}, so this is the finished picture as one layer"
            ))?;
            return Ok(drawing);
        }
        let bottom = match drawing.bottom() {
            Err(Problem::Io(e)) => return Err(Problem::Io(e)),
            Err(Problem::Stopped) => return Err(Problem::Stopped),
            // That shows again when it is read.
            bottom => bottom.unwrap_or_default(),
        };
        let is_opaque = drawing.is_background(&drawing.records[0]);
        match plan(&drawing.records, bottom, is_opaque) {
            Some(plan) => drawing.use_plan(plan),
            None => drawing.flatten("It has too many layers, so this is the finished picture")?,
        }
        Ok(drawing)
    }

    fn use_plan(&mut self, plan: Plan) {
        (self.layers, self.parts, self.left_out) = (plan.layers, plan.parts, plan.left_out);
        self.left_out.profile = self.file.has_other_profile;
    }

    /// Whether [`flatten`](Self::flatten) would change anything.
    pub fn has_layers(&self) -> bool {
        self.left_out.flat.is_none() && !self.records.is_empty()
    }

    /// Use the finished picture at the end of the file instead of the layers.
    pub fn flatten(&mut self, why: &str) -> Result<(), Problem> {
        let picture = &self.file.picture;
        if !self.file.is_real || picture.end - picture.start < 2 {
            return Err(match self.file.head.mode {
                Mode::Cmyk => Problem::Unsupported("in CMYK colours"),
                Mode::Lab => Problem::Unsupported("in Lab colours"),
                _ if self.file.head.bits == 32 => Problem::Unsupported("in 32 bit colours"),
                _ => Problem::Damaged,
            });
        }
        let left_out = LeftOut {
            flat: Some(why.into()),
            ..LeftOut::default()
        };
        self.use_plan(flat_plan(!self.has_alpha, left_out));
        Ok(())
    }

    /// Whether it covers everything and has nothing that says how opaque it is.
    fn is_background(&self, record: &Record) -> bool {
        let CanvasSize { width, height } = self.size;
        let Area {
            left,
            top,
            right,
            bottom,
        } = record.area;
        left <= 0
            && top <= 0
            && right >= width as i32
            && bottom >= height as i32
            && record.channel(-1).is_none()
    }

    /// Of the lowest layer, if it could be the paper.
    fn bottom(&self) -> Result<Option<Bottom>, Problem> {
        let record = &self.records[0];
        let covers = Area {
            left: 0,
            top: 0,
            right: self.size.width as i32,
            bottom: self.size.height as i32,
        };
        // Any other layer that is filled was made by someone who wants to find it again.
        let is_plain = self.is_background(record)
            && record.folder.is_none()
            && record.kind == Kind::Pixels
            && record.blend == *b"norm"
            && record.opacity == 255
            && record.fill == 255
            && record.mask.is_none()
            && !(record.clip || record.has_effects || record.has_shape);
        if !is_plain || record.area != covers {
            return Ok(None);
        }
        let mut rows = self.layer_rows(record)?;
        let mut line = vec![0; self.size.width as usize * 4];
        let mut first: Option<[u8; 4]> = None;
        for y in 0..self.size.height {
            if y % TILE_SIZE == 0 {
                self.limits.check()?;
            }
            rows.next(&mut line)?;
            let pixels = line.as_chunks::<4>().0;
            let color = *first.get_or_insert(pixels[0]);
            if pixels.iter().any(|&p| p != color) {
                return Ok(None);
            }
        }
        Ok(first.map(|[r, g, b, _]| Bottom { color: [r, g, b] }))
    }

    fn shape(&self, area: &Area) -> Shape {
        Shape {
            width: area.width(),
            height: area.height(),
            bits: self.file.head.bits,
            large: self.file.head.large,
        }
    }

    fn channel(&self, channel: &Channel, area: &Area) -> Result<Rows<R>, Problem> {
        let data = self.file.source.span(channel.data.clone())?;
        Rows::of_layer(data, self.shape(area))
    }

    fn layer_rows(&self, record: &Record) -> Result<ColorRows<R>, Problem> {
        let alpha = record.channel(-1);
        let colors = Colors {
            mode: self.file.head.mode,
            palette: Vec::new(),
            clear: None,
            alpha: if alpha.is_some() {
                Alpha::Straight
            } else {
                Alpha::None
            },
        };
        let mut channels = Vec::new();
        for id in 0..colors.count() as i16 {
            let channel = record.channel(id).ok_or(Problem::Damaged)?;
            channels.push(self.channel(channel, &record.area)?);
        }
        let alpha = alpha.map(|alpha| self.channel(alpha, &record.area));
        Ok(ColorRows::new(
            colors,
            channels,
            alpha.transpose()?,
            record.area.width(),
        ))
    }

    fn picture_rows(&self, area: &Area) -> Result<ColorRows<R>, Problem> {
        let head = &self.file.head;
        let mut colors = Colors {
            mode: head.mode,
            palette: self.file.palette.clone(),
            clear: self.file.clear,
            alpha: Alpha::None,
        };
        let count = colors.count();
        if self.has_alpha && head.channels > count {
            colors.alpha = Alpha::OnWhite;
        }
        let wanted = count + (colors.alpha != Alpha::None) as u16;
        if head.channels < count {
            return Err(Problem::Damaged);
        }
        let data = self.file.source.span(self.file.picture.clone())?;
        let mut channels = Rows::of_picture(data, self.shape(area), head.channels, wanted)?;
        let alpha = (wanted > count).then(|| channels.pop()).flatten();
        Ok(ColorRows::new(colors, channels, alpha, area.width()))
    }

    /// Hands over all tiles that are not empty, each as premultiplied RGBA8.
    pub fn read_tiles(&mut self, put: &mut Put) -> Result<(), Problem> {
        for (id, what) in self.parts.clone() {
            match what {
                What::Paint(index) => {
                    let area = self.records[index].area;
                    if !area.is_empty() {
                        let rows = self.layer_rows(&self.records[index])?;
                        self.read_paint(id, rows, &area, put)?;
                    }
                }
                What::Picture => {
                    let area = Area {
                        left: 0,
                        top: 0,
                        right: self.size.width as i32,
                        bottom: self.size.height as i32,
                    };
                    let rows = self.picture_rows(&area)?;
                    self.read_paint(id, rows, &area, put)?;
                }
                What::Mask(index) => self.read_mask(id, index, put)?,
                What::Fill([r, g, b]) => {
                    let line = [r, g, b, 255].repeat(self.size.width as usize);
                    let mut band = Band::new(id, self.size);
                    for y in 0..self.size.height {
                        band.line(0, y, &line);
                        band.finish_row(y, &self.limits, put)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn read_paint(
        &mut self,
        id: LayerId,
        mut rows: ColorRows<R>,
        area: &Area,
        put: &mut Put,
    ) -> Result<(), Problem> {
        let (width, height) = (self.size.width as i32, self.size.height as i32);
        let mut line = vec![0; area.width() as usize * 4];
        let mut band = Band::new(id, self.size);
        // The part of each line that is on the canvas.
        let from = area.left.clamp(0, width);
        let to = area.right.clamp(0, width);
        let inside = (from - area.left) as usize * 4..(to - area.left) as usize * 4;
        let mut y = area.top;
        while y < area.bottom {
            if y % TILE_SIZE as i32 == 0 {
                self.limits.check()?;
            }
            let is_inside = (0..height).contains(&y) && from < to;
            if !is_inside && self.left_out.outside {
                // It is known that there is something, so only the canvas matters.
                if y >= height || from >= to {
                    break;
                }
                let start = area.bottom.min(0);
                rows.skip((start - y) as u32)?;
                y = start;
                continue;
            }
            rows.next(&mut line)?;
            let has_paint = |part: &[u8]| part.as_chunks::<4>().0.iter().any(|p| p[3] != 0);
            if is_inside {
                self.left_out.outside = self.left_out.outside
                    || has_paint(&line[..inside.start])
                    || has_paint(&line[inside.end..]);
                band.line(from as u32, y as u32, &line[inside.clone()]);
                band.finish_row(y as u32, &self.limits, put)?;
            } else {
                self.left_out.outside = has_paint(&line);
            }
            y += 1;
        }
        band.flush(put)
    }

    fn read_mask(&mut self, id: LayerId, index: usize, put: &mut Put) -> Result<(), Problem> {
        let record = &self.records[index];
        let (Some(mask), CanvasSize { width, height }) = (record.mask, self.size) else {
            return Ok(());
        };
        let area = mask.area;
        let mut rows = match record.channel(-2) {
            Some(channel) if !area.is_empty() => Some(self.channel(channel, &area)?),
            _ => None,
        };
        let from = area.left.clamp(0, width as i32);
        let to = area.right.clamp(0, width as i32);
        if let Some(rows) = &mut rows {
            rows.skip((-area.top).clamp(0, area.height() as i32) as u32)?;
        }
        let mut values = vec![0; area.width() as usize];
        let mut line = vec![0; width as usize * 4];
        let mut band = Band::new(id, self.size);
        for y in 0..height {
            let is_inside = (area.top..area.bottom).contains(&(y as i32));
            if is_inside || mask.outside != 255 {
                // What it hides is painted black here.
                line.as_chunks_mut::<4>()
                    .0
                    .fill([0, 0, 0, 255 - mask.outside]);
            }
            if is_inside && let Some(rows) = &mut rows {
                rows.next(&mut values, false)?;
                if from < to {
                    let values = &values[(from - area.left) as usize..];
                    let target = line[from as usize * 4..to as usize * 4]
                        .as_chunks_mut::<4>()
                        .0;
                    for (pixel, value) in target.iter_mut().zip(values) {
                        pixel[3] = 255 - value;
                    }
                }
            }
            if is_inside || mask.outside != 255 {
                band.line(0, y, &line);
            }
            band.finish_row(y, &self.limits, put)?;
        }
        Ok(())
    }
}

/// Lines of premultiplied colours, from channels that are read side by side.
struct ColorRows<R> {
    colors: Colors,
    channels: Vec<Rows<R>>,
    alpha: Option<Rows<R>>,
    rows: Vec<Vec<u8>>,
    opaque: Vec<u8>,
}

impl<R: Read + Seek> ColorRows<R> {
    fn new(colors: Colors, channels: Vec<Rows<R>>, alpha: Option<Rows<R>>, width: u32) -> Self {
        Self {
            rows: vec![vec![0; width as usize]; channels.len()],
            opaque: vec![255; width as usize],
            colors,
            channels,
            alpha,
        }
    }

    fn next(&mut self, line: &mut [u8]) -> Result<(), Problem> {
        for (channel, row) in self.channels.iter_mut().zip(&mut self.rows) {
            channel.next(row, true)?;
        }
        self.colors.convert(&self.rows, line);
        if let Some(alpha) = &mut self.alpha {
            alpha.next(&mut self.opaque, false)?;
            self.colors.premultiply(&self.opaque, line);
        }
        Ok(())
    }

    fn skip(&mut self, count: u32) -> Result<(), Problem> {
        let mut all = self.channels.iter_mut().chain(&mut self.alpha);
        all.try_for_each(|channel| channel.skip(count))
    }
}

/// One row of tiles that is being filled.
struct Band {
    layer: LayerId,
    size: CanvasSize,
    y: u32,
    /// One tile after the other.
    pixels: Vec<u8>,
    is_used: bool,
}

impl Band {
    fn new(layer: LayerId, size: CanvasSize) -> Self {
        Self {
            layer,
            size,
            y: 0,
            pixels: vec![0; size.tile_counts().0 as usize * TILE_BYTES],
            is_used: false,
        }
    }

    /// All lines up to [`finish_row`](Self::finish_row) have to be in the same row of tiles.
    fn line(&mut self, from: u32, y: u32, line: &[u8]) {
        self.y = y / TILE_SIZE;
        self.is_used = true;
        let row = (y % TILE_SIZE * TILE_SIZE * 4) as usize;
        let (mut x, mut left) = (from, line);
        while !left.is_empty() {
            let inside = x % TILE_SIZE;
            let count = left.len().min((TILE_SIZE - inside) as usize * 4);
            let (now, later) = left.split_at(count);
            let tile = (x / TILE_SIZE) as usize * TILE_BYTES;
            self.pixels[tile + row + inside as usize * 4..][..count].copy_from_slice(now);
            x += count as u32 / 4;
            left = later;
        }
    }

    /// Hand over the tiles if this line was the last one in them.
    fn finish_row(&mut self, y: u32, limits: &Limits, put: &mut Put) -> Result<(), Problem> {
        if (y + 1).is_multiple_of(TILE_SIZE) || y + 1 == self.size.height {
            limits.check()?;
            self.flush(put)?;
        }
        Ok(())
    }

    fn flush(&mut self, put: &mut Put) -> Result<(), Problem> {
        if !std::mem::take(&mut self.is_used) {
            return Ok(());
        }
        for (x, tile) in self.pixels.as_chunks::<TILE_BYTES>().0.iter().enumerate() {
            if tile.iter().any(|&v| v != 0) {
                let coord = TileCoord {
                    x: x as u32,
                    y: self.y,
                };
                let layer = self.layer;
                put(TileId { layer, coord }, tile)?;
            }
        }
        self.pixels.fill(0);
        Ok(())
    }
}
