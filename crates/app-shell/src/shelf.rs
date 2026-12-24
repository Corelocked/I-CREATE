use brush_engine::{Brush, Follow, TipImage};
use brush_io::{BrushId, Library, Opened, Palette};
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::JoinHandle;

/// Tools with a brush of their own, in the order of [`brush_io::TOOLS`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnBrush {
    Eraser,
    Smudge,
    Blur,
    /// Always the plain one, only its size and strength change.
    Liquify,
}

impl OwnBrush {
    pub const ALL: [Self; 4] = [Self::Eraser, Self::Smudge, Self::Blur, Self::Liquify];

    /// What it is as long as nobody chooses another.
    pub fn plain(self) -> Brush {
        match self {
            Self::Eraser => Brush::eraser(),
            Self::Smudge => Brush::smudge(),
            Self::Blur => Brush::blur(),
            Self::Liquify => Brush::liquify(),
        }
    }
}

/// The user's brushes and palettes.
#[derive(Clone, Debug, PartialEq)]
pub struct Shelf {
    /// Never empty.
    brushes: Vec<(BrushId, Brush)>,
    chosen: usize,
    next: u64,
    pub palettes: Vec<Palette>,
    /// Any brush can erase and so on. These have settings of their own.
    own: [Brush; OwnBrush::ALL.len()],
}

impl Default for Shelf {
    fn default() -> Self {
        Self::new(Vec::new(), 1, Vec::new())
    }
}

impl Shelf {
    /// With the built-in brushes if there are none.
    fn new(brushes: Vec<(BrushId, Brush)>, next: u64, palettes: Vec<Palette>) -> Self {
        let mut shelf = Self {
            brushes,
            chosen: 0,
            next,
            palettes,
            own: OwnBrush::ALL.map(OwnBrush::plain),
        };
        if shelf.brushes.is_empty() {
            shelf.add(Brush::presets());
            shelf.chosen = 0;
        }
        shelf
    }

    pub fn brushes(&self) -> &[(BrushId, Brush)] {
        &self.brushes
    }

    pub fn index(&self) -> usize {
        self.chosen
    }

    pub fn id(&self) -> BrushId {
        self.brushes[self.chosen].0
    }

    pub fn brush(&self) -> &Brush {
        &self.brushes[self.chosen].1
    }

    pub fn brush_mut(&mut self) -> &mut Brush {
        &mut self.brushes[self.chosen].1
    }

    pub fn choose(&mut self, index: usize) {
        self.chosen = index.min(self.brushes.len() - 1);
    }

    pub fn own(&self, tool: OwnBrush) -> &Brush {
        &self.own[tool as usize]
    }

    pub fn own_mut(&mut self, tool: OwnBrush) -> &mut Brush {
        &mut self.own[tool as usize]
    }

    /// Use the tool like one of the brushes, or like the plain one.
    pub fn choose_own(&mut self, tool: OwnBrush, index: Option<usize>) {
        let brush = index.and_then(|index| self.brushes.get(index));
        let brush = brush.map_or_else(|| tool.plain(), |(_, brush)| brush.clone());
        self.own[tool as usize] = brush;
    }

    /// Which brush the tool's was made from, or `None` for the plain one.
    pub fn own_index(&self, tool: OwnBrush) -> Option<usize> {
        let own = self.own(tool);
        // Its size and so on may have been changed since. Several may have the same name.
        let find = |like: &dyn Fn(&Brush) -> bool| self.brushes.iter().position(|(_, b)| like(b));
        find(&|b| b == own).or_else(|| find(&|b| b.name == own.name))
    }

    pub fn choose_next(&mut self) {
        self.chosen = (self.chosen + 1) % self.brushes.len();
    }

    /// Leaves out those that are here already, and chooses the first of the others. Returns
    /// how many there were.
    pub fn add(&mut self, brushes: Vec<Brush>) -> usize {
        let before = self.brushes.len();
        for brush in brushes {
            if self.brushes.iter().all(|(_, known)| *known != brush) {
                let id = self.new_id();
                self.brushes.push((id, brush));
            }
        }
        let added = self.brushes.len() - before;
        if added > 0 {
            self.chosen = before;
        }
        added
    }

    fn new_id(&mut self) -> BrushId {
        self.next += 1;
        BrushId(self.next - 1)
    }

    /// A plain one, to make something of.
    pub fn add_new(&mut self) {
        let is_free = |name: &String| self.brushes.iter().all(|(_, b)| b.name != *name);
        let names = (2..).map(|i| format!("My brush {i}"));
        let mut names = std::iter::once("My brush".to_owned()).chain(names);
        let brush = Brush {
            name: names.find(is_free).unwrap_or_default(),
            follow: Follow::Nothing,
            ..Brush::default()
        };
        let id = self.new_id();
        self.brushes.push((id, brush));
        self.chosen = self.brushes.len() - 1;
    }

