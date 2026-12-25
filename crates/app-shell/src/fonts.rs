//! The fonts of the user, and the thread that writes with them. Fonts come from anywhere and can
//! be slow to read, so nothing about them happens on the render thread.

use core_engine::{CanvasSize, FontRef, LayerId, TextBlock, TileCoord};
use glam::Vec2;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fs;
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender, channel, sync_channel};
use std::thread::JoinHandle;
use std::time::Duration;
use text_engine::{Book, Bytes, Face, FaceInfo, Found, Layout, Sample, read_fonts, sample};

/// Of a file to import, which may hold many fonts.
const MOST_FILE: u64 = 256 << 20;
const EXTENSION: &str = "font";
const INDEX: &str = "fonts.json";
/// Together with those of the interface itself, this is all it gets.
const MOST_HELPERS: usize = 4;
/// Samples of fonts are no wider than this many times their height.
const WIDEST_SAMPLE: usize = 12;
/// To give up waiting for a text. Nothing takes this long unless something is wrong.
pub(crate) const PATIENCE: Duration = Duration::from_secs(20);

/// A font that can be chosen.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FontEntry {
    pub info: FaceInfo,
    /// The user added it, and can remove it.
    pub own: bool,
}

/// What became of fonts that were imported.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Report {
    /// Families that are new.
    pub added: Vec<String>,
    /// How many files were there already.
    pub known: usize,
    /// With the reasons.
    pub failed: Vec<(String, String)>,
    /// The first of the fonts, if all of them are of one family.
    pub font: Option<FontRef>,
    /// It will be gone once the program ends.
    pub forgotten: bool,
}

impl Report {
    pub fn text(&self) -> String {
        let mut parts = Vec::new();
        match &self.added[..] {
            [] if self.known == 1 => parts.push("You have this font already".into()),
            [] if self.known > 1 => parts.push("You have these fonts already".into()),
            [] => {}
            [one] => parts.push(format!("Added the font {one}")),
            few if few.len() <= 3 => {
                parts.push(format!("Added {} fonts: {}", few.len(), few.join(", ")));
            }
            many => parts.push(format!("Added {} fonts", many.len())),
        }
        if self.forgotten && !self.added.is_empty() {
            parts.push("In this window they are only there until you close it".into());
        }
        for (name, reason) in self.failed.iter().take(2) {
            parts.push(format!("{name} did not work: {reason}"));
        }
        if self.failed.len() > 2 {
            parts.push(format!("{} more did not work", self.failed.len() - 2));
        }
        if parts.is_empty() {
            parts.push("There are no fonts in this file".into());
        }
        parts.join(". ")
    }
}

/// A text as it looks.
pub(crate) struct Drawn {
    /// What it was drawn from, with the box around it.
    pub text: Arc<TextBlock>,
    pub tiles: Vec<(TileCoord, Vec<u8>)>,
    /// Characters that no font has.
    pub missing: Vec<char>,
    /// Its own font is not there.
    pub replaced: bool,
}

/// From the thread for fonts.
pub(crate) enum FontNews {
    /// All there are now.
    Fonts(Vec<FontEntry>),
    /// The text that was asked for, or that it cannot be drawn or is not wanted any more.
    Drawn(Option<Drawn>),
    /// The text of a layer, unless it is better left as it is.
    Redrawn(LayerId, Arc<TextBlock>, Option<Drawn>),
    /// The name of a font, written with it.
    Sample(FontKey, Sample),
    /// A font of the system that has characters the interface lacks.
    Helper(Bytes, u32),
    Imported(Report),
}

/// The hash of its file, and which one in there it is.
pub(crate) type FontKey = (u64, u32);

pub(crate) fn key(info: &FaceInfo) -> FontKey {
    (info.hash, info.index)
}

enum Stored {
    /// In the folder.
    File,
    Memory(Vec<u8>),
}

