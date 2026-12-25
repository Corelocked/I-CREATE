//! Folders and favourites, in a file beside the brushes. Versions that know nothing of it still
//! show all brushes, in the same order.

use crate::BrushId;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

const MAX_FOLDERS: usize = 1000;
const MAX_NAME: usize = 80;
const MAX_RECENT: usize = 8;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BrushFolder {
    pub name: String,
    /// In order.
    pub brushes: Vec<BrushId>,
    /// Whether the list shows what is in it.
    pub open: bool,
}

/// How brushes are sorted. Those that are in no folder come before all folders.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Groups {
    pub folders: Vec<BrushFolder>,
    pub favourites: Vec<BrushId>,
    /// The one that was painted with last comes first.
    pub recent: Vec<BrushId>,
    /// The groups that are not folders and are folded: see [`Self::is_open`].
    pub folded: Vec<String>,
}

impl Groups {
    /// Forget brushes that are not there, and all but the first place of each.
    pub fn tidy(&mut self, known: &HashSet<BrushId>) {
        self.folders.truncate(MAX_FOLDERS);
        let mut placed = HashSet::new();
        for folder in &mut self.folders {
            folder.name = clean_name(&folder.name);
            let brushes = &mut folder.brushes;
            brushes.retain(|id| known.contains(id) && placed.insert(*id));
        }
        for list in [&mut self.favourites, &mut self.recent] {
            let mut seen = HashSet::new();
            list.retain(|id| known.contains(id) && seen.insert(*id));
        }
        self.recent.truncate(MAX_RECENT);
        self.folded.truncate(MAX_RECENT);
    }

    pub fn folder_of(&self, id: BrushId) -> Option<usize> {
        let folders = &mut self.folders.iter();
        folders.position(|folder| folder.brushes.contains(&id))
    }

    pub fn forget(&mut self, id: BrushId) {
        let folders = self.folders.iter_mut().map(|folder| &mut folder.brushes);
        let lists = [&mut self.favourites, &mut self.recent];
        for list in folders.chain(lists) {
            list.retain(|other| *other != id);
        }
    }

    pub fn used(&mut self, id: BrushId) {
        if self.recent.first() != Some(&id) {
            self.recent.retain(|other| *other != id);
            self.recent.insert(0, id);
            self.recent.truncate(MAX_RECENT);
        }
    }

    /// Of a group that is no folder.
    pub fn is_open(&self, group: &str) -> bool {
        self.folded.iter().all(|other| other != group)
    }

    pub fn fold(&mut self, group: &str, open: bool) {
        self.folded.retain(|other| other != group);
        if !open {
            self.folded.push(group.into());
        }
    }
}

/// Short enough to be shown, and never empty.
pub fn clean_name(name: &str) -> String {
    let short: String = name.trim().chars().take(MAX_NAME).collect();
    if short.is_empty() {
        "Folder".into()
    } else {
        short
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(ids: &[u64]) -> Vec<BrushId> {
        ids.iter().copied().map(BrushId).collect()
    }

    #[test]
    fn odd_files_are_put_right() {
        let text = r#"{"folders": [
            {"name": "  ", "brushes": [1, 2, 2, 99], "later": 5},
            {"name": "Ink", "brushes": [2, 3], "open": true},
            {}
        ], "favourites": [3, 3, 77, 1], "colour": "red"}"#;
        let mut groups: Groups = serde_json::from_str(text).unwrap();
        groups.tidy(&ids(&[1, 2, 3, 4]).into_iter().collect());
        assert_eq!(groups.folders.len(), 3);
        assert_eq!(groups.folders[0].name, "Folder");
        assert_eq!(groups.folders[0].brushes, ids(&[1, 2]));
        assert_eq!(groups.folders[1].brushes, ids(&[3]));
        assert_eq!(groups.favourites, ids(&[3, 1]));
        assert_eq!(groups.folder_of(BrushId(3)), Some(1));
        assert_eq!(groups.folder_of(BrushId(4)), None);
        groups.forget(BrushId(3));
        assert_eq!(groups.favourites, ids(&[1]));
        assert!(groups.folders[1].brushes.is_empty());
        for id in 0..20 {
            groups.used(BrushId(id));
        }
        groups.used(BrushId(15));
        assert_eq!(groups.recent[..3], ids(&[15, 19, 18])[..]);
        assert_eq!(groups.recent.len(), MAX_RECENT);
        assert!(groups.is_open("recent"));
        groups.fold("recent", false);
        groups.fold("recent", false);
        assert!(!groups.is_open("recent"));
        groups.fold("recent", true);
        assert!(groups.is_open("recent") && groups.folded.is_empty());
    }
}
