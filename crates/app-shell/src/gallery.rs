use crate::files::Stamp;
use crate::new_canvas::{CanvasSettings, Plan};
use crate::tablet::TabletSettings;
use core_engine::CanvasSize;
use document_io::{EXTENSION, Picture, read_meta, read_preview};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};

/// Where artworks go when they are deleted.
const DELETED: &str = ".deleted";
const NOTES: &str = "gallery.json";
const MAX_NAME_CHARS: usize = 80;
/// Linux and Android stop at 255, and a number and two endings may follow.
const MAX_NAME_BYTES: usize = 200;

/// Changes to the files of the gallery.
#[derive(Clone, Debug, PartialEq)]
pub enum GalleryOp {
    Rename(PathBuf, String),
    Duplicate(PathBuf),
    /// Into a folder, or out of all of them. Also brings deleted ones back.
    Move(PathBuf, Option<String>),
    Favorite(PathBuf, bool),
    Delete(PathBuf),
    /// Only for those that are deleted already.
    Erase(PathBuf),
    AddFolder(String),
    /// What was in it ends up outside of all folders.
    RemoveFolder(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Orientation {
    Portrait,
    Landscape,
    Square,
}

impl Orientation {
    pub fn of(size: CanvasSize) -> Self {
        match size.width.cmp(&size.height) {
            std::cmp::Ordering::Less => Self::Portrait,
            std::cmp::Ordering::Equal => Self::Square,
            std::cmp::Ordering::Greater => Self::Landscape,
        }
    }
}

/// A file in the gallery.
#[derive(Clone, Debug, PartialEq)]
pub struct Artwork {
    pub path: PathBuf,
    pub name: String,
    pub folder: Option<String>,
    pub deleted: bool,
    pub favorite: bool,
    pub stamp: Stamp,
    pub size: CanvasSize,
    pub layers: usize,
    /// Seconds.
    pub painted: u64,
    /// Why it cannot be read.
    pub problem: Option<String>,
}

impl Artwork {
    fn read(path: &Path) -> Option<Self> {
        let stamp = Stamp::of(path)?;
        let (size, layers, painted, problem) = match read_meta(path) {
            Ok(meta) => (meta.size, meta.layers.layers().len(), meta.painted, None),
            Err(e) => (CanvasSize::new(1, 1), 0, 0, Some(e.to_string())),
        };
        Some(Self {
            path: path.into(),
            name: path.file_stem()?.to_string_lossy().into_owned(),
            folder: None,
            deleted: false,
            favorite: false,
            stamp,
            size,
            layers,
            painted,
            problem,
        })
    }

    pub fn orientation(&self) -> Orientation {
        Orientation::of(self.size)
    }

    pub fn aspect(&self) -> f32 {
        self.size.width as f32 / self.size.height as f32
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Notes {
    /// Relative to the gallery, with forward slashes.
    favorites: BTreeSet<String>,
    canvases: CanvasSettings,
    tablet: TabletSettings,
    /// Out of 100, for all brushes.
    stabilizer: u8,
    /// The other way round, so that it is on for everyone at first.
    no_timelapse: bool,
}

/// Which picture of an artwork.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PictureKey {
    pub path: PathBuf,
    pub stamp: Stamp,
    pub large: bool,
}

/// All artworks that belong to the app: the files in one folder and its subfolders. There is
/// nothing else to get out of step with them, so they may as well be changed from outside.
pub struct Gallery {
    root: PathBuf,
    notes: Notes,
    /// There are more in the file, but it could not be read.
    notes_missing: bool,
    /// They were found later, and whoever shows the canvas settings does not know.
    plans_found: bool,
    /// `set_tablet` was called in this run, so late-read notes must not overwrite it.
    tablet_set: bool,
    /// The same for the stabilizer.
    stabilizer_set: bool,
    timelapse_set: bool,
    /// Latest first.
    pub artworks: Vec<Artwork>,
    pub folders: Vec<String>,
    /// Not on disk yet, but not free either.
    reserved: Option<PathBuf>,
    wanted: Sender<PictureKey>,
}

impl Gallery {
    /// `loaded` is called from another thread with the pictures that were asked for.
    pub fn open(
        root: &Path,
        loaded: impl Fn(PictureKey, Option<Picture>) + Send + 'static,
    ) -> std::io::Result<Self> {
        std::fs::create_dir_all(root)?;
        let notes = read_notes(&root.join(NOTES));
        if let Err(e) = &notes {
            log::error!("could not read {NOTES}: {e}");
        }
        let (wanted, asked) = channel();
        // Ends when `wanted` is dropped.
        std::thread::Builder::new()
            .name("gallery".into())
            .spawn(move || load_pictures(&asked, loaded))?;
        let mut gallery = Self {
            root: root.into(),
            notes_missing: notes.is_err(),
            plans_found: false,
            tablet_set: false,
            stabilizer_set: false,
            timelapse_set: false,
            notes: notes.unwrap_or_default(),
            artworks: Vec::new(),
            folders: Vec::new(),
            reserved: None,
            wanted,
        };
        gallery.scan();
        Ok(gallery)
    }

    /// Whether this is, or would be, one of ours.
    pub fn contains(&self, path: &Path) -> bool {
        path.starts_with(&self.root)
    }

    pub fn canvases(&self) -> &CanvasSettings {
        &self.notes.canvases
    }

    pub fn set_canvases(&mut self, canvases: CanvasSettings) {
        self.notes.canvases = canvases;
        self.try_save_notes();
    }

    pub fn tablet(&self) -> &TabletSettings {
        &self.notes.tablet
    }

    pub fn set_tablet(&mut self, settings: TabletSettings) {
        self.notes.tablet = settings;
        self.tablet_set = true;
        self.try_save_notes();
    }

    /// For all brushes, 0..=1.
    pub fn stabilizer(&self) -> f32 {
        self.notes.stabilizer.min(100) as f32 / 100.0
    }

    /// Only writes it down if it is different.
    pub fn set_stabilizer(&mut self, share: f32) {
        let stabilizer = (share.clamp(0.0, 1.0) * 100.0).round() as u8;
        if self.notes.stabilizer != stabilizer {
            self.notes.stabilizer = stabilizer;
            self.stabilizer_set = true;
            self.try_save_notes();
        }
    }

    /// Whether to record how drawings come to be.
    pub fn records(&self) -> bool {
        !self.notes.no_timelapse
    }

    pub fn set_records(&mut self, records: bool) {
        if self.records() != records {
            self.notes.no_timelapse = !records;
            self.timelapse_set = true;
            self.try_save_notes();
        }
    }

    /// All plans of the user, if some of them only turned up after the start.
    pub fn take_found_plans(&mut self) -> Option<Vec<Plan>> {
        std::mem::take(&mut self.plans_found).then(|| self.notes.canvases.own.clone())
    }

    pub fn ask_for(&self, key: PictureKey) {
        // Fails only if the thread is gone, and then there are no pictures.
        let _ = self.wanted.send(key);
    }

    /// Look at all files again. Those that did not change are not read again.
    pub fn scan(&mut self) {
        let mut known = std::mem::take(&mut self.artworks);
        self.folders.clear();
        let mut places = vec![(self.root.clone(), None)];
        for entry in entries(&self.root) {
            let name = entry.file_name().to_string_lossy().into_owned();
            if entry.path().is_dir() {
                if !name.starts_with('.') {
                    self.folders.push(name.clone());
                }
                places.push((entry.path(), Some(name)));
            }
        }
        self.folders.sort_by_key(|name| name.to_lowercase());
        for (place, folder) in places {
            let deleted = folder.as_deref() == Some(DELETED);
            let folder = folder.filter(|name| !name.starts_with('.'));
            if folder.is_none() && !deleted && place != self.root {
                continue;
            }
            for entry in entries(&place) {
                let path = entry.path();
                if !path.extension().is_some_and(|e| e == EXTENSION) || !path.is_file() {
                    continue;
                }
                let same = |a: &Artwork| a.path == path && Stamp::of(&path) == Some(a.stamp);
                let artwork = match known.iter().position(same) {
                    Some(index) => Some(known.swap_remove(index)),
                    None => Artwork::read(&path),
                };
                if let Some(artwork) = artwork {
                    self.artworks.push(Artwork {
                        folder: folder.clone(),
                        deleted,
                        favorite: self.notes.favorites.contains(&self.key(&path)),
                        ..artwork
                    });
                }
            }
        }
        self.artworks.sort_by(|a, b| {
            (b.stamp.modified().cmp(&a.stamp.modified())).then(a.name.cmp(&b.name))
        });
    }

    fn key(&self, path: &Path) -> String {
        let path = path.strip_prefix(&self.root).unwrap_or(path);
        path.to_string_lossy().replace('\\', "/")
    }

    /// A name that is still free, close to the one that is wanted.
    pub fn free_path(&self, name: &str, folder: Option<&str>) -> PathBuf {
        self.free(&self.place(folder), name)
    }

    fn free(&self, place: &Path, name: &str) -> PathBuf {
        let name = file_name(name);
        // Some systems do not care about upper and lower case.
        let lower = |path: &Path| path.to_string_lossy().to_lowercase();
        let reserved = self.reserved.as_deref().map(lower);
        let mut path = place.join(format!("{name}.{EXTENSION}"));
        let mut number = 2;
        while path.exists() || reserved.as_ref() == Some(&lower(&path)) {
            path = place.join(format!("{name} {number}.{EXTENSION}"));
            number += 1;
        }
        path
    }

    fn place(&self, folder: Option<&str>) -> PathBuf {
        let Some(folder) = folder else {
            return self.root.clone();
        };
        if self.folders.iter().any(|known| known == folder) {
            return self.root.join(folder);
        }
        let name = file_name(folder);
        let place = self.root.join(&name);
        // The same folder under two names would look like two.
        let same = |known: &&String| known.to_lowercase() == name.to_lowercase();
        match self.folders.iter().find(same) {
            Some(known) if place.exists() => self.root.join(known),
            _ => place,
        }
    }

    /// Whether the folder that this file was in is gone. The gallery itself comes back.
    pub fn lost_folder(&self, path: &Path) -> bool {
        // If that fails, so does writing to it, which gets reported.
        let _ = std::fs::create_dir_all(&self.root);
        path.parent()
            .is_some_and(|place| place != self.root && !place.is_dir())
    }

    /// Returns where the artwork is now, if that changed. Nothing takes the name of the `open`
    /// document, which may not be on disk yet.
    pub fn apply(
        &mut self,
        op: &GalleryOp,
        open: Option<&Path>,
    ) -> Result<Option<PathBuf>, String> {
        self.reserved = open.map(Into::into);
        let result = self.change(op).map_err(|e| e.to_string());
        self.reserved = None;
        self.scan();
        result
    }

    fn change(&mut self, op: &GalleryOp) -> std::io::Result<Option<PathBuf>> {
        match op {
            GalleryOp::Rename(path, name) => {
                if self.reserved.as_ref() == Some(path) {
                    self.reserved = None;
                }
                let place = path.parent().unwrap_or(&self.root);
                let wanted = place.join(format!("{}.{EXTENSION}", file_name(name)));
                let real = |path: &Path| std::fs::canonicalize(path).ok();
                let lower = |path: &Path| path.to_string_lossy().to_lowercase();
                // If only upper and lower case differ, the file may be in its own way. A link
                // to the other one is not the same.
                let same = lower(path) == lower(&wanted)
                    && !path.is_symlink()
                    && real(&wanted).is_some_and(|there| real(path) == Some(there));
                let to = if same { wanted } else { self.free(place, name) };
                self.relocate(path, to).map(Some)
            }
            GalleryOp::Duplicate(path) => {
                let name = path.file_stem().unwrap_or_default().to_string_lossy();
                let place = path.parent().unwrap_or(&self.root);
                let to = self.free(place, &format!("{name} copy"));
                // Under another name until it is complete.
                let part = to.with_extension("copying");
                let copied = std::fs::copy(path, &part).and_then(|_| std::fs::rename(&part, &to));
                if copied.is_err() {
                    let _ = std::fs::remove_file(&part);
                }
                copied.map(|()| None)
            }
            GalleryOp::Move(path, folder) => {
                let place = self.place(folder.as_deref());
                self.relocate_into(path, &place).map(Some)
            }
            GalleryOp::Favorite(path, on) => {
                let key = self.key(path);
                if *on {
                    self.notes.favorites.insert(key);
                } else {
                    self.notes.favorites.remove(&key);
                }
                self.save_notes().map(|()| None)
            }
            GalleryOp::Delete(path) => {
                let place = self.root.join(DELETED);
                std::fs::create_dir_all(&place)?;
                self.relocate_into(path, &place).map(Some)
            }
            GalleryOp::Erase(path) => {
                if path.starts_with(self.root.join(DELETED)) {
                    std::fs::remove_file(path)?;
                    // Or the next one with this name would be a favourite.
                    if self.notes.favorites.remove(&self.key(path)) {
                        self.try_save_notes();
                    }
                }
                Ok(None)
            }
            GalleryOp::AddFolder(name) => {
                std::fs::create_dir_all(self.place(Some(name))).map(|()| None)
            }
            GalleryOp::RemoveFolder(name) => {
                let place = self.root.join(name);
                for entry in entries(&place) {
                    if entry.path().extension().is_some_and(|e| e == EXTENSION) {
                        let root = self.root.clone();
                        self.relocate_into(&entry.path(), &root)?;
                    }
                }
                // Refuses if there is something else in it.
                std::fs::remove_dir(place).map(|()| None)
            }
        }
    }

    fn relocate_into(&mut self, path: &Path, place: &Path) -> std::io::Result<PathBuf> {
        if path.parent() == Some(place) {
            return Ok(path.into());
        }
        let name = path.file_stem().unwrap_or_default().to_string_lossy();
        self.relocate(path, self.free(place, &name))
    }

    fn relocate(&mut self, from: &Path, to: PathBuf) -> std::io::Result<PathBuf> {
        std::fs::rename(from, &to)?;
        if self.notes.favorites.remove(&self.key(from)) {
            self.notes.favorites.insert(self.key(&to));
            self.try_save_notes();
        }
        Ok(to)
    }

    /// For when the files are changed already. Otherwise the notes go with the next change.
    fn try_save_notes(&mut self) {
        if let Err(e) = self.save_notes() {
            log::error!("could not save {NOTES}: {e}");
        }
    }

    fn save_notes(&mut self) -> std::io::Result<()> {
        if self.notes_missing {
            let mut found = read_notes(&self.root.join(NOTES))?;
            self.notes.favorites.append(&mut found.favorites);
            for plan in found.canvases.own {
                if !self.notes.canvases.own.contains(&plan) {
                    self.notes.canvases.own.push(plan);
                }
            }
            if !self.tablet_set {
                self.notes.tablet = found.tablet;
            }
            if !self.stabilizer_set {
                self.notes.stabilizer = found.stabilizer;
            }
            if !self.timelapse_set {
                self.notes.no_timelapse = found.no_timelapse;
            }
            self.notes_missing = false;
            self.plans_found = true;
        }
        let part = self.root.join(format!("{NOTES}.saving"));
        std::fs::write(&part, serde_json::to_vec_pretty(&self.notes)?)?;
        std::fs::rename(part, self.root.join(NOTES))
    }
}

fn entries(folder: &Path) -> impl Iterator<Item = std::fs::DirEntry> + use<> {
    std::fs::read_dir(folder).into_iter().flatten().flatten()
}

/// Fails if there may be something in the file that cannot be read right now.
fn read_notes(path: &Path) -> std::io::Result<Notes> {
    let mut read = std::fs::read(path);
    for _ in 0..5 {
        if !matches!(&read, Err(e) if e.kind() != std::io::ErrorKind::NotFound) {
            break;
        }
        // Virus scanners and the like hold on to files for a moment.
        std::thread::sleep(std::time::Duration::from_millis(20));
        read = std::fs::read(path);
    }
    let bytes = match read {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Notes::default()),
        read => read?,
    };
    serde_json::from_slice(&bytes).or_else(|e| {
        log::error!("{} is damaged: {e}", path.display());
        // Out of the way of the next one, but not lost.
        std::fs::rename(path, path.with_extension("damaged.json"))?;
        Ok(Notes::default())
    })
}

/// The closest name that all systems accept for a file.
pub fn file_name(name: &str) -> String {
    let allowed = |c: &char| !c.is_control() && !r#"\/:*?"<>|"#.contains(*c);
    let mut name: String = name.chars().filter(allowed).take(MAX_NAME_CHARS).collect();
    name.truncate(name.floor_char_boundary(MAX_NAME_BYTES));
    let name = name
        .trim()
        .trim_start_matches('.')
        .trim_end_matches(['.', ' ']);
    // Windows still reserves the names of its oldest devices, with any extension.
    let device = name.split('.').next().unwrap_or_default().to_uppercase();
    let numbered = |kind| {
        let number = device.strip_prefix(kind);
        number.is_some_and(|n: &str| n.len() == 1 && n.chars().all(|c| c.is_ascii_digit()))
    };
    if ["CON", "PRN", "AUX", "NUL"].contains(&device.as_str()) || numbered("COM") || numbered("LPT")
    {
        return format!("_{name}");
    }
    if name.is_empty() {
        "Untitled".into()
    } else {
        name.into()
    }
}

fn load_pictures(asked: &Receiver<PictureKey>, loaded: impl Fn(PictureKey, Option<Picture>)) {
    let mut waiting = Vec::new();
    loop {
        if waiting.is_empty() {
            match asked.recv() {
                Ok(key) => waiting.push(key),
                Err(_) => return,
            }
        }
        waiting.extend(asked.try_iter());
        // What was asked for last is what can be seen now.
        let key = waiting.pop().expect("there is at least one");
        let picture = read_preview(&key.path, key.large);
        if let Err(e) = &picture {
            log::warn!("no preview of {}: {e}", key.path.display());
        }
        loaded(key, picture.ok());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_engine::LayerStack;
    use document_io::{DocumentWriter, Meta};

    struct Folder(PathBuf);

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn folder(name: &str) -> Folder {
        let name = format!("i-create-{}-{name}", std::process::id());
        Folder(std::env::temp_dir().join(name))
    }

    fn write(path: &Path, size: (u32, u32)) {
        let meta = Meta {
            size: CanvasSize::new(size.0, size.1),
            layers: LayerStack::default(),
            note: None,
            painted: 60,
        };
        let preview = Picture {
            width: 1,
            height: 1,
            rgba: vec![9, 9, 9, 255],
        };
        let writer = DocumentWriter::create(path, &meta, &preview, None).unwrap();
        writer.finish().unwrap();
    }

    fn names(gallery: &Gallery) -> Vec<String> {
        let mut names: Vec<_> = gallery
            .artworks
            .iter()
            .map(|a| gallery.key(&a.path))
            .collect();
        names.sort();
        names
    }

    #[test]
    fn artworks_can_be_organised_without_losing_any() {
        let folder = folder("gallery");
        let mut gallery = Gallery::open(&folder.0, |_, _| ()).unwrap();
        let cat = gallery.free_path("Cat", None);
        write(&cat, (300, 200));
        let mut apply = |op| {
            let moved = gallery.apply(&op, None).unwrap();
            (moved.unwrap_or_default(), names(&gallery))
        };
        apply(GalleryOp::Favorite(cat.clone(), true));
        apply(GalleryOp::AddFolder("Pets".into()));
        let (cat, _) = apply(GalleryOp::Move(cat, Some("Pets".into())));
        let (cat, all) = apply(GalleryOp::Rename(cat, "cat: big?".into()));
        assert_eq!(all, ["Pets/cat big.icreate"]);
        let (cat, all) = apply(GalleryOp::Rename(cat, "Cat big".into()));
        assert_eq!(all, ["Pets/Cat big.icreate"]);
        let (_, all) = apply(GalleryOp::Duplicate(cat.clone()));
        assert_eq!(all, ["Pets/Cat big copy.icreate", "Pets/Cat big.icreate"]);
        // Never outside of the deleted ones.
        let (_, all) = apply(GalleryOp::Erase(cat.clone()));
        assert_eq!(all.len(), 2);
        let (gone, _) = apply(GalleryOp::Delete(cat));
        let (_, all) = apply(GalleryOp::RemoveFolder("Pets".into()));
        assert_eq!(all, [".deleted/Cat big.icreate", "Cat big copy.icreate"]);

        // Everything is still known after starting again.
        let mut gallery = Gallery::open(&folder.0, |_, _| ()).unwrap();
        let deleted = gallery.artworks.iter().find(|a| a.deleted).unwrap();
        assert!(deleted.favorite);
        assert_eq!((deleted.painted, deleted.layers), (60, 1));
        assert_eq!(deleted.orientation(), Orientation::Landscape);
        gallery.apply(&GalleryOp::Move(gone, None), None).unwrap();
        assert_eq!(names(&gallery), ["Cat big copy.icreate", "Cat big.icreate"]);
        assert!(gallery.folders.is_empty());
    }

    #[test]
    fn names_are_not_given_twice() {
        let folder = folder("names");
        let mut gallery = Gallery::open(&folder.0, |_, _| ()).unwrap();
        let cat = gallery.free_path("Cat", None);
        write(&cat, (300, 200));
        let open = gallery.free_path("Untitled", None);
        let rename = GalleryOp::Rename(cat, "untitled".into());
        let cat = gallery.apply(&rename, Some(&open)).unwrap().unwrap();
        assert!(cat.ends_with("untitled 2.icreate"));

        // A folder has one name, however it is written.
        gallery
            .apply(&GalleryOp::AddFolder("Pets".into()), None)
            .unwrap();
        for op in [
            GalleryOp::Favorite(cat.clone(), true),
            GalleryOp::AddFolder("pets".into()),
        ] {
            gallery.apply(&op, None).unwrap();
        }
        let op = GalleryOp::Move(cat, Some("pets".into()));
        let cat = gallery.apply(&op, None).unwrap().unwrap();
        let artwork = &gallery.artworks[0];
        assert!(artwork.path == cat && artwork.favorite);

        // The next one with the same name is not a favourite.
        let gone = gallery.apply(&GalleryOp::Delete(cat.clone()), None);
        let gone = gone.unwrap().unwrap();
        gallery.apply(&GalleryOp::Erase(gone), None).unwrap();
        write(&cat, (300, 200));
        gallery.apply(&GalleryOp::Delete(cat), None).unwrap();
        assert!(!gallery.artworks[0].favorite);

        std::fs::write(folder.0.join(NOTES), b"{oops").unwrap();
        Gallery::open(&folder.0, |_, _| ()).unwrap();
        let aside = std::fs::read(folder.0.join("gallery.damaged.json"));
        assert_eq!(aside.unwrap(), b"{oops");

        // Something that cannot be read now, but maybe later, is not overwritten.
        let notes = folder.0.join(NOTES);
        std::fs::create_dir(&notes).unwrap();
        let mut gallery = Gallery::open(&folder.0, |_, _| ()).unwrap();
        let path = gallery.artworks[0].path.clone();
        let favorite = GalleryOp::Favorite(path, true);
        assert!(gallery.apply(&favorite, None).is_err());
        std::fs::remove_dir(&notes).unwrap();
        std::fs::write(&notes, br#"{"favorites": ["Old.icreate"]}"#).unwrap();
        gallery.apply(&favorite, None).unwrap();
        assert_eq!(gallery.notes.favorites.len(), 2);
    }

    #[test]
    fn unreadable_files_are_shown_and_pictures_arrive() {
        let folder = folder("pictures");
        let (sender, pictures) = channel();
        let mut gallery = Gallery::open(&folder.0, move |key, picture| {
            let _ = sender.send((key, picture.map(|p| p.width)));
        })
        .unwrap();
        std::fs::write(folder.0.join("broken.icreate"), b"oops").unwrap();
        std::fs::write(folder.0.join("notes.txt"), b"mine").unwrap();
        write(&folder.0.join("fine.icreate"), (10, 20));
        gallery.scan();
        assert_eq!(gallery.artworks.len(), 2);
        for artwork in &gallery.artworks {
            gallery.ask_for(PictureKey {
                path: artwork.path.clone(),
                stamp: artwork.stamp,
                large: true,
            });
            let (key, width) = pictures.recv().unwrap();
            assert_eq!(key.path, artwork.path);
            assert_eq!(width.is_some(), artwork.problem.is_none());
        }
    }

    #[test]
    fn names_become_file_names() {
        for (name, expected) in [
            ("My cat", "My cat"),
            ("a/b\\c:d", "abcd"),
            ("..", "Untitled"),
            ("  ", "Untitled"),
            ("v1.2.", "v1.2"),
            ("con", "_con"),
            ("Lpt1.old", "_Lpt1.old"),
            ("Common", "Common"),
            ("K\u{e4}tzchen \u{1f408}", "K\u{e4}tzchen \u{1f408}"),
        ] {
            assert_eq!(file_name(name), expected);
        }
        assert_eq!(file_name(&"x".repeat(500)).len(), MAX_NAME_CHARS);
        assert_eq!(file_name(&"\u{1f408}".repeat(80)).len(), MAX_NAME_BYTES);
    }

    #[test]
    fn tablet_settings_load_from_old_notes_and_survive_unreadable_notes() {
        use crate::{FingerPaint, Hand, StripHeight, TabletSettings};

        let folder = folder("tablet-notes");
        let notes = folder.0.join(NOTES);
        // Old gallery.json without a `tablet` field loads with defaults.
        std::fs::create_dir_all(&folder.0).unwrap();
        std::fs::write(&notes, br#"{"favorites": []}"#).unwrap();
        let mut gallery = Gallery::open(&folder.0, |_, _| ()).unwrap();
        assert_eq!(gallery.tablet(), &TabletSettings::default());
        assert_eq!(gallery.stabilizer(), 0.0);
        gallery.set_stabilizer(0.35);
        assert!(gallery.records());
        gallery.set_records(false);

        let custom = TabletSettings {
            hand: Some(Hand::Left),
            strip: StripHeight::High,
            finger_paint: FingerPaint::Never,
        };
        gallery.set_tablet(custom.clone());
        let again = Gallery::open(&folder.0, |_, _| ()).unwrap();
        assert_eq!(again.tablet(), &custom);
        assert_eq!(again.stabilizer(), 0.35);
        assert!(!again.records());

        // Unreadable notes on startup must not overwrite saved tablet settings when saving
        // something else later (unless `set_tablet` was called in this run).
        let backup = std::fs::read(&notes).unwrap();
        std::fs::remove_file(&notes).unwrap();
        std::fs::create_dir(&notes).unwrap();
        let mut gallery = Gallery::open(&folder.0, |_, _| ()).unwrap();
        assert_eq!(gallery.tablet(), &TabletSettings::default());
        std::fs::remove_dir(&notes).unwrap();
        std::fs::write(&notes, &backup).unwrap();
        gallery.set_canvases(Default::default());
        assert_eq!(gallery.tablet(), &custom);
        assert_eq!(gallery.stabilizer(), 0.35);
    }
}
