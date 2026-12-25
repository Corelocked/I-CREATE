//! All fonts there are, and which of them has what.

use crate::face::{BOLD, REGULAR};
use crate::system::System;
use crate::{BUILT_IN, Bytes, Face, FaceInfo};
use core_engine::FontRef;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

/// Fonts that are kept in memory after use.
const MOST_OPEN: usize = 6;
/// Fonts that help out with missing characters.
const MOST_HELPERS: usize = 24;

enum Source {
    Memory(Arc<Face>),
    File(PathBuf),
}

struct Entry {
    info: FaceInfo,
    source: Source,
}

/// A font, and what has to be done to make it bold or italic if there is none that is.
#[derive(Clone)]
pub struct Cut {
    pub face: Arc<Face>,
    /// If it can have any.
    pub(crate) weight: Option<f32>,
    pub(crate) embolden: bool,
    pub(crate) slant: bool,
}

impl Cut {
    pub(crate) fn new(face: Arc<Face>, bold: bool, italic: bool) -> Self {
        let weight = if bold { BOLD } else { REGULAR };
        Self {
            weight: face.info.any_weight.then_some(weight),
            embolden: bold && !face.info.bold && !face.info.any_weight,
            slant: italic && !face.info.italic,
            face,
        }
    }
}

pub struct Book {
    entries: Vec<Entry>,
    /// Those from files that were used last, newest at the end.
    open: Vec<Arc<Face>>,
    /// In the order in which they are asked for missing characters.
    helpers: Vec<Arc<Face>>,
    /// How many of those do not come from the system.
    own_helpers: usize,
    known: HashMap<char, Option<usize>>,
    system: System,
}

impl Book {
    /// `symbols` are fonts that are only used for missing characters, before those in the
    /// `folders` of the system.
    pub fn new(symbols: Vec<Bytes>, folders: Vec<PathBuf>) -> Self {
        let read = |data: Bytes| {
            let faces = Face::read(data).unwrap_or_default();
            faces.into_iter().map(Arc::new)
        };
        let built_in: Vec<_> = (BUILT_IN.iter())
            .flat_map(|(_, bytes)| read(Arc::new(*bytes)))
            .collect();
        // Those with most characters.
        let helpers = built_in.iter().take(2).cloned();
        let helpers: Vec<_> = helpers.chain(symbols.into_iter().flat_map(read)).collect();
        let entries = built_in.into_iter().map(|face| Entry {
            info: face.info.clone(),
            source: Source::Memory(face),
        });
        Self {
            entries: entries.collect(),
            open: Vec::new(),
            own_helpers: helpers.len(),
            helpers,
            known: HashMap::new(),
            system: System::new(folders),
        }
    }

    pub fn infos(&self) -> impl Iterator<Item = &FaceInfo> {
        self.entries.iter().map(|entry| &entry.info)
    }

    /// Add a font that is read from its file when it is needed.
    pub fn add(&mut self, info: FaceInfo, path: PathBuf) {
        let source = Source::File(path);
        self.entries.push(Entry { info, source });
    }

    /// Add one that stays in memory.
    pub fn keep(&mut self, face: Face) {
        self.entries.push(Entry {
            info: face.info.clone(),
            source: Source::Memory(Arc::new(face)),
        });
    }

    /// Forget all fonts of a file.
    pub fn remove(&mut self, hash: u64) {
        self.entries.retain(|entry| entry.info.hash != hash);
        self.open.retain(|face| face.info.hash != hash);
    }

    /// Whether there is this very font.
    pub fn has(&self, font: &FontRef) -> bool {
        self.infos().any(|info| info.is(font))
    }

    /// The font a text wants, or else one by the same name.
    fn find(&self, font: &FontRef) -> Option<usize> {
        let position = |is: &dyn Fn(&FaceInfo) -> bool| self.infos().position(is);
        position(&|info| info.is(font))
            .or_else(|| position(&|i| i.family == font.family && i.style == font.style))
            .or_else(|| position(&|info| info.family == font.family))
    }

    /// `None` if there is no such font here.
    pub fn cut(&mut self, font: &FontRef, bold: bool, italic: bool) -> Option<Cut> {
        let chosen = self.find(font)?;
        let family = self.entries[chosen].info.family.clone();
        let suits = |index: usize, info: &FaceInfo| {
            let fits = (info.bold == bold) as u32 * 2 + (info.italic == italic) as u32;
            (fits, index == chosen)
        };
        let family = self.infos().enumerate().filter(|(_, i)| i.family == family);
        let (best, _) = family.max_by_key(|&(index, info)| suits(index, info))?;
        Some(Cut::new(self.load(best)?, bold, italic))
    }

    fn load(&mut self, index: usize) -> Option<Arc<Face>> {
        let Entry { info, source } = &self.entries[index];
        let path = match source {
            Source::Memory(face) => return Some(face.clone()),
            Source::File(path) => path,
        };
        let wanted = info.font_ref();
        if let Some(at) = self.open.iter().position(|face| face.info.is(&wanted)) {
            let face = self.open.remove(at);
            self.open.push(face.clone());
            return Some(face);
        }
        let face = std::fs::read(path)
            .map_err(|e| e.to_string())
            .and_then(|bytes| {
                let face = Face::new(Arc::new(bytes), wanted.index, wanted.hash);
                face.map_err(|e| e.to_string())
            });
        match face {
            Ok(face) => {
                let face = Arc::new(face);
                if self.open.len() >= MOST_OPEN {
                    self.open.remove(0);
                }
                self.open.push(face.clone());
                Some(face)
            }
            Err(e) => {
                log::error!("could not read the font {}: {e}", wanted.family);
                None
            }
        }
    }

    /// What everything is written with if nothing else was chosen.
    pub fn standard(&self, bold: bool, italic: bool) -> Cut {
        Cut::new(self.helpers[0].clone(), bold, italic)
    }

    /// The fonts of the system that were needed so far.
    pub fn from_system(&self) -> &[Arc<Face>] {
        &self.helpers[self.own_helpers..]
    }

    /// Another font that has all of these characters, or at least the first one.
    pub(crate) fn helper(&mut self, characters: &[char]) -> Option<Arc<Face>> {
        let all = |face: &&Arc<Face>| face.has(characters).iter().all(|has| *has);
        if let Some(face) = self.helpers.iter().find(all) {
            return Some(face.clone());
        }
        // Whoever has a rare mark often has the letter below it as well.
        let each: Vec<_> = characters.iter().map(|c| self.helper_for(*c)).collect();
        let face = self.helpers.iter().find(all).cloned();
        face.or_else(|| each.into_iter().next().flatten())
    }

    fn helper_for(&mut self, c: char) -> Option<Arc<Face>> {
        if let Some(known) = self.known.get(&c) {
            return known.map(|index| self.helpers[index].clone());
        }
        let has = |face: &Arc<Face>| face.has(&[c])[0];
        let mut found = self.helpers.iter().position(has);
        if found.is_none()
            && self.helpers.len() < MOST_HELPERS
            && let Some(face) = self.system.find(c)
        {
            self.helpers.push(Arc::new(face));
            found = Some(self.helpers.len() - 1);
        }
        self.known.insert(c, found);
        found.map(|index| self.helpers[index].clone())
    }
}