    pub fn duplicate(&mut self) {
        let mut copy = self.brush().clone();
        copy.name.push_str(" copy");
        let id = self.new_id();
        self.chosen += 1;
        self.brushes.insert(self.chosen, (id, copy));
    }

    /// The last one stays.
    pub fn remove(&mut self) {
        if self.brushes.len() > 1 {
            self.brushes.remove(self.chosen);
            self.choose(self.chosen);
        }
    }

    /// Also for all other brushes that are missing the same tip. Returns how many got it.
    pub fn set_tip(&mut self, id: BrushId, tip: Arc<TipImage>) -> usize {
        let Some((_, brush)) = self.brushes.iter().find(|(other, _)| *other == id) else {
            return 0;
        };
        let missing = brush.missing_tip.clone();
        for own in &mut self.own {
            if missing.is_some() && own.missing_tip == missing {
                (own.tip, own.missing_tip) = (Some(tip.clone()), None);
            }
        }
        let mut count = 0;
        for (other, brush) in &mut self.brushes {
            if *other == id || (missing.is_some() && brush.missing_tip == missing) {
                brush.tip = Some(tip.clone());
                brush.missing_tip = None;
                count += 1;
            }
        }
        count
    }

    pub fn set_paper(&mut self, id: BrushId, paper: Arc<TipImage>) {
        if let Some((_, brush)) = self.brushes.iter_mut().find(|(other, _)| *other == id) {
            brush.grain_image = Some(paper);
            if brush.grain == 0.0 {
                brush.grain = 0.7;
            }
        }
    }

    pub fn add_palettes(&mut self, palettes: Vec<Palette>) -> usize {
        let before = self.palettes.len();
        for palette in palettes {
            if !self.palettes.contains(&palette) {
                self.palettes.push(palette);
            }
        }
        self.palettes.len() - before
    }
}

enum Change {
    Save(BrushId, Brush),
    Remove(BrushId),
    Order(Vec<BrushId>),
    Palettes(Vec<Palette>),
    /// The brush of one of the tools.
    Own(usize, Brush),
}

/// Keeps a [`Shelf`] on disk, from a thread of its own.
pub struct ShelfKeeper {
    /// What the thread was told last.
    known: Vec<(BrushId, Brush)>,
    known_palettes: Vec<Palette>,
    known_own: [Brush; OwnBrush::ALL.len()],
    /// `None` once finished.
    changes: Option<Sender<Change>>,
    failures: Receiver<String>,
    thread: Option<JoinHandle<()>>,
}

impl ShelfKeeper {
    /// The third part says what could not be read.
    pub fn open(folder: &Path) -> Result<(Self, Shelf, Vec<String>), String> {
        let Opened {
            library,
            brushes,
            next,
            palettes,
            tools,
            problems,
        } = Library::open(folder).map_err(|e| e.to_string())?;
        let known = brushes.unwrap_or_default();
        let mut shelf = Shelf::new(known.clone(), next, palettes.clone());
        for (own, brush) in shelf.own.iter_mut().zip(tools) {
            *own = brush.unwrap_or_else(|| own.clone());
        }
        let (changes, incoming) = channel();
        let (failed, failures) = channel();
        let thread = std::thread::Builder::new()
            .name("brushes".into())
            .spawn(move || write_changes(&library, &incoming, &failed))
            .map_err(|e| e.to_string())?;
        let keeper = Self {
            known,
            known_palettes: palettes,
            known_own: shelf.own.clone(),
            changes: Some(changes),
            failures,
            thread: Some(thread),
        };
        let problems = problems.iter().map(|e| e.to_string()).collect();
        Ok((keeper, shelf, problems))
    }

    /// Have everything written that changed since the last time. Cheap if nothing did.
    pub fn sync(&mut self, shelf: &Shelf) {
        let Some(changes) = &self.changes else { return };
        // The thread only ends after this.
        let send = |change| drop(changes.send(change));
        if self.known != shelf.brushes {
            let known = |id| self.known.iter().find(|(other, _)| *other == id);
            for (id, brush) in &shelf.brushes {
                if known(*id).is_none_or(|(_, old)| old != brush) {
                    send(Change::Save(*id, brush.clone()));
                }
            }
            let ids: Vec<_> = shelf.brushes.iter().map(|(id, _)| *id).collect();
            if !self.known.iter().map(|(id, _)| id).eq(&ids) {
                send(Change::Order(ids.clone()));
            }
            for (id, _) in self.known.iter().filter(|(id, _)| !ids.contains(id)) {
                send(Change::Remove(*id));
            }
            self.known.clone_from(&shelf.brushes);
        }
        if self.known_palettes != shelf.palettes {
            send(Change::Palettes(shelf.palettes.clone()));
            self.known_palettes.clone_from(&shelf.palettes);
        }
        for (tool, own) in shelf.own.iter().enumerate() {
            if self.known_own[tool] != *own {
                send(Change::Own(tool, own.clone()));
                self.known_own[tool].clone_from(own);
            }
        }
    }

