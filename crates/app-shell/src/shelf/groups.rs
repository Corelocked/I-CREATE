//! Folders, favourites and the brushes used last.

use super::Shelf;
use brush_engine::Brush;
use brush_io::{BrushFolder, BrushId, Groups, clean_name};
use std::collections::{HashMap, HashSet};

/// A part of the list of brushes with a heading of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Group {
    Favourites,
    Recent,
    /// In no folder.
    Loose,
    Folder(usize),
}

impl Group {
    /// How the file calls those that are always there.
    fn key(self) -> &'static str {
        match self {
            Self::Favourites => "favourites",
            Self::Recent => "recent",
            Self::Loose => "loose",
            Self::Folder(_) => "",
        }
    }
}

impl Shelf {
    pub fn groups(&self) -> &Groups {
        &self.groups
    }

    /// Everything that the list shows, with positions in [`Shelf::brushes`]. Nothing has a
    /// heading as long as there is only one group.
    pub fn grouped(&self) -> Vec<(Group, Vec<usize>)> {
        let brushes = self.brushes.iter().enumerate();
        let places: HashMap<_, _> = brushes.map(|(i, (id, _))| (*id, i)).collect();
        let find = |ids: &[BrushId]| -> Vec<usize> {
            ids.iter()
                .filter_map(|id| places.get(id).copied())
                .collect()
        };
        let mut found = Vec::new();
        for (group, ids) in [
            (Group::Favourites, &self.groups.favourites),
            (Group::Recent, &self.groups.recent),
        ] {
            // With only a few brushes, all of them are within reach anyway.
            let many = group == Group::Favourites || self.brushes.len() > 12;
            if !ids.is_empty() && many {
                found.push((group, find(ids)));
            }
        }
        let loose = self.loose();
        if loose > 0 {
            found.push((Group::Loose, (0..loose).collect()));
        }
        let folders = self.groups.folders.iter().enumerate();
        found.extend(folders.map(|(i, folder)| (Group::Folder(i), find(&folder.brushes))));
        found
    }

    /// How many are in no folder.
    fn loose(&self) -> usize {
        let folders = self.groups.folders.iter();
        self.brushes.len() - folders.map(|f| f.brushes.len()).sum::<usize>()
    }

    pub fn is_open(&self, group: Group) -> bool {
        match group {
            Group::Folder(i) => self.groups.folders.get(i).is_some_and(|f| f.open),
            group => self.groups.is_open(group.key()),
        }
    }

    pub fn fold(&mut self, group: Group, open: bool) {
        match group {
            Group::Folder(i) => {
                if let Some(folder) = self.groups.folders.get_mut(i) {
                    folder.open = open;
                }
            }
            group => self.groups.fold(group.key(), open),
        }
    }

    /// Make sure that the list shows a brush where it belongs.
    pub fn unfold_to(&mut self, id: BrushId) {
        let group = match self.groups.folder_of(id) {
            Some(folder) => Group::Folder(folder),
            None => Group::Loose,
        };
        if !self.is_open(group) {
            self.fold(group, true);
        }
    }

    pub fn is_favourite(&self, id: BrushId) -> bool {
        self.groups.favourites.contains(&id)
    }

    pub fn set_favourite(&mut self, id: BrushId, on: bool) {
        self.groups.favourites.retain(|other| *other != id);
        if on {
            self.groups.favourites.push(id);
        }
    }

    /// The chosen one was painted with.
    pub(crate) fn used(&mut self) {
        self.groups.used(self.id());
    }

    /// Bring the brushes into the order of the folders, which older versions show as well.
    pub(super) fn arrange(&mut self) {
        if self.groups.folders.is_empty() {
            return;
        }
        let chosen = self.id();
        let folders = self.groups.folders.iter().flat_map(|f| &f.brushes);
        // Those without a folder come first, as they were.
        let ranks: HashMap<BrushId, usize> = folders.copied().zip(1..).collect();
        let rank = |(id, _): &(BrushId, Brush)| ranks.get(id).copied().unwrap_or(0);
        self.brushes.sort_by_key(rank);
        self.choose_id(chosen);
    }

    /// Whether there is one.
    pub fn choose_id(&mut self, id: BrushId) -> bool {
        let found = self.brushes.iter().position(|(other, _)| *other == id);
        self.chosen = found.unwrap_or(self.chosen);
        found.is_some()
    }

    /// Where the original is, if that is in a folder.
    pub(super) fn place_beside(&mut self, original: BrushId, copy: BrushId) {
        for folder in &mut self.groups.folders {
            let place = folder.brushes.iter().position(|id| *id == original);
            if let Some(place) = place {
                folder.brushes.insert(place + 1, copy);
            }
        }
    }

