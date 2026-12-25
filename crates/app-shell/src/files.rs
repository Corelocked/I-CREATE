use crate::clipping::{Clipping, Pasted};
use crate::film::Film;
use crate::gallery::GalleryOp;
use crate::new_canvas::NewCanvas;
use crate::photoshop::Converted;
use crate::video::Length;
use core_engine::TileId;
use document_io::{DocumentReader, DocumentWriter, Error, Meta, Picture, save_png};
use glam::Vec2;
use gpu_renderer::{GpuCanvas, PoolFull, Renderer, Snapshot, TileBudget};
use std::collections::hash_map::{DefaultHasher, Entry};
use std::collections::{HashMap, VecDeque};
use std::hash::Hasher;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, UNIX_EPOCH};

/// Tiles waiting to be compressed, 256 KB each. Bounds the memory that saving takes.
const MAX_BACKLOG: usize = 64;
const PREVIEW_SIDE: f32 = 512.0;
/// The most that egui takes as a texture without being told otherwise.
const LARGE_PREVIEW_SIDE: f32 = 2048.0;

/// What the user wants to do with files.
#[derive(Clone, Debug, PartialEq)]
pub enum FileRequest {
    /// Asks first if that would lose changes.
    Leave(Leave),
    /// Let the user choose a file. Nothing is lost before they did.
    ChooseFile,
    /// Without asking.
    Discard(Leave),
    SaveThen(Leave),
    Save,
    SaveAs,
    Export,
    /// The same with all layers, for Photoshop and others that know its files.
    ExportPhotoshop,
    /// Play how the drawing came to be.
    ShowTimelapse,
    /// Save that as a video.
    SaveVideo(Length),
    StopVideo,
    /// Remove what was recorded so far.
    ForgetTimelapse,
    ShowGallery,
    /// The page of the gallery with all brushes.
    ShowBrushes,
    /// Put the document into the gallery.
    Keep,
    Gallery(GalleryOp),
    /// In the system's file manager.
    ShowFile(PathBuf),
    /// Brushes and palettes from other places.
    Import,
    /// The same from QR codes in pictures.
    ImportCodes,
    ExportBrush,
    /// A picture as the tip of the chosen brush.
    ChooseTip,
    /// What is selected, or all that is painted, as its tip.
    TipFromCanvas,
    /// A picture as its paper.
    ChoosePaper,
    /// A picture as a new layer.
    AddPicture,
    /// Put a picture on the system's clipboard.
    Copy(Copying),
    /// The picture on the clipboard as a new layer.
    Paste,
    /// Hand the whole picture to another app.
    Share,
    /// A picture to look at while painting.
    ChooseReference,
    /// The artwork itself, small, in the same window.
    ShowOverview,
    /// Fonts to write with, from files.
    ChooseFonts,
}

/// What to put on the clipboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Copying {
    /// What is selected on the active layer, or all of the layer if nothing is.
    Layer,
    /// The same, and take it off the layer.
    Cut,
    /// The picture as it is seen.
    All,
}

/// Ways to put the current document away.
#[derive(Clone, Debug, PartialEq)]
pub enum Leave {
    New(NewCanvas),
    Open(PathBuf),
    /// A drawing from another app that has just been read.
    Convert(Arc<Converted>),
    /// End the program.
    Quit,
}

/// Something only the platform can do. It answers with a [`FileCommand`].
#[derive(Clone, Debug, PartialEq)]
pub enum ShellRequest {
    ChooseFileToOpen,
    /// With a suggested name.
    ChooseFileToSave(String),
    ChooseFileToExport(String),
    ChooseFileToExportPhotoshop(String),
    ChooseFileToSaveVideo(String),
    ChooseFilesToImport,
    ChoosePicturesWithCodes,
    ShowFile(PathBuf),
    ChooseFileToExportBrush(String),
    ChooseTip,
    /// Any that the platform can turn into a PNG, JPEG or WebP.
    ChoosePicture,
    ChooseReference,
    /// Any number of fonts, or archives with fonts. Answered with [`FileCommand::ImportFonts`].
    ChooseFonts,
    /// Put this on the clipboard. Answered with [`FileCommand::Copied`].
    Copy(Arc<Clipping>),
    /// The same as a PNG file in the outbox, for systems where the clipboard refers to files.
    CopyFile(PathBuf),
    /// Get a picture from the clipboard. Answered with [`FileCommand::Pasted`].
    Paste,
    /// Let the user choose an app that gets this PNG file from the outbox.
    Share(PathBuf),
    /// A finished file in the [`outbox`](crate::EngineConfig::outbox). Whoever gets this lets
    /// the user choose what happens to it.
    HandOver(PathBuf),
    /// Something can be typed there, in pixels, or not any more. For devices that have to show
    /// a keyboard first.
    Keyboard(Option<[f32; 4]>),
    /// Whether what is typed there from now on can have several lines. Comes before the field.
    KeyboardLines(bool),
    /// The surface shows nothing any more: take it away and hand over a new one.
    RenewSurface,
    /// The user does not mind losing anything, or there is nothing to lose.
    Quit,
}

