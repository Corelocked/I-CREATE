//! The fonts of the system, only to look for characters that no other font has. There can be
//! hundreds, so only the list of characters is read of each, and only when it is needed.

use crate::{Face, MOST_BYTES, font_hash};
use skrifa::raw::tables::cmap::Cmap;
use skrifa::raw::{FontData, FontRead};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const MOST_FILES: usize = 3000;
const MOST_MAP: u32 = 8 << 20;

/// Better ones for many scripts first. Parts of file names in small letters.
const FIRST: [&str; 16] = [
    "roboto-regular",
    "misans",
    "segoeui.",
    "arial.",
    "notosanscjk",
    "notosansjp",
    "yugothm",
    "meiryo.",
    "msgothic",
    "msyh.",
    "malgun.",
    "nirmala",
    "leelawui.",
    "seguisym",
    "seguiemj",
    "notosans",
];
/// These stand out more between other letters.
const LAST: [&str; 9] = [
    "bold",
    "italic",
    "light",
    "thin",
    "black",
    "mono",
    "serif",
    "condensed",
    "emoji",
];

pub struct System {
    folders: Vec<PathBuf>,
    files: Option<Vec<Listed>>,
}

struct Listed {
    path: PathBuf,
    /// Its table of characters. Empty if it is of no use.
    map: Option<Vec<u8>>,
}

impl System {
    pub fn new(folders: Vec<PathBuf>) -> Self {
        Self {
            folders,
            files: None,
        }
    }

    /// A font that can draw this character.
    pub fn find(&mut self, c: char) -> Option<Face> {
        let folders = &self.folders;
        let files = self.files.get_or_insert_with(|| list(folders));
        for file in files {
            let map = file
                .map
                .get_or_insert_with(|| read_map(&file.path).unwrap_or_default());
            let has = !map.is_empty()
                && Cmap::read(FontData::new(map))
                    .is_ok_and(|map| map.map_codepoint(c).is_some_and(|g| g.to_u32() != 0));
            if !has {
                continue;
            }
            match open(&file.path) {
                // It may only have a picture of it.
                Some(face) if face.has_shape(c) => return Some(face),
                Some(_) => {}
                None => map.clear(),
            }
        }
        None
    }
}

fn list(folders: &[PathBuf]) -> Vec<Listed> {
    let mut paths = Vec::new();
    for folder in folders {
        let Ok(entries) = std::fs::read_dir(folder) else {
            continue;
        };
        for entry in entries.flatten().take(MOST_FILES) {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_lowercase();
            if ![".ttf", ".otf", ".ttc", ".otc"]
                .iter()
                .any(|end| name.ends_with(end))
            {
                continue;
            }
            let first = FIRST.iter().position(|part| name.contains(part));
            let last = LAST.iter().any(|part| name.contains(part));
            paths.push((last, first.unwrap_or(FIRST.len()), name.len(), path));
        }
    }
    paths.sort();
    let paths = paths.into_iter().map(|(.., path)| path);
    paths.map(|path| Listed { path, map: None }).collect()
}

/// Only the table of characters, if the font has shapes for them.
fn read_map(path: &Path) -> Option<Vec<u8>> {
    let mut file = File::open(path).ok()?;
    let mut head = [0; 16];
    file.read_exact(&mut head).ok()?;
    let number = |bytes: &[u8]| u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let start = if head.starts_with(b"ttcf") {
        number(&head[12..])
    } else {
        0
    };
    file.seek(SeekFrom::Start(start as u64 + 4)).ok()?;
    let mut count = [0; 8];
    file.read_exact(&mut count).ok()?;
    let count = u16::from_be_bytes([count[0], count[1]]).min(200) as usize;
    let mut tables = vec![0; count * 16];
    file.read_exact(&mut tables).ok()?;
    let find = |tag: &[u8; 4]| tables.chunks(16).find(|table| table.starts_with(tag));
    find(b"glyf")
        .or_else(|| find(b"CFF "))
        .or_else(|| find(b"CFF2"))?;
    let table = find(b"cmap")?;
    let (offset, length) = (number(&table[8..]), number(&table[12..]));
    if length > MOST_MAP {
        return None;
    }
    file.seek(SeekFrom::Start(offset as u64)).ok()?;
    let mut map = Vec::new();
    file.take(length as u64).read_to_end(&mut map).ok()?;
    Some(map)
}

fn open(path: &Path) -> Option<Face> {
    let size = std::fs::metadata(path).ok()?.len();
    if size > MOST_BYTES {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let hash = font_hash(&bytes);
    Face::new(Arc::new(bytes), 0, hash).ok()
}