    /// What went wrong since the last time.
    pub fn failure(&self) -> Option<String> {
        self.failures.try_iter().last()
    }
}

impl Drop for ShelfKeeper {
    /// Waits until everything is written.
    fn drop(&mut self) {
        self.changes = None;
        if self.thread.take().is_some_and(|t| t.join().is_err()) {
            log::error!("the thread that saves brushes panicked");
        }
    }
}

fn write_changes(library: &Library, changes: &Receiver<Change>, failed: &Sender<String>) {
    while let Ok(first) = changes.recv() {
        let mut waiting = vec![first];
        waiting.extend(changes.try_iter());
        for (i, change) in waiting.iter().enumerate() {
            let result = match change {
                Change::Save(id, brush) => {
                    // While a slider moves, only its last position matters.
                    let outdated = waiting[i + 1..].iter().any(|later| {
                        matches!(later, Change::Save(other, _) | Change::Remove(other) if other == id)
                    });
                    if outdated {
                        continue;
                    }
                    library.save(*id, brush)
                }
                // It may never have been written.
                Change::Remove(id) => library.remove(*id),
                Change::Order(ids) => library.save_order(ids),
                Change::Palettes(palettes) => library.save_palettes(palettes),
                Change::Own(tool, brush) => {
                    let mut later = waiting[i + 1..].iter();
                    if later.any(|c| matches!(c, Change::Own(other, _) if other == tool)) {
                        continue;
                    }
                    library.save_tool(*tool, brush)
                }
            };
            if let Err(e) = result {
                log::error!("could not save brushes: {e}");
                let _ = failed.send(e.to_string());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct Folder(PathBuf);

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn tip() -> Arc<TipImage> {
        Arc::new(TipImage::new(2, 2, &[255, 0, 9, 255]).unwrap())
    }

    #[test]
    fn everything_is_there_again_next_time() {
        let name = format!("i-create-{}-shelf", std::process::id());
        let folder = Folder(std::env::temp_dir().join(name));
        let (mut keeper, mut shelf, _) = ShelfKeeper::open(&folder.0).unwrap();
        assert_eq!(shelf.brushes().len(), Brush::presets().len());
        keeper.sync(&shelf);
        shelf.duplicate();
        for size in 10..60 {
            shelf.brush_mut().size = size as f32;
            keeper.sync(&shelf);
        }
        shelf.choose(4);
        shelf.remove();
        shelf.duplicate();
        // Gone before it was ever written.
        shelf.remove();
        shelf.palettes.push(Palette {
            name: "Skin".into(),
            colors: vec![[1, 2, 3]],
        });
        let id = shelf.id();
        shelf.set_tip(id, tip());
        shelf.choose_own(OwnBrush::Eraser, Some(2));
        shelf.own_mut(OwnBrush::Blur).size = 33.0;
        for size in 10..60 {
            shelf.own_mut(OwnBrush::Eraser).size = size as f32;
            keeper.sync(&shelf);
        }
        assert_eq!(shelf.own_index(OwnBrush::Eraser), Some(2));
        assert_ne!(shelf.brushes()[2].1.size, 59.0, "only the eraser changes");
        assert_eq!(keeper.failure(), None);
        drop(keeper);

        let (keeper, again, problems) = ShelfKeeper::open(&folder.0).unwrap();
        assert_eq!(problems, [""; 0]);
        assert_eq!(again.brushes(), shelf.brushes());
        assert_eq!(again.palettes, shelf.palettes);
        assert_eq!(again.own, shelf.own);
        shelf.choose_own(OwnBrush::Eraser, None);
        assert_eq!(
            (shelf.own_index(OwnBrush::Eraser), &shelf.own[0]),
            (None, &Brush::eraser())
        );
        assert!(again.next > again.brushes().iter().map(|(id, _)| id.0).max().unwrap());
        drop(keeper);
    }

    #[test]
    fn importing_twice_adds_nothing_and_shared_tips_are_filled_in_together() {
        let mut shelf = Shelf::default();
        let brush = |name: &str, tip: &str| Brush {
            name: name.into(),
            missing_tip: Some(tip.into()),
            ..Brush::default()
        };
        let imported = vec![brush("a", "1"), brush("b", "2"), brush("c", "1")];
        let count = shelf.brushes().len();
        assert_eq!(shelf.add(imported.clone()), 3);
        assert_eq!((shelf.add(imported), shelf.index()), (0, count));
        assert_eq!(shelf.set_tip(shelf.id(), tip()), 2);
        let missing = |(_, brush): &(BrushId, Brush)| brush.missing_tip.is_some();
        assert_eq!(shelf.brushes().iter().filter(|b| missing(b)).count(), 1);
        for _ in 0..20 {
            shelf.remove();
        }
        assert_eq!((shelf.brushes().len(), shelf.index()), (1, 0));
    }
}