#[derive(Clone, Debug, PartialEq)]
pub enum FileCommand {
    Open(PathBuf),
    SaveAs(PathBuf),
    Export(PathBuf),
    ExportPhotoshop(PathBuf),
    SaveVideo(PathBuf),
    Import(Vec<PathBuf>),
    ImportCodes(Vec<PathBuf>),
    /// Let go over the window. Artworks are opened, pictures get a layer of the canvas if that
    /// is shown, and everything else is imported.
    Dropped(Vec<PathBuf>),
    ExportBrush(PathBuf),
    SetTip(PathBuf),
    AddPicture(PathBuf),
    SetReference(PathBuf),
    ImportFonts(Vec<PathBuf>),
    /// Or why the clipboard did not take it.
    Copied(Result<(), String>),
    /// Or why there is nothing.
    Pasted(Result<Pasted, String>),
    /// Another app sent a picture. It gets a layer of the open artwork, or a canvas of its own.
    Shared(PathBuf),
    /// The user wants to end the program. Only needed if it does not save automatically.
    Quit,
    /// The system's button or gesture for going back.
    Back,
    /// The user closed the dialog without choosing.
    Cancelled,
}

/// Enough to notice that a file was changed by someone else.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Stamp {
    bytes: u64,
    /// Nanoseconds since 1970, or 0 where that is unknown.
    modified: u128,
}

impl Stamp {
    /// `None` if there is no such file.
    pub fn of(path: &Path) -> Option<Self> {
        let file = std::fs::metadata(path).ok()?;
        let modified = file.modified().ok();
        let since = modified.and_then(|time| time.duration_since(UNIX_EPOCH).ok());
        Some(Self {
            bytes: file.len(),
            modified: since.map_or(0, |time| time.as_nanos()),
        })
    }

    /// How long ago the file was written.
    pub fn age(&self) -> Duration {
        let now = std::time::SystemTime::now().duration_since(UNIX_EPOCH);
        let now = now.map_or(0, |now| now.as_nanos());
        Duration::from_nanos_u128(now.saturating_sub(self.modified))
    }

    /// Later is larger.
    pub fn modified(&self) -> u128 {
        self.modified
    }

    fn parse(text: &str) -> Option<Self> {
        let (bytes, modified) = text.split_once(' ')?;
        Some(Self {
            bytes: bytes.parse().ok()?,
            modified: modified.parse().ok()?,
        })
    }
}

/// Which file is being worked on, and what of it is on disk.
#[derive(Default)]
pub struct Document {
    pub path: Option<PathBuf>,
    /// The canvas revision that `path` contains.
    pub saved: Option<u64>,
    /// `path` as it was when we last read or wrote it.
    pub stamp: Option<Stamp>,
    /// How long was spent on it.
    pub painted: Duration,
    /// What it should be called once it gets a file.
    pub title: Option<String>,
}

impl Document {
    /// Whether saving to `path` would replace something this app has not seen.
    pub fn was_replaced(&self) -> bool {
        let now = self.path.as_deref().and_then(Stamp::of);
        now.is_some() && now != self.stamp
    }

    /// Whether the file is not what it was, or gone.
    pub fn was_touched(&self) -> bool {
        self.path
            .as_deref()
            .is_some_and(|path| Stamp::of(path) != self.stamp)
    }