    /// Returns its number. A name can be there twice.
    pub fn add_folder(&mut self, name: &str) -> usize {
        self.groups.folders.push(BrushFolder {
            name: clean_name(name),
            open: true,
            ..BrushFolder::default()
        });
        self.groups.folders.len() - 1
    }

    pub fn rename_folder(&mut self, folder: usize, name: &str) {
        if let Some(folder) = self.groups.folders.get_mut(folder) {
            folder.name = clean_name(name);
        }
    }

    /// Its brushes stay, in no folder.
    pub fn remove_folder(&mut self, folder: usize) {
        if folder < self.groups.folders.len() {
            let chosen = self.id();
            let ids = self.groups.folders.remove(folder).brushes;
            // After the others, not where they were.
            let last = |(id, _): &(BrushId, Brush)| ids.contains(id);
            self.brushes.sort_by_key(last);
            self.choose_id(chosen);
            self.arrange();
        }
    }

    pub fn move_folder(&mut self, folder: usize, up: bool) {
        let other = if up {
            folder.checked_sub(1)
        } else {
            Some(folder + 1)
        };
        let folders = &mut self.groups.folders;
        if let Some(other) = other.filter(|&other| folder.max(other) < folders.len()) {
            folders.swap(folder, other);
            self.arrange();
        }
    }

    /// Put brushes at the end of a folder, or out of all of them.
    pub fn move_to(&mut self, ids: &[BrushId], folder: Option<usize>) {
        // In the order of the list, not the one in which they were chosen.
        let wanted: HashSet<_> = ids.iter().copied().collect();
        let known = self.brushes.iter().map(|(id, _)| *id);
        let ids: Vec<_> = known.filter(|id| wanted.contains(id)).collect();
        for other in &mut self.groups.folders {
            other.brushes.retain(|id| !wanted.contains(id));
        }
        if let Some(folder) = folder.and_then(|i| self.groups.folders.get_mut(i)) {
            folder.brushes.extend(&ids);
        }
        let chosen = self.id();
        // Also when there is no folder left to arrange them by.
        self.brushes.sort_by_key(|(id, _)| wanted.contains(id));
        self.choose_id(chosen);
        self.arrange();
    }

    /// Move brushes past the one before or after them, within their folder.
    pub fn shift(&mut self, ids: &[BrushId], up: bool) {
        let loose = self.loose();
        let mut own: Vec<_> = self.brushes[..loose].iter().map(|(id, _)| *id).collect();
        shift(&mut own, ids, up);
        for folder in &mut self.groups.folders {
            shift(&mut folder.brushes, ids, up);
        }
        let chosen = self.id();
        let ranks: HashMap<_, _> = own.into_iter().zip(0..).collect();
        self.brushes[..loose].sort_by_key(|(id, _)| ranks.get(id).copied().unwrap_or(0));
        self.choose_id(chosen);
        self.arrange();
    }

    /// One always stays.
    pub fn remove_all(&mut self, ids: &[BrushId]) {
        let chosen = self.id();
        for id in ids {
            if self.brushes.len() > 1 && self.choose_id(*id) {
                self.remove();
            }
        }
        self.choose_id(chosen);
    }

    /// Like [`add`](Shelf::add), but the new ones get a folder. One with the same name is used
    /// again.
    pub fn add_to_folder(&mut self, brushes: Vec<Brush>, name: &str) -> usize {
        let first = self.next;
        let count = self.add(brushes);
        if count > 0 {
            let name = clean_name(name);
            let folder = self.groups.folders.iter().position(|f| f.name == name);
            let folder = folder.unwrap_or_else(|| self.add_folder(&name));
            let new: Vec<_> = (first..self.next).map(BrushId).collect();
            self.move_to(&new, Some(folder));
            self.fold(Group::Folder(folder), true);
        }
        count
    }
}

