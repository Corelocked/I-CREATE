mod groups;

pub use groups::Group;

use brush_engine::{Brush, Follow, TipImage};
use brush_io::{BrushId, Gradients, Groups, Library, Opened, Palette};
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
    /// Never empty. In the order of the list: those in no folder first.
    brushes: Vec<(BrushId, Brush)>,
    chosen: usize,
    next: u64,
    pub palettes: Vec<Palette>,
    groups: Groups,
    /// The user's gradients, and how the tool for them was left.
    pub gradients: Gradients,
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
            groups: Groups::default(),
            gradients: Gradients::default(),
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
            self.arrange();
        }
        added
    }

    /// Those built-in brushes that are new in this version of the app come last. Nothing else
    /// changes, and older ones that were removed stay away.
    fn add_new_presets(&mut self, known: usize) {
        let chosen = self.chosen;
        self.add(Brush::presets().into_iter().skip(known).collect());
        self.chosen = chosen;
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
        self.arrange();
    }

    pub fn duplicate(&mut self) {
        let mut copy = self.brush().clone();
        copy.name.push_str(" copy");
        let (original, id) = (self.id(), self.new_id());
        self.chosen += 1;
        self.brushes.insert(self.chosen, (id, copy));
        self.place_beside(original, id);
    }

    /// The last one stays.
    pub fn remove(&mut self) {
        if self.brushes.len() > 1 {
            let (id, _) = self.brushes.remove(self.chosen);
            self.groups.forget(id);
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
    Groups(Groups),
    Gradients(Gradients),
    /// So many of the built-in brushes are there or were removed.
    Presets(usize),
    /// The brush of one of the tools.
    Own(usize, Brush),
}

/// Keeps a [`Shelf`] on disk, from a thread of its own.
pub struct ShelfKeeper {
    /// What the thread was told last.
    known: Vec<(BrushId, Brush)>,
    known_palettes: Vec<Palette>,
    known_groups: Groups,
    known_gradients: Gradients,
    known_presets: usize,
    /// How many there are in this version.
    presets: usize,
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
            groups,
            gradients,
            presets,
            tools,
            problems,
        } = Library::open(folder).map_err(|e| e.to_string())?;
        let known = brushes.unwrap_or_default();
        let mut shelf = Shelf::new(known.clone(), next, palettes.clone());
        if !known.is_empty() {
            shelf.add_new_presets(presets);
        }
        for (own, brush) in shelf.own.iter_mut().zip(tools) {
            *own = brush.unwrap_or_else(|| own.clone());
        }
        shelf.groups = groups.clone();
        shelf.gradients = gradients.clone();
        shelf.arrange();
        let (changes, incoming) = channel();
        let (failed, failures) = channel();
        let thread = std::thread::Builder::new()
            .name("brushes".into())
            .spawn(move || write_changes(&library, &incoming, &failed))
            .map_err(|e| e.to_string())?;
        let keeper = Self {
            known,
            known_palettes: palettes,
            known_groups: groups,
            known_gradients: gradients,
            known_presets: presets,
            presets: Brush::presets().len(),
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
        if self.known_presets < self.presets {
            // After the brushes, which would be missing if this was cut short.
            send(Change::Presets(self.presets));
            self.known_presets = self.presets;
        }
        if self.known_palettes != shelf.palettes {
            send(Change::Palettes(shelf.palettes.clone()));
            self.known_palettes.clone_from(&shelf.palettes);
        }
        // After the brushes: a folder never speaks of one that is not there yet.
        if self.known_groups != shelf.groups {
            send(Change::Groups(shelf.groups.clone()));
            self.known_groups.clone_from(&shelf.groups);
        }
        if self.known_gradients != shelf.gradients {
            send(Change::Gradients(shelf.gradients.clone()));
            self.known_gradients.clone_from(&shelf.gradients);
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
                Change::Presets(count) => library.save_presets(*count),
                Change::Palettes(palettes) => library.save_palettes(palettes),
                Change::Groups(groups) => {
                    let mut later = waiting[i + 1..].iter();
                    if later.any(|c| matches!(c, Change::Groups(_))) {
                        continue;
                    }
                    library.save_groups(groups)
                }
                Change::Gradients(gradients) => {
                    let mut later = waiting[i + 1..].iter();
                    if later.any(|c| matches!(c, Change::Gradients(_))) {
                        continue;
                    }
                    library.save_gradients(gradients)
                }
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
    fn folders_and_gradients_are_there_again_next_time() {
        let name = format!("i-create-{}-shelf-folders", std::process::id());
        let folder = Folder(std::env::temp_dir().join(name));
        let (mut keeper, mut shelf, _) = ShelfKeeper::open(&folder.0).unwrap();
        keeper.sync(&shelf);
        let ids: Vec<_> = shelf.brushes().iter().map(|(id, _)| *id).collect();
        let ink = shelf.add_folder("Ink");
        shelf.move_to(&[ids[4], ids[0]], Some(ink));
        shelf.set_favourite(ids[1], true);
        shelf.fold(Group::Folder(ink), false);
        shelf.used();
        shelf.gradients.reversed = true;
        keeper.sync(&shelf);
        assert_eq!(keeper.failure(), None);
        drop(keeper);
        let (keeper, mut again, problems) = ShelfKeeper::open(&folder.0).unwrap();
        assert_eq!(problems, [""; 0]);
        assert_eq!(again.brushes(), shelf.brushes());
        assert_eq!(again.groups(), shelf.groups());
        assert_eq!(again.gradients, shelf.gradients);
        // Deleting more than there is leaves neither traces nor nothing at all.
        again.remove_all(&ids);
        assert_eq!(again.brushes().len(), 1);
        let left = again.id();
        let folders = again.groups().folders.iter().flat_map(|f| &f.brushes);
        assert!(
            folders
                .chain(&again.groups().favourites)
                .all(|id| *id == left)
        );
        drop(keeper);

        // An older version wrote another order.
        let order = ids.iter().rev().map(|id| id.0.to_string());
        let order = format!("[{}]", order.collect::<Vec<_>>().join(","));
        std::fs::write(folder.0.join("order.json"), order).unwrap();
        let (_keeper, again, _) = ShelfKeeper::open(&folder.0).unwrap();
        assert_eq!(again.brushes().len(), ids.len());
        let last: Vec<_> = again.brushes()[ids.len() - 2..]
            .iter()
            .map(|(id, _)| *id)
            .collect();
        assert_eq!(last, again.groups().folders[ink].brushes);
        assert_eq!(again.grouped().last().unwrap().1.len(), 2);
    }

    #[test]
    fn new_presets_come_once_to_libraries_of_older_versions() {
        let name = format!("i-create-{}-older-shelf", std::process::id());
        let folder = Folder(std::env::temp_dir().join(name));
        let library = Library::open(&folder.0).unwrap().library;
        // Two of the first ones are left, in another order, and one is from the user.
        let first = Brush::presets();
        let mine = Brush {
            name: "Mine".into(),
            ..Brush::default()
        };
        let old = [(4, &first[3]), (9, &mine), (1, &first[0])];
        for (id, brush) in old {
            library.save(BrushId(id), brush).unwrap();
        }
        let ids = old.map(|(id, _)| BrushId(id));
        library.save_order(&ids).unwrap();

        let (mut keeper, mut shelf, _) = ShelfKeeper::open(&folder.0).unwrap();
        let names = |shelf: &Shelf| -> Vec<String> {
            let brushes = shelf.brushes().iter();
            brushes.map(|(_, brush)| brush.name.clone()).collect()
        };
        let new = first.len() - Brush::FIRST_PRESETS;
        assert_eq!(
            names(&shelf)[..3],
            ["Lettering", "Mine", "Ink"].map(String::from)
        );
        assert_eq!((shelf.brushes().len(), shelf.index()), (3 + new, 0));
        assert!(shelf.brushes()[..3].iter().map(|(id, _)| *id).eq(ids));
        assert_eq!(shelf.brushes()[3].0, BrushId(10));
        shelf.choose(4);
        let removed = shelf.brush().name.clone();
        shelf.remove();
        keeper.sync(&shelf);
        drop(keeper);

        let (_keeper, again, problems) = ShelfKeeper::open(&folder.0).unwrap();
        assert_eq!(problems, [""; 0]);
        assert_eq!(again.brushes(), shelf.brushes());
        assert!(!names(&again).contains(&removed));
    }

    /// The first start writes one brush after the other, and the order last.
    #[test]
    fn a_first_start_that_was_cut_short_loses_no_presets() {
        let name = format!("i-create-{}-cut-shelf", std::process::id());
        let folder = Folder(std::env::temp_dir().join(name));
        let library = Library::open(&folder.0).unwrap().library;
        let all = Brush::presets();
        for (id, brush) in (1..).zip(&all[..2]) {
            library.save(BrushId(id), brush).unwrap();
        }
        let (mut keeper, shelf, _) = ShelfKeeper::open(&folder.0).unwrap();
        let brushes = |shelf: &Shelf| -> Vec<Brush> {
            let brushes = shelf.brushes().iter();
            brushes.map(|(_, brush)| brush.clone()).collect()
        };
        assert!(brushes(&shelf) == all);
        keeper.sync(&shelf);
        drop(keeper);
        let (_keeper, again, _) = ShelfKeeper::open(&folder.0).unwrap();
        assert!(brushes(&again) == all);
    }

    /// Whatever of it was written, the next start adds the rest, once.
    #[test]
    fn new_presets_survive_every_crash_on_their_way() {
        let new = Brush::presets().len() - Brush::FIRST_PRESETS;
        for written in 0..=new {
            let name = format!("i-create-{}-crash-shelf-{written}", std::process::id());
            let folder = Folder(std::env::temp_dir().join(name));
            let library = Library::open(&folder.0).unwrap().library;
            let all = Brush::presets();
            let ids: Vec<_> = (1..=6).map(BrushId).collect();
            for (id, brush) in ids.iter().zip(&all) {
                library.save(*id, brush).unwrap();
            }
            library.save_order(&ids).unwrap();
            for (id, brush) in (7..).zip(&all[6..]).take(written) {
                library.save(BrushId(id), brush).unwrap();
            }
            let (mut keeper, mut shelf, _) = ShelfKeeper::open(&folder.0).unwrap();
            assert!(shelf.brushes().iter().map(|(_, b)| b).eq(&all), "{written}");
            // At once in a folder, and among the favourites.
            let id = shelf.brushes()[8].0;
            let wet = shelf.add_folder("Wet");
            shelf.move_to(&[id], Some(wet));
            shelf.set_favourite(id, true);
            keeper.sync(&shelf);
            drop(keeper);
            // The number of them is the last thing that is written.
            std::fs::remove_file(folder.0.join("presets.json")).unwrap();
            let (_keeper, again, problems) = ShelfKeeper::open(&folder.0).unwrap();
            assert_eq!(problems, [""; 0]);
            assert_eq!(again.brushes(), shelf.brushes(), "{written}");
            assert_eq!(again.groups(), shelf.groups(), "{written}");
        }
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