    pub fn name(&self) -> String {
        self.path
            .as_ref()
            .and_then(|path| Some(path.file_stem()?.to_string_lossy().into_owned()))
            .or_else(|| self.title.clone())
            .unwrap_or_else(|| "Untitled".into())
    }

    /// Kept in the session file, so that the next start continues where this one ended.
    pub fn to_note(&self, revision: u64) -> String {
        let state = if self.saved == Some(revision) {
            "saved"
        } else {
            "unsaved"
        };
        let stamp = self.stamp.map_or(String::new(), |stamp| {
            format!("{} {}", stamp.bytes, stamp.modified)
        });
        let path = self.path.as_ref().and_then(|p| p.to_str());
        format!("{state}\n{stamp}\n{}", path.unwrap_or_default())
    }

    pub fn from_note(note: &str, revision: u64) -> Self {
        let mut parts = note.splitn(3, '\n');
        let mut next = || parts.next().unwrap_or_default();
        let (state, stamp, path) = (next(), next(), next());
        Self {
            stamp: Stamp::parse(stamp),
            path: (!path.is_empty()).then(|| path.into()),
            // Followed by the guides, if there are any.
            saved: (state.split(' ').next() == Some("saved")).then_some(revision),
            painted: Duration::ZERO,
            title: None,
        }
    }
}

/// What a finished job was for.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Document(PathBuf),
    /// The automatic copy that the next start opens.
    Session(PathBuf),
    /// The document goes on in the file it was in before.
    Copy(PathBuf),
    Export(PathBuf),
    /// Exported for another app.
    Share(PathBuf),
}

impl Target {
    fn path(&self) -> &Path {
        match self {
            Target::Document(path)
            | Target::Session(path)
            | Target::Copy(path)
            | Target::Export(path)
            | Target::Share(path) => path,
        }
    }
}

pub struct Done {
    pub target: Target,
    /// The canvas revision that was saved.
    pub revision: u64,
    pub result: Result<(), Error>,
}

enum Job {
    /// With a small and a large preview.
    Begin(Target, Box<Meta>, Picture, Option<Picture>),
    /// Goes on in the same way, with the whole picture.
    BeginPhotoshop(Target, Box<Meta>, Picture),
    /// Belongs to what has just begun.
    Film(Receiver<Film>),
    /// The picture to look at that belongs to it, as a PNG file.
    Reference(Arc<Vec<u8>>),
    Tile(TileId, Vec<u8>),
    /// With the canvas revision, and whether all tiles could be read.
    End(u64, bool),
    Png(Target, Picture),
}

/// Saves on a thread of its own. The render thread only hands over tiles as they arrive from
/// the GPU, so drawing can go on.
pub struct Saver {
    /// Saved with every document from now on.
    pub reference: Option<Arc<Vec<u8>>>,
    jobs: Sender<Job>,
    done: Receiver<Done>,
    backlog: Arc<AtomicUsize>,
    /// Being read back one after the other, until all of it is on its way to the thread.
    reading: VecDeque<Reading>,
    /// Jobs without a result so far.
    open: Vec<Target>,
}

struct Reading {
    snapshot: Snapshot,
    revision: u64,
    /// Until it is this one's turn.
    begin: Option<Job>,
    film: Option<Receiver<Film>>,
    reference: Option<Arc<Vec<u8>>>,
}

impl Default for Saver {
    fn default() -> Self {
        let (jobs, inbox) = channel();
        let (outbox, done) = channel();
        let backlog = Arc::new(AtomicUsize::new(0));
        let counter = backlog.clone();
        // Ends when `jobs` is dropped.
        std::thread::Builder::new()
            .name("saving".into())
            .spawn(move || write_files(&inbox, &outbox, &counter))
            .expect("could not start the saving thread");
        Self {
            reference: None,
            jobs,
            done,
            backlog,
            reading: VecDeque::new(),
            open: Vec::new(),
        }
    }
}

impl Saver {
    /// Whether [`pump`](Self::pump) still has something to do.
    pub fn is_busy(&self) -> bool {
        !self.open.is_empty()
    }

    /// Whether this document has been handed over, but is not on disk yet.
    pub fn is_saving(&self, path: &Path) -> bool {
        self.open
            .iter()
            .any(|target| matches!(target, Target::Document(open) if open == path))
    }