fn shift(list: &mut [BrushId], ids: &[BrushId], up: bool) {
    let moves = |id: &BrushId| ids.contains(id);
    if up {
        for i in 1..list.len() {
            if moves(&list[i]) && !moves(&list[i - 1]) {
                list.swap(i, i - 1);
            }
        }
    } else {
        for i in (1..list.len()).rev() {
            if moves(&list[i - 1]) && !moves(&list[i]) {
                list.swap(i, i - 1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn brush(name: &str) -> Brush {
        Brush {
            name: name.into(),
            ..Brush::default()
        }
    }

    /// With the brushes a to f.
    fn shelf() -> (Shelf, Vec<BrushId>) {
        let mut shelf = Shelf::default();
        shelf.add(["a", "b", "c", "d", "e", "f"].map(brush).into());
        let old: Vec<_> = shelf.brushes()[..Brush::presets().len()]
            .iter()
            .map(|(id, _)| *id)
            .collect();
        shelf.remove_all(&old);
        let ids = shelf.brushes().iter().map(|(id, _)| *id).collect();
        (shelf, ids)
    }

    fn names(shelf: &Shelf) -> String {
        shelf.brushes().iter().map(|(_, b)| &*b.name).collect()
    }

    #[test]
    fn brushes_go_into_folders_and_out_again() {
        let (mut shelf, ids) = shelf();
        assert_eq!(names(&shelf), "abcdef");
        shelf.choose_id(ids[3]);
        let ink = shelf.add_folder("  Ink ");
        let soft = shelf.add_folder("");
        assert_eq!(shelf.groups().folders[soft].name, "Folder");
        // In their order, whichever was chosen first.
        shelf.move_to(&[ids[4], ids[1]], Some(ink));
        shelf.move_to(&[ids[0]], Some(soft));
        assert_eq!((names(&shelf).as_str(), shelf.id()), ("cdfbea", ids[3]));
        let groups = shelf.grouped();
        assert_eq!(
            groups,
            [
                (Group::Loose, vec![0, 1, 2]),
                (Group::Folder(ink), vec![3, 4]),
                (Group::Folder(soft), vec![5]),
            ]
        );
        shelf.shift(&[ids[4], ids[5]], true);
        assert_eq!(names(&shelf), "cfdeba");
        shelf.shift(&[ids[2], ids[5]], false);
        assert_eq!(names(&shelf), "dcfeba");
        shelf.shift(&[ids[2], ids[5]], false);
        assert_eq!(names(&shelf), "dcfeba", "not out of its folder");
        shelf.move_folder(soft, true);
        assert_eq!(names(&shelf), "dcfaeb");
        shelf.move_folder(0, true);
        shelf.move_folder(1, false);
        shelf.move_folder(9, true);
        assert_eq!(names(&shelf), "dcfaeb");

        // A copy is where the original is, and a new one in no folder.
        shelf.choose_id(ids[4]);
        shelf.duplicate();
        assert_eq!(shelf.brush().name, "e copy");
        assert_eq!(shelf.groups().folder_of(shelf.id()), Some(1));
        shelf.remove();
        shelf.add_new();
        assert_eq!((shelf.index(), &*shelf.brush().name), (3, "My brush"));
        shelf.remove();

        shelf.remove_folder(0);
        assert_eq!(names(&shelf), "dcfaeb");
        shelf.move_to(&[ids[4], ids[1]], None);
        assert_eq!(names(&shelf), "dcfaeb");
        assert!(shelf.groups().folders[0].brushes.is_empty());
        shelf.remove_folder(0);
        shelf.remove_folder(0);
        assert_eq!(shelf.grouped().len(), 1);
        shelf.remove_all(&ids);
        assert_eq!(shelf.brushes().len(), 1, "one stays");
    }

    #[test]
    fn favourites_and_recent_ones_are_also_where_they_were() {
        let (mut shelf, ids) = shelf();
        shelf.set_favourite(ids[4], true);
        shelf.set_favourite(ids[2], true);
        shelf.set_favourite(ids[2], true);
        shelf.used();
        assert_eq!(shelf.grouped()[0], (Group::Favourites, vec![4, 2]));
        assert_eq!(shelf.grouped().len(), 2, "few brushes need no recent ones");
        shelf.add((0..20).map(|i| brush(&i.to_string())).collect());
        shelf.used();
        assert_eq!(shelf.grouped()[1].0, Group::Recent);
        shelf.fold(Group::Recent, false);
        shelf.fold(Group::Loose, false);
        assert!(!shelf.is_open(Group::Recent) && shelf.is_open(Group::Favourites));
        shelf.unfold_to(ids[2]);
        assert!(shelf.is_open(Group::Loose));
        shelf.remove_all(&[ids[4]]);
        shelf.set_favourite(ids[2], false);
        assert!(shelf.groups().favourites.is_empty());
    }

    #[test]
    fn a_set_of_brushes_gets_a_folder() {
        let (mut shelf, _) = shelf();
        let set = || ["x", "a", "y"].map(brush).to_vec();
        assert_eq!(shelf.add_to_folder(set(), "Nature"), 2);
        assert_eq!(names(&shelf), "abcdefxy");
        assert_eq!(shelf.brush().name, "x");
        assert_eq!(shelf.add_to_folder(set(), "Again"), 0);
        assert_eq!(shelf.groups().folders.len(), 1, "no empty folder");
        shelf.remove();
        assert_eq!(shelf.add_to_folder(set(), "Nature"), 1);
        assert_eq!(names(&shelf), "abcdefyx");
        assert_eq!(shelf.groups().folders.len(), 1);
    }
}