enum Task {
    /// Whoever waits for it gets it, and otherwise it is news.
    Draw(
        Arc<TextBlock>,
        CanvasSize,
        Option<SyncSender<Option<Drawn>>>,
    ),
    /// Only if it will look as it did.
    Redraw(LayerId, Arc<TextBlock>, CanvasSize),
    Sample(FaceInfo, usize),
    Add(Vec<(Vec<FaceInfo>, Stored)>, Vec<(String, String)>),
    Remove(u64),
}

/// Where the fonts are kept.
#[derive(Clone)]
pub(crate) struct FontFolder {
    pub path: Option<PathBuf>,
    /// Only one instance of the program at a time writes there.
    pub writes: bool,
}

impl FontFolder {
    fn file(&self, hash: u64) -> Option<PathBuf> {
        let path = self.path.as_ref()?;
        Some(path.join(format!("{hash:016x}.{EXTENSION}")))
    }

    fn writable(&self) -> Option<&Path> {
        self.path.as_deref().filter(|_| self.writes)
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Index {
    fonts: Vec<FaceInfo>,
}

/// What the render thread has of all this.
pub(crate) struct Fonts {
    tasks: Option<Sender<Task>>,
    writer: Option<JoinHandle<()>>,
    import: Option<JoinHandle<()>>,
    stop: Arc<AtomicBool>,
    folder: FontFolder,
    send: Arc<dyn Fn(FontNews) + Send + Sync>,
}

impl Fonts {
    pub fn start(
        folder: FontFolder,
        send: impl Fn(FontNews) + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let (tasks, receiver) = channel();
        let send: Arc<dyn Fn(FontNews) + Send + Sync> = Arc::new(send);
        let (own_folder, own_send) = (folder.clone(), send.clone());
        let writer = std::thread::Builder::new()
            .name("fonts".into())
            .spawn(move || Writer::new(own_folder, own_send).run(&receiver))?;
        Ok(Self {
            tasks: Some(tasks),
            writer: Some(writer),
            import: None,
            stop: Arc::new(AtomicBool::new(false)),
            folder,
            send,
        })
    }

    fn ask(&self, task: Task) {
        // It only ends before this does if something is very wrong.
        let sent = self.tasks.as_ref().map(|tasks| tasks.send(task));
        if !matches!(sent, Some(Ok(()))) {
            log::error!("the thread for fonts is gone");
        }
    }

    pub fn draw(&self, text: Arc<TextBlock>, canvas: CanvasSize) {
        self.ask(Task::Draw(text, canvas, None));
    }

    /// The same at once, or `None` if it cannot be drawn.
    pub fn draw_now(&self, text: Arc<TextBlock>, canvas: CanvasSize) -> Option<Drawn> {
        self.draw_within(PATIENCE, text, canvas).ok().flatten()
    }

    /// The same, or an error if it takes longer than this.
    pub fn draw_within(
        &self,
        time: Duration,
        text: Arc<TextBlock>,
        canvas: CanvasSize,
    ) -> Result<Option<Drawn>, RecvTimeoutError> {
        let (reply, drawn) = sync_channel(1);
        self.ask(Task::Draw(text, canvas, Some(reply)));
        drawn.recv_timeout(time)
    }

    /// Make a text sharp again that is on this layer.
    pub fn redraw(&self, layer: LayerId, text: Arc<TextBlock>, canvas: CanvasSize) {
        self.ask(Task::Redraw(layer, text, canvas));
    }

    pub fn sample(&self, font: FaceInfo, height: usize) {
        self.ask(Task::Sample(font, height));
    }

    pub fn remove(&self, hash: u64) {
        self.ask(Task::Remove(hash));
    }

    pub fn is_importing(&self) -> bool {
        self.import.as_ref().is_some_and(|t| !t.is_finished())
    }

    /// Add all fonts in these files.
    pub fn import(&mut self, paths: Vec<PathBuf>) -> io::Result<()> {
        let Some(tasks) = self.tasks.clone() else {
            return Ok(());
        };
        let (folder, stop, send) = (self.folder.clone(), self.stop.clone(), self.send.clone());
        let import = move || {
            let read = AssertUnwindSafe(|| read_files(&paths, &folder, &stop));
            let (found, failed) = catch_unwind(read).unwrap_or_else(|_| {
                let failed = ("It".to_owned(), "the file is damaged".to_owned());
                (Vec::new(), vec![failed])
            });
            if tasks.send(Task::Add(found, failed)).is_err() {
                send(FontNews::Imported(Report::default()));
            }
        };
        // Android's report of panics knows this name, as it knows the other one.
        let thread = std::thread::Builder::new().name("fonts".into());
        self.import = Some(thread.spawn(import)?);
        Ok(())
    }

    /// Returns once everything is on disk.
    pub fn finish(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.tasks = None;
        for thread in [self.import.take(), self.writer.take()] {
            if thread.is_some_and(|thread| thread.join().is_err()) {
                log::error!("the thread for fonts panicked");
            }
        }
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

type Failed = Vec<(String, String)>;

fn read_files(
    paths: &[PathBuf],
    folder: &FontFolder,
    stop: &AtomicBool,
) -> (Vec<(Vec<FaceInfo>, Stored)>, Failed) {
    let (mut all, mut failed) = (Vec::new(), Vec::new());
    for path in paths {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let file = fs::File::open(path).and_then(|file| Ok((file.metadata()?.len(), file)));
        let file = match file {
            Ok((size, file)) if size <= MOST_FILE => file,
            Ok(_) => {
                failed.push((name.into_owned(), "it is too large".into()));
                continue;
            }
            Err(e) => {
                failed.push((name.into_owned(), e.to_string()));
                continue;
            }
        };
        let mut unsaved = Vec::new();
        let mut keep = |Found { name, bytes, faces }: Found| {
            let Some(hash) = faces.first().map(|face| face.hash) else {
                return;
            };
            match folder.file(hash).filter(|_| folder.writes) {
                Some(path) => match write(&path, &bytes) {
                    Ok(()) => all.push((faces, Stored::File)),
                    Err(e) => unsaved.push((name, format!("it could not be saved: {e}"))),
                },
                None => all.push((faces, Stored::Memory(bytes))),
            }
        };
        let is_done = || stop.load(Ordering::Relaxed);
        let file = io::BufReader::new(file);
        failed.extend(read_fonts(&name, file, &is_done, &mut keep));
        failed.extend(unsaved);
    }
    (all, failed)
}

/// Either all of it is there afterwards, or what was there before.
fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if fs::metadata(path).is_ok_and(|file| file.len() == bytes.len() as u64)
        && path.extension().is_some_and(|e| e == EXTENSION)
    {
        // Its name says what is in it.
        return Ok(());
    }
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let new = path.with_extension("new");
    let mut file = fs::File::create(&new)?;
    io::Write::write_all(&mut file, bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&new, path)
}

/// Fonts that come with the interface, which have many symbols.
fn symbols() -> Vec<Bytes> {
    let fonts = egui::FontDefinitions::default();
    let data = ["NotoEmoji-Regular", "emoji-icon-font"].map(|name| fonts.font_data.get(name));
    let data = data.into_iter().flatten();
    data.map(|data| data.font.clone()).collect()
}

fn system_folders() -> Vec<PathBuf> {
    if cfg!(target_os = "android") {
        vec!["/system/fonts".into()]
    } else if cfg!(windows) {
        let windows = std::env::var_os("WINDIR").unwrap_or_else(|| "C:/Windows".into());
        vec![PathBuf::from(windows).join("Fonts")]
    } else {
        vec!["/usr/share/fonts".into()]
    }
}

/// What the thread has.
struct Writer {
    book: Book,
    folder: FontFolder,
    /// Files of the user.
    own: Vec<u64>,
    /// How many fonts of the system the interface knows.
    told: usize,
    send: Arc<dyn Fn(FontNews) + Send + Sync>,
}

impl Writer {
    fn new(folder: FontFolder, send: Arc<dyn Fn(FontNews) + Send + Sync>) -> Self {
        let mut new = Self {
            book: Book::new(symbols(), system_folders()),
            folder,
            own: Vec::new(),
            told: 0,
            send,
        };
        new.open();
        new.tell();
        new
    }

    /// Find the fonts of the user.
    fn open(&mut self) {
        let Some(folder) = self.folder.path.clone() else {
            return;
        };
        let Ok(files) = fs::read_dir(&folder) else {
            // There are none yet.
            return;
        };
        let index = fs::read(folder.join(INDEX)).ok();
        let index = index.and_then(|bytes| serde_json::from_slice::<Index>(&bytes).ok());
        let index = index.unwrap_or_default();
        let mut changed = false;
        let mut paths: Vec<_> = files.flatten().map(|file| file.path()).collect();
        paths.sort();
        for path in paths {
            let is_font = path.extension().is_some_and(|e| e == EXTENSION);
            let hash = path.file_stem().and_then(|stem| stem.to_str());
            let hash = hash.and_then(|hash| u64::from_str_radix(hash, 16).ok());
            let Some(hash) = hash.filter(|_| is_font) else {
                continue;
            };
            let known = index.fonts.iter().filter(|info| info.hash == hash);
            let mut infos: Vec<_> = known.cloned().collect();
            if infos.is_empty() {
                // The program ended before it was noted.
                let read = || {
                    let faces = Face::read(Arc::new(fs::read(&path).ok()?)).ok()?;
                    let infos = faces.into_iter().map(|face| face.info);
                    Some(infos.collect::<Vec<_>>())
                };
                let read = catch_unwind(AssertUnwindSafe(read)).ok().flatten();
                infos = read.unwrap_or_default();
                infos.retain(|info| info.hash == hash);
                changed = true;
            }
            if !infos.is_empty() {
                self.own.push(hash);
            }
            for info in infos {
                self.book.add(info, path.clone());
            }
        }
        if changed {
            self.note();
        }
    }

    /// Write down which fonts there are, so that not all have to be read each time.
    fn note(&self) {
        let Some(folder) = self.folder.writable() else {
            return;
        };
        let own = self.book.infos().filter(|i| self.own.contains(&i.hash));
        let fonts = own.cloned().collect();
        let saved = serde_json::to_vec(&Index { fonts }).map_err(io::Error::other);
        let saved = saved.and_then(|bytes| write(&folder.join(INDEX), &bytes));
        if let Err(e) = saved {
            // They are found without it as well.
            log::error!("could not save the list of fonts: {e}");
        }
    }

    fn tell(&self) {
        let entry = |info: &FaceInfo| FontEntry {
            own: self.own.contains(&info.hash),
            info: info.clone(),
        };
        let mut fonts: Vec<_> = self.book.infos().map(entry).collect();
        // Plain ones first in each family.
        let order = |e: &FontEntry| (e.info.family.to_lowercase(), e.info.bold, e.info.italic);
        fonts.sort_by_cached_key(order);
        (self.send)(FontNews::Fonts(fonts));
    }

    fn run(mut self, tasks: &Receiver<Task>) {
        let mut waiting = VecDeque::new();
        loop {
            if waiting.is_empty() {
                match tasks.recv() {
                    Ok(task) => waiting.push_back(task),
                    Err(_) => return,
                }
            }
            waiting.extend(tasks.try_iter());
            // What is being written comes first, and only as it is now.
            let is_draw = |task: &Task| matches!(task, Task::Draw(..));
            if let Some(last) = waiting.iter().rposition(is_draw) {
                let mut index = 0;
                waiting.retain(|task| {
                    index += 1;
                    let keep = index > last || !matches!(task, Task::Draw(.., None));
                    if !keep {
                        // Nothing else is asked for until there is an answer.
                        (self.send)(FontNews::Drawn(None));
                    }
                    keep
                });
            }
            let first = waiting.iter().position(is_draw).unwrap_or(0);
            if let Some(task) = waiting.remove(first) {
                self.work(task);
            }
        }
    }

    fn work(&mut self, task: Task) {
        match task {
            Task::Draw(text, canvas, reply) => {
                let drawn = self.draw(&text, canvas);
                match reply {
                    // Nobody may be waiting any more.
                    Some(reply) => drop(reply.send(drawn)),
                    None => (self.send)(FontNews::Drawn(drawn)),
                }
                self.help();
            }
            Task::Redraw(layer, text, canvas) => {
                // With other letters, it is better left alone.
                let drawn = self.draw(&text, canvas);
                let drawn = drawn.filter(|d| !d.replaced && d.missing.is_empty());
                (self.send)(FontNews::Redrawn(layer, text, drawn));
            }
            Task::Sample(info, height) => {
                let text = TextBlock {
                    content: info.family.clone(),
                    font: info.font_ref(),
                    bold: info.bold,
                    italic: info.italic,
                    // Room for what sticks out of a line.
                    size: height as f32 * 0.7,
                    ..Default::default()
                };
                let make = || sample(&text, &mut self.book, height, height * WIDEST_SAMPLE);
                let made = catch_unwind(AssertUnwindSafe(make));
                let made = made.unwrap_or(Sample {
                    width: 0,
                    height: 0,
                    alpha: Vec::new(),
                });
                (self.send)(FontNews::Sample(key(&info), made));
            }
            Task::Add(found, failed) => {
                let report = self.add(found, failed);
                (self.send)(FontNews::Imported(report));
            }
            Task::Remove(hash) => {
                if self.own.contains(&hash) {
                    self.own.retain(|own| *own != hash);
                    self.book.remove(hash);
                    self.note();
                    if let Some(path) = self.folder.file(hash).filter(|_| self.folder.writes)
                        && let Err(e) = fs::remove_file(&path)
                    {
                        log::error!("could not remove {}: {e}", path.display());
                    }
                    self.tell();
                }
            }
        }
    }

    fn draw(&mut self, text: &Arc<TextBlock>, canvas: CanvasSize) -> Option<Drawn> {
        let draw = || {
            let layout = Layout::new(text, &mut self.book);
            let tiles = text_engine::draw(text, &layout, canvas);
            (layout, tiles)
        };
        // Nobody can check all that may be wrong with a font.
        let (layout, tiles) = catch_unwind(AssertUnwindSafe(draw)).ok()?;
        let bounds: [Vec2; 2] = layout.bounds;
        Some(Drawn {
            text: Arc::new(TextBlock {
                bounds,
                ..TextBlock::clone(text)
            }),
            tiles,
            missing: layout.missing,
            replaced: layout.replaced,
        })
    }

    /// Give the interface the fonts that it lacks to show what is being typed.
    fn help(&mut self) {
        let new = self.book.from_system().iter().skip(self.told);
        for face in new {
            if self.told < MOST_HELPERS {
                let bytes = face.data().clone();
                (self.send)(FontNews::Helper(bytes, face.info.index));
            }
            self.told += 1;
        }
    }

    fn add(&mut self, found: Vec<(Vec<FaceInfo>, Stored)>, failed: Failed) -> Report {
        let mut report = Report {
            failed,
            forgotten: self.folder.writable().is_none(),
            ..Default::default()
        };
        let mut first = None;
        for (faces, stored) in found {
            let Some(info) = faces.first() else {
                continue;
            };
            let hash = info.hash;
            first.get_or_insert(info.font_ref());
            if self.book.infos().any(|known| known.hash == hash) {
                report.known += 1;
                // It comes with the app, and would be there twice the next time.
                let file = self.folder.file(hash);
                let file = file.filter(|_| !self.own.contains(&hash));
                if let (Some(file), Stored::File) = (file, stored) {
                    let _ = fs::remove_file(file);
                }
                continue;
            }
            for face in &faces {
                if !report.added.contains(&face.family) {
                    report.added.push(face.family.clone());
                }
            }
            match stored {
                Stored::File => {
                    let path = self.folder.file(hash).unwrap_or_default();
                    for face in faces {
                        self.book.add(face, path.clone());
                    }
                }
                Stored::Memory(bytes) => {
                    for face in Face::read(Arc::new(bytes)).unwrap_or_default() {
                        self.book.keep(face);
                    }
                }
            }
            self.own.push(hash);
        }
        if report.added.len() <= 1 {
            report.font = first;
        }
        if !report.added.is_empty() {
            self.note();
            self.tell();
        }
        report
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use text_engine::BUILT_IN;

    struct Folder(PathBuf);

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn folder(name: &str) -> Folder {
        let name = format!("i-create-{}-fonts-{name}", std::process::id());
        let folder = Folder(std::env::temp_dir().join(name));
        let _ = fs::remove_dir_all(&folder.0);
        fs::create_dir_all(&folder.0).unwrap();
        folder
    }

    /// Like Bangers, but called `name`, which has to be just as long.
    pub(crate) fn font(name: &str) -> Vec<u8> {
        let wide = |name: &str| -> Vec<u8> { name.bytes().flat_map(|c| [0, c]).collect() };
        let mut bytes = BUILT_IN[7].1.to_vec();
        for (old, new) in [
            (wide("Bangers"), wide(name)),
            (b"Bangers".to_vec(), name.into()),
        ] {
            assert_eq!(old.len(), new.len());
            for at in 0..bytes.len() - old.len() {
                if bytes[at..].starts_with(&old) {
                    bytes[at..at + old.len()].copy_from_slice(&new);
                }
            }
        }
        bytes
    }

    fn open(path: &Path, writes: bool) -> (Fonts, Receiver<FontNews>) {
        let (sender, news) = channel();
        let folder = FontFolder {
            path: Some(path.to_owned()),
            writes,
        };
        let send = move |news| drop(sender.send(news));
        (Fonts::start(folder, send).unwrap(), news)
    }

    fn list(news: &Receiver<FontNews>) -> Vec<FontEntry> {
        loop {
            match news.recv_timeout(Duration::from_secs(60)).unwrap() {
                FontNews::Fonts(fonts) => return fonts,
                _ => continue,
            }
        }
    }

    fn report(news: &Receiver<FontNews>) -> Report {
        loop {
            match news.recv_timeout(Duration::from_secs(60)).unwrap() {
                FontNews::Imported(report) => return report,
                _ => continue,
            }
        }
    }

    #[test]
    fn fonts_of_the_user_stay() {
        let folder = folder("stay");
        let (inbox, home) = (folder.0.join("inbox"), folder.0.join("fonts"));
        fs::create_dir_all(&inbox).unwrap();
        // Android does not always know what a file is called.
        let file = inbox.join("document-17");
        fs::write(&file, font("Quillon")).unwrap();
        let broken = inbox.join("broken.ttf");
        fs::write(&broken, &font("Brokens")[..3000]).unwrap();
        let known = inbox.join("Bangers.ttf");
        fs::write(&known, BUILT_IN[7].1).unwrap();

        let (mut fonts, news) = open(&home, true);
        assert!(list(&news).iter().all(|entry| !entry.own));
        fonts
            .import(vec![file.clone(), broken, known.clone()])
            .unwrap();
        let all = list(&news);
        let own: Vec<_> = all.iter().filter(|entry| entry.own).collect();
        assert_eq!(own.len(), 1);
        assert_eq!(own[0].info.family, "Quillon");
        let told = report(&news);
        assert_eq!(told.added, ["Quillon"]);
        assert_eq!((told.known, told.failed.len()), (1, 1));
        let text = told.text();
        assert!(text.starts_with("Added the font Quillon. broken.ttf did not"));
        // Not twice.
        fonts.import(vec![file]).unwrap();
        assert_eq!(report(&news).text(), "You have this font already");
        fonts.finish();

        // Even without the list.
        fs::remove_file(home.join(INDEX)).unwrap();
        fs::write(home.join("0123.font"), b"no font at all").unwrap();
        let (fonts, news) = open(&home, true);
        let own = list(&news).into_iter().find(|entry| entry.own).unwrap();
        assert_eq!(own.info.family, "Quillon");
        fonts.remove(own.info.hash);
        assert!(list(&news).iter().all(|entry| !entry.own));
        fonts.finish();
        let (_fonts, news) = open(&home, true);
        assert!(list(&news).iter().all(|entry| !entry.own));
    }

    #[test]
    fn a_second_window_writes_nothing() {
        let folder = folder("second");
        let (file, home) = (folder.0.join("a.ttf"), folder.0.join("fonts"));
        fs::write(&file, font("Quillon")).unwrap();
        let (mut fonts, news) = open(&home, false);
        fonts.import(vec![file]).unwrap();
        let told = report(&news);
        assert!(told.forgotten && told.added == ["Quillon"]);
        assert!(!home.exists());
        let text = TextBlock {
            content: "A".into(),
            font: told.font.unwrap(),
            ..Default::default()
        };
        let drawn = fonts.draw_now(Arc::new(text), CanvasSize::new(300, 300));
        assert!(drawn.is_some_and(|drawn| !drawn.replaced && !drawn.tiles.is_empty()));
    }

    #[test]
    fn samples_and_texts_come_back() {
        let folder = folder("samples");
        let (fonts, news) = open(&folder.0.join("fonts"), true);
        let all = list(&news);
        assert!(all.len() >= 8);
        fonts.sample(all[0].info.clone(), 40);
        let canvas = CanvasSize::new(400, 400);
        let text = |content: &str, family: &str| {
            Arc::new(TextBlock {
                content: content.into(),
                font: FontRef {
                    family: family.into(),
                    ..Default::default()
                },
                ..Default::default()
            })
        };
        for i in 0..20 {
            fonts.draw(text(&format!("Hi {i}"), "Bangers"), canvas);
        }
        fonts.redraw(LayerId(1), text("Lost", "Nowhere"), canvas);
        fonts.redraw(LayerId(2), text("Here", "Bangers"), canvas);
        let (mut sampled, mut last) = (false, String::new());
        loop {
            match news.recv_timeout(Duration::from_secs(60)).unwrap() {
                FontNews::Sample(_, sample) => {
                    assert_eq!(sample.alpha.len(), sample.width * sample.height);
                    sampled = true;
                }
                FontNews::Drawn(Some(drawn)) => last = drawn.text.content.clone(),
                FontNews::Redrawn(layer, words, drawn) => {
                    let has_font = layer == LayerId(2);
                    assert_eq!(drawn.is_some(), has_font, "the other one has no font");
                    if has_font {
                        assert_eq!(words, text("Here", "Bangers"));
                        break;
                    }
                }
                _ => {}
            }
        }
        assert!(sampled);
        assert_eq!(last, "Hi 19");
    }

    /// Or whoever asked would wait for it, and ask for nothing else.
    #[test]
    fn a_text_that_is_not_wanted_any_more_is_still_answered() {
        let folder = folder("answer");
        let (fonts, news) = open(&folder.0.join("fonts"), true);
        let text = Arc::new(TextBlock {
            content: "Hi".into(),
            ..Default::default()
        });
        let canvas = CanvasSize::new(300, 300);
        // Both wait until the fonts were read.
        fonts.draw(text.clone(), canvas);
        assert!(fonts.draw_now(text, canvas).is_some());
        fonts.finish();
        let is_answer = |news: &FontNews| matches!(news, FontNews::Drawn(_));
        assert_eq!(news.iter().filter(is_answer).count(), 1);
    }
}