    /// Save the current state, as soon as everything before it is read.
    pub fn save(
        &mut self,
        renderer: &mut Renderer,
        target: Target,
        note: Option<String>,
        painted: u64,
        film: Option<Receiver<Film>>,
    ) {
        let (gpu, canvas) = (&renderer.gpu, &mut renderer.canvas);
        let snapshot = canvas.snapshot(gpu);
        let meta = Meta {
            size: canvas.size(),
            layers: snapshot.layers.clone(),
            note,
            painted,
        };
        let revision = canvas.revision();
        let small = preview(renderer, PREVIEW_SIDE);
        // Nobody looks at the session file.
        let large = !matches!(target, Target::Session(_));
        let large = large.then(|| preview(renderer, LARGE_PREVIEW_SIDE));
        self.open.push(target.clone());
        self.reading.push_back(Reading {
            snapshot,
            revision,
            begin: Some(Job::Begin(target, Box::new(meta), small, large)),
            film,
            reference: self.reference.clone(),
        });
    }

    pub fn export(&mut self, renderer: &mut Renderer, path: PathBuf) -> Result<(), PoolFull> {
        self.export_to(renderer, Target::Export(path))
    }

    pub fn export_to(&mut self, renderer: &mut Renderer, target: Target) -> Result<(), PoolFull> {
        let size = renderer.canvas.size();
        let picture = Picture {
            width: size.width,
            height: size.height,
            rgba: renderer.canvas.flat_pixels(&renderer.gpu)?,
        };
        self.open.push(target.clone());
        self.send(Job::Png(target, picture));
        Ok(())
    }

    /// Save the current state for Photoshop, as soon as everything before it is read.
    pub fn export_photoshop(
        &mut self,
        renderer: &mut Renderer,
        target: Target,
    ) -> Result<(), PoolFull> {
        let (gpu, canvas) = (&renderer.gpu, &mut renderer.canvas);
        let size = canvas.size();
        let picture = Picture {
            width: size.width,
            height: size.height,
            rgba: canvas.flat_pixels(gpu)?,
        };
        let snapshot = canvas.snapshot(gpu);
        let meta = Meta {
            size,
            layers: snapshot.layers.clone(),
            note: None,
            painted: 0,
        };
        self.open.push(target.clone());
        self.reading.push_back(Reading {
            snapshot,
            revision: canvas.revision(),
            begin: Some(Job::BeginPhotoshop(target, Box::new(meta), picture)),
            film: None,
            reference: None,
        });
        Ok(())
    }

    /// Move things along without waiting, and collect what is finished.
    pub fn pump(&mut self, renderer: &mut Renderer) -> Vec<Done> {
        if self.backlog.load(Ordering::Acquire) < MAX_BACKLOG {
            self.read(renderer, false);
        }
        let done: Vec<Done> = self.done.try_iter().collect();
        for done in &done {
            if let Some(index) = self.open.iter().position(|open| *open == done.target) {
                self.open.remove(index);
            }
        }
        done
    }

    /// Wait until everything is on disk.
    pub fn finish(&mut self, renderer: &mut Renderer) -> Vec<Done> {
        while !self.reading.is_empty() {
            if self.backlog.load(Ordering::Acquire) < MAX_BACKLOG {
                self.read(renderer, true);
            } else {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
        let done = self.done.iter().take(self.open.len()).collect();
        self.open.clear();
        done
    }

    fn read(&mut self, renderer: &mut Renderer, wait: bool) {
        let Some(mut reading) = self.reading.pop_front() else {
            return;
        };
        if let Some(begin) = reading.begin.take() {
            self.send(begin);
            reading
                .film
                .take()
                .map(Job::Film)
                .into_iter()
                .for_each(|f| self.send(f));
            if let Some(reference) = reading.reference.take() {
                self.send(Job::Reference(reference));
            }
        }
        let (gpu, canvas) = (&renderer.gpu, &mut renderer.canvas);
        for (id, rgba) in canvas.read_snapshot(gpu, &mut reading.snapshot, wait) {
            self.backlog.fetch_add(1, Ordering::AcqRel);
            self.send(Job::Tile(id, rgba));
        }
        let failed = reading.snapshot.has_failed();
        if failed || reading.snapshot.tiles_left() == 0 {
            canvas.drop_snapshot(reading.snapshot);
            self.send(Job::End(reading.revision, !failed));
        } else {
            self.reading.push_front(reading);
        }
    }

    fn send(&self, job: Job) {
        self.jobs.send(job).expect("the saving thread is gone");
    }
}

/// What is being written, tile by tile.
enum Writer {
    Document(Box<DocumentWriter>),
    Photoshop(Box<switch_io::psd::Writer>),
}

impl Writer {
    fn tile(&mut self, id: TileId, rgba: &[u8]) -> Result<(), Error> {
        match self {
            Writer::Document(writer) => writer.tile(id, rgba),
            Writer::Photoshop(writer) => Ok(writer.tile(id, rgba)?),
        }
    }

    fn finish(self) -> Result<(), Error> {
        match self {
            Writer::Document(writer) => writer.finish(),
            Writer::Photoshop(writer) => Ok(writer.finish()?),
        }
    }
}

fn write_files(jobs: &Receiver<Job>, done: &Sender<Done>, backlog: &AtomicUsize) {
    let mut current: Option<(Target, Result<Writer, Error>)> = None;
    for job in jobs {
        let finished = match job {
            Job::Begin(target, meta, small, large) => {
                let writer = DocumentWriter::create(target.path(), &meta, &small, large.as_ref());
                current = Some((target, writer.map(|w| Writer::Document(Box::new(w)))));
                continue;
            }
            Job::BeginPhotoshop(target, meta, picture) => {
                let (size, layers) = (meta.size, meta.layers);
                let writer =
                    switch_io::psd::Writer::create(target.path(), size, layers, &picture.rgba);
                let writer = writer
                    .map(|w| Writer::Photoshop(Box::new(w)))
                    .map_err(Error::from);
                current = Some((target, writer));
                continue;
            }
            Job::Film(film) => {
                // One picture is no film. It only waits for those that were there before.
                if let Some((_, writer)) = &mut current
                    && let Ok(Writer::Document(open)) = writer
                    && let Ok(film) = film.recv()
                    && film.len() > 1
                    && let Err(e) = open.timelapse(&film.write())
                {
                    *writer = Err(e);
                }
                continue;
            }
            Job::Reference(png) => {
                if let Some((_, writer)) = &mut current
                    && let Ok(Writer::Document(open)) = writer
                    && let Err(e) = open.reference(&png)
                {
                    *writer = Err(e);
                }
                continue;
            }
            Job::Tile(id, rgba) => {
                if let Some((_, writer)) = &mut current
                    && let Ok(open) = writer
                    && let Err(e) = open.tile(id, &rgba)
                {
                    *writer = Err(e);
                }
                backlog.fetch_sub(1, Ordering::AcqRel);
                continue;
            }
            Job::End(revision, complete) => {
                let (target, writer) = current.take().expect("begins before it ends");
                let result = if complete {
                    writer.and_then(Writer::finish)
                } else {
                    // Leaves the file from last time in place.
                    let lost = "the picture could not be read from the graphics card";
                    Err(Error::Io(std::io::Error::other(lost)))
                };
                Done {
                    target,
                    revision,
                    result,
                }
            }
            Job::Png(target, picture) => Done {
                result: save_png(&picture, target.path()),
                target,
                revision: 0,
            },
        };
        if done.send(finished).is_err() {
            break;
        }
    }
}

/// The whole canvas, no larger than `side` either way.
fn preview(renderer: &mut Renderer, side: f32) -> Picture {
    let canvas = renderer.canvas.size();
    let sides = Vec2::new(canvas.width as f32, canvas.height as f32);
    let zoom = (side / sides.max_element()).min(1.0);
    let size = (sides * zoom).round().max(Vec2::ONE);
    let (width, height) = (size.x as u32, size.y as u32);
    Picture {
        width,
        height,
        rgba: renderer.picture((width, height), false).wait(&renderer.gpu),
    }
}

/// Replace the canvas with a document. Changes nothing if that fails.
pub fn load(renderer: &mut Renderer, path: &Path, budget: TileBudget) -> Result<Meta, String> {
    let mut reader = DocumentReader::open(path).map_err(|e| e.to_string())?;
    let gpu = &renderer.gpu;
    let mut canvas = GpuCanvas::new(gpu, reader.meta.size, budget);
    canvas.load_layers(reader.meta.layers.clone());
    let mut count = 0;
    // Duplicated layers share their tiles, so without this a document could need more memory
    // than it did when it was saved.
    let mut known: HashMap<u64, TileId> = HashMap::new();
    while let Some((id, rgba)) = reader.next_tile().map_err(|e| e.to_string())? {
        let mut hasher = DefaultHasher::new();
        hasher.write(&rgba);
        match known.entry(hasher.finish()) {
            Entry::Occupied(same) => {
                canvas.share_tile(*same.get(), id);
                continue;
            }
            Entry::Vacant(new) => new.insert(id),
        };
        canvas
            .write_tile(gpu, id, &rgba)
            .map_err(|_| "it needs more graphics memory than there is")?;
        count += 1;
        if count % 64 == 0 {
            // Uploads pile up in memory until they are submitted and done.
            gpu.queue.submit([]);
            gpu.wait_idle();
        }
    }
    renderer.canvas = canvas;
    Ok(reader.meta)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fill_test_layers;
    use brush_engine::{Brush, Paint, Stroke, StrokePoint};
    use core_engine::BlendMode;
    use core_engine::CanvasSize;
    use gpu_renderer::{GpuContext, wgpu};
    use std::collections::BTreeMap;
    use std::time::Instant;

    const BUDGET: TileBudget = TileBudget {
        gpu_tiles: 1024,
        undo_gpu_tiles: 64,
        undo_ram_bytes: 64 << 20,
    };

    fn renderer(size: CanvasSize) -> Renderer {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let gpu = GpuContext::new(instance, None).expect("this test needs a GPU adapter");
        Renderer::new(gpu, size, BUDGET)
    }

    fn scribble(r: &mut Renderer, seed: usize) {
        let mut stroke = Stroke::new(Brush::presets().swap_remove(seed % 3), 1);
        let mut dabs = Vec::new();
        for i in 0..12 {
            let t = (seed * 7 + i) as f32;
            let point = StrokePoint {
                pos: Vec2::new(450.0 + 400.0 * (t * 1.3).sin(), 350.0 + 300.0 * t.cos()),
                pressure: 0.8,
                tilt: 0.0,
                azimuth: 0.0,
                time: i as f64 * 0.01,
                speed: 0.0,
            };
            stroke.push(point, &mut dabs);
        }
        stroke.finish(&mut dabs);
        let paint = Paint {
            color: [seed as f32 / 20.0, 0.3, 1.0 - seed as f32 / 20.0],
            opacity: 0.9,
            erase: false,
            tip: None,
            grain: None,
            sheet: None,
            effects: Default::default(),
        };
        r.canvas.begin_stroke(&r.gpu, paint);
        r.canvas.add_dabs(&dabs);
        r.canvas.end_stroke(&r.gpu);
    }

    /// Twenty layers with strokes and all kinds of settings.
    fn document() -> Renderer {
        let mut r = renderer(CanvasSize::new(900, 700));
        for i in 0..20 {
            if i > 0 {
                r.canvas.add_layer(&r.gpu).unwrap();
            }
            let id = r.canvas.layers().active().id;
            scribble(&mut r, i);
            r.canvas.edit_layers(&r.gpu, |layers| {
                let layer = layers.get_mut(id).unwrap();
                layer.opacity = 1.0 - i as f32 * 0.03;
                layer.blend = BlendMode::ALL[i % BlendMode::ALL.len()];
                layer.clip = i % 5 == 4;
            });
        }
        r.canvas.commit_edit();
        r
    }

    /// Every tile that is not empty.
    fn tiles(r: &mut Renderer) -> BTreeMap<TileId, Vec<u8>> {
        let mut snapshot = r.canvas.snapshot(&r.gpu);
        let mut tiles = BTreeMap::new();
        while snapshot.tiles_left() > 0 {
            tiles.extend(r.canvas.read_snapshot(&r.gpu, &mut snapshot, true));
        }
        tiles.retain(|_, rgba| rgba.iter().any(|&v| v != 0));
        tiles
    }

    /// GPUs do not always round the same way when flattening the same tiles again.
    fn assert_looks_like(r: &mut Renderer, expected: &[u8]) {
        let pixels = r.canvas.flat_pixels(&r.gpu).unwrap();
        let worst = pixels.iter().zip(expected).map(|(a, b)| a.abs_diff(*b));
        assert!(worst.max() <= Some(1));
    }

    fn path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("i-create-{}-{name}", std::process::id()))
    }

    #[test]
    fn a_document_looks_the_same_after_loading() {
        let mut r = document();
        let path = path("same.icreate");
        let layers = r.canvas.layers().clone();
        let (pixels, picture) = (tiles(&mut r), r.canvas.flat_pixels(&r.gpu).unwrap());
        let used = r.canvas.memory_use();
        let mut saver = Saver::default();
        saver.save(
            &mut r,
            Target::Session(path.clone()),
            Some("note".into()),
            7,
            None,
        );
        // Drawing goes on while the tiles are read back, and must not end up in the file.
        let mut done = Vec::new();
        let started = Instant::now();
        for i in 0.. {
            if i < 5 {
                scribble(&mut r, i);
            }
            done.extend(saver.pump(&mut r));
            if !saver.is_busy() {
                break;
            }
            assert!(started.elapsed() < Duration::from_secs(20), "saving hangs");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(done.len(), 1);
        done.remove(0).result.unwrap();
        for _ in 0..5 {
            r.canvas.undo(&r.gpu);
        }
        assert!(tiles(&mut r) == pixels);
        assert!(r.canvas.memory_use().gpu_tiles <= used.gpu_tiles + 64);

        let mut other = renderer(CanvasSize::new(10, 10));
        let meta = load(&mut other, &path, BUDGET).unwrap();
        assert_eq!((meta.note.as_deref(), meta.painted), (Some("note"), 7));
        assert_eq!(other.canvas.layers(), &layers);
        assert!(tiles(&mut other) == pixels, "saving is not lossless");
        assert_looks_like(&mut other, &picture);

        // A file that cannot be read leaves everything as it was.
        std::fs::write(&path, b"nonsense").unwrap();
        assert!(load(&mut other, &path, BUDGET).is_err());
        assert!(tiles(&mut other) == pixels, "saving is not lossless");
        assert_looks_like(&mut other, &picture);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn folders_and_masks_come_back_from_files() {
        let mut r = renderer(CanvasSize::new(600, 400));
        let gpu = r.gpu.clone();
        scribble(&mut r, 0);
        let folder = r.canvas.add_folder(&gpu).unwrap();
        r.canvas.add_mask(&gpu, folder).unwrap();
        scribble(&mut r, 1);
        r.canvas.select_layer(&gpu, folder);
        let inside = r.canvas.add_layer(&gpu).unwrap();
        scribble(&mut r, 2);
        r.canvas.add_mask(&gpu, inside).unwrap();
        scribble(&mut r, 3);
        r.canvas.open_folder(folder, false);
        r.canvas.select_layer(&gpu, inside);

        let path = path("folders.icreate");
        let layers = r.canvas.layers().clone();
        let picture = r.canvas.flat_pixels(&gpu).unwrap();
        let pixels = tiles(&mut r);
        let owners: std::collections::HashSet<_> = pixels.keys().map(|t| t.layer).collect();
        assert_eq!(owners.len(), 4, "two layers and two masks");
        let mut saver = Saver::default();
        saver.save(&mut r, Target::Session(path.clone()), None, 0, None);
        saver.finish(&mut r).remove(0).result.unwrap();
        let mut other = renderer(CanvasSize::new(10, 10));
        load(&mut other, &path, BUDGET).unwrap();
        assert_eq!(other.canvas.layers(), &layers);
        assert!(tiles(&mut other) == pixels, "saving is not lossless");
        assert_looks_like(&mut other, &picture);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn errors_are_reported() {
        let mut r = renderer(CanvasSize::new(300, 300));
        let nowhere = path("missing-folder").join("a.icreate");
        let mut saver = Saver::default();
        saver.save(&mut r, Target::Document(nowhere.clone()), None, 0, None);
        saver.export(&mut r, nowhere).unwrap();
        let done = saver.finish(&mut r);
        assert_eq!(done.len(), 2);
        assert!(done.iter().all(|done| done.result.is_err()));
    }

    #[test]
    fn the_session_remembers_the_document() {
        let document = Document {
            path: Some("a/b \u{e9}.icreate".into()),
            saved: Some(3),
            stamp: Some(Stamp {
                bytes: 5,
                modified: 1 << 80,
            }),
            ..Default::default()
        };
        assert_eq!(document.name(), "b \u{e9}");
        let same = Document::from_note(&document.to_note(3), 9);
        assert_eq!((same.path, same.saved), (document.path.clone(), Some(9)));
        assert_eq!(same.stamp, document.stamp);
        assert_eq!(Document::from_note(&document.to_note(4), 9).saved, None);
        let new = Document::default();
        assert_eq!(Document::from_note(&new.to_note(0), 0).path, None);
    }

    #[test]
    fn changes_by_others_are_noticed() {
        let path = path("shared.icreate");
        std::fs::write(&path, "ours").unwrap();
        let document = Document {
            path: Some(path.clone()),
            saved: Some(1),
            stamp: Stamp::of(&path),
            ..Default::default()
        };
        assert!(!document.was_touched() && !document.was_replaced());
        std::fs::write(&path, "theirs").unwrap();
        assert!(document.was_touched() && document.was_replaced());
        std::fs::remove_file(&path).unwrap();
        assert!(document.was_touched() && !document.was_replaced());
        assert!(!Document::default().was_touched());
    }

    #[test]
    fn duplicated_layers_fit_into_memory_after_loading() {
        let mut r = renderer(CanvasSize::new(900, 700));
        scribble(&mut r, 1);
        let used = r.canvas.memory_use().gpu_tiles;
        let id = r.canvas.layers().active().id;
        while r.canvas.duplicate_layer(&r.gpu, id).is_some() {}
        let all = tiles(&mut r);
        assert!(all.len() > BUDGET.gpu_tiles as usize, "that is too easy");
        let path = path("copies.icreate");
        let mut saver = Saver::default();
        saver.save(&mut r, Target::Document(path.clone()), None, 0, None);
        saver.finish(&mut r).remove(0).result.unwrap();
        load(&mut r, &path, BUDGET).unwrap();
        assert!(r.canvas.memory_use().gpu_tiles <= used);
        assert!(tiles(&mut r) == all);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn saving_again_does_not_wait_for_the_first_time() {
        let mut r = document();
        let paths = ["first.icreate", "second.icreate"].map(path);
        let mut saver = Saver::default();
        let mut expected = Vec::new();
        for path in &paths {
            expected.push(tiles(&mut r));
            saver.save(&mut r, Target::Document(path.clone()), None, 0, None);
            assert!(saver.is_saving(path));
            scribble(&mut r, 2);
        }
        let done = saver.finish(&mut r);
        assert_eq!(done.len(), 2);
        assert!(!saver.is_busy());
        for ((path, done), expected) in paths.iter().zip(done).zip(expected) {
            done.result.unwrap();
            assert_eq!(done.target, Target::Document(path.clone()));
            load(&mut r, path, BUDGET).unwrap();
            assert!(tiles(&mut r) == expected);
            std::fs::remove_file(path).unwrap();
        }
    }

    /// Not a check, but the numbers behind the choice of file format:
    /// `cargo test --release -p app-shell -- --ignored --nocapture how_long`
    #[test]
    #[ignore = "only prints timings"]
    fn how_long_a_large_document_takes() {
        let budget = TileBudget {
            gpu_tiles: 6144,
            ..BUDGET
        };
        let mut r = renderer(CanvasSize::new(10, 10));
        r.canvas = GpuCanvas::new(&r.gpu, CanvasSize::new(4096, 4096), budget);
        fill_test_layers(&mut r, 10).unwrap();
        let path = path("large.icreate");
        let mut saver = Saver::default();
        let started = Instant::now();
        saver.save(&mut r, Target::Session(path.clone()), None, 0, None);
        let begun = started.elapsed();
        saver.finish(&mut r).remove(0).result.unwrap();
        let saved = started.elapsed();
        let bytes = std::fs::metadata(&path).unwrap().len();
        let started = Instant::now();
        load(&mut r, &path, budget).unwrap();
        println!(
            "2560 tiles: {begun:?} to begin, {saved:?} to save {} MB, {:?} to load",
            bytes / 1_000_000,
            started.elapsed()
        );
        std::fs::remove_file(&path).unwrap();
    }
}
