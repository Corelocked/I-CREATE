use crate::palette::read_palettes;
use crate::{EXTENSION, Error, Palette, read_brushes, write_brushes};
use brush_engine::Brush;
use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Also the name of the brush's file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BrushId(pub u64);

/// A folder with one file per brush, so that a damaged file costs one brush, with their order
/// and with the palettes.
pub struct Library {
    folder: PathBuf,
}

/// What was found when opening a library.
pub struct Opened {
    pub library: Library,
    /// In order. `None` if there has never been a library here.
    pub brushes: Option<Vec<(BrushId, Brush)>>,
    /// For the next brush. Not used by any file, readable or not.
    pub next: u64,
    pub palettes: Vec<Palette>,
    /// The brushes of the [`TOOLS`]. `None` if there was never another than the plain one.
    pub tools: [Option<Brush>; TOOLS.len()],
    /// One for each file that could not be read. Those files are left alone.
    pub problems: Vec<Error>,
}

const ORDER: &str = "order.json";
const PALETTES: &str = "palettes.json";
/// What has a brush of its own, in a file with this name instead of a number.
pub const TOOLS: [&str; 4] = ["eraser", "smudge", "blur", "liquify"];

impl Library {
    pub fn open(folder: &Path) -> Result<Opened, Error> {
        std::fs::create_dir_all(folder)?;
        let mut found = HashMap::new();
        let mut problems = Vec::new();
        let mut next = 1;
        for entry in std::fs::read_dir(folder)? {
            let path = entry?.path();
            let id = path
                .file_name()
                .and_then(|name| name.to_str()?.strip_suffix(EXTENSION)?.strip_suffix('.'))
                .and_then(|id| id.parse().ok());
            let Some(id) = id.filter(|&id: &u64| id < u64::MAX) else {
                continue;
            };
            next = next.max(id + 1);
            match read_one(&path) {
                Ok(brush) => _ = found.insert(BrushId(id), brush),
                Err(e) => problems.push(e),
            }
        }
        let order = match std::fs::read(folder.join(ORDER)) {
            Ok(bytes) => Some(serde_json::from_slice::<Vec<u64>>(&bytes).unwrap_or_default()),
            Err(_) => None,
        };
        let library = Self {
            folder: folder.to_owned(),
        };
        let palettes = match std::fs::read(folder.join(PALETTES)) {
            Ok(bytes) => read_palettes(&bytes).unwrap_or_else(|e| {
                problems.push(e);
                Vec::new()
            }),
            Err(_) => Vec::new(),
        };
        let tools = TOOLS.map(|tool| {
            let path = folder.join(format!("{tool}.{EXTENSION}"));
            let brush = path.exists().then(|| read_one(&path))?;
            brush.map_err(|e| problems.push(e)).ok()
        });
        if order.is_none() && next == 1 {
            return Ok(Opened {
                library,
                brushes: None,
                next,
                palettes,
                tools,
                problems,
            });
        }
        let mut brushes = Vec::new();
        for id in order.unwrap_or_default().into_iter().map(BrushId) {
            brushes.extend(found.remove(&id).map(|brush| (id, brush)));
        }
        let mut rest: Vec<_> = found.into_iter().collect();
        rest.sort_by_key(|(id, _)| id.0);
        brushes.extend(rest);
        Ok(Opened {
            library,
            brushes: Some(brushes),
            next,
            palettes,
            tools,
            problems,
        })
    }

    pub fn save(&self, id: BrushId, brush: &Brush) -> Result<(), Error> {
        self.replace(&file_name(id), &write_brushes([brush])?)
    }

    /// `tool` is a position in [`TOOLS`].
    pub fn save_tool(&self, tool: usize, brush: &Brush) -> Result<(), Error> {
        self.replace(
            &format!("{}.{EXTENSION}", TOOLS[tool]),
            &write_brushes([brush])?,
        )
    }

    pub fn remove(&self, id: BrushId) -> Result<(), Error> {
        match std::fs::remove_file(self.folder.join(file_name(id))) {
            // Then there is nothing left to do.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            result => Ok(result?),
        }
    }

    pub fn save_order(&self, ids: &[BrushId]) -> Result<(), Error> {
        let ids: Vec<u64> = ids.iter().map(|id| id.0).collect();
        self.replace(ORDER, &serde_json::to_vec(&ids)?)
    }

    pub fn save_palettes(&self, palettes: &[Palette]) -> Result<(), Error> {
        self.replace(PALETTES, &serde_json::to_vec(palettes)?)
    }

    /// The old file stays until the new one is complete.
    fn replace(&self, name: &str, bytes: &[u8]) -> Result<(), Error> {
        let temporary = self.folder.join(format!("{name}.saving"));
        let saved = File::create(&temporary)
            .and_then(|mut file| {
                file.write_all(bytes)?;
                file.sync_all()
            })
            .and_then(|()| std::fs::rename(&temporary, self.folder.join(name)));
        if saved.is_err() {
            // The first error is the one that matters.
            let _ = std::fs::remove_file(&temporary);
        }
        Ok(saved?)
    }
}

fn read_one(path: &Path) -> Result<Brush, Error> {
    let brushes = read_brushes(&std::fs::read(path)?)?;
    let first = brushes.into_iter().next();
    first.ok_or_else(|| Error::Invalid("no brush in it".into()))
}

fn file_name(id: BrushId) -> String {
    format!("{}.{EXTENSION}", id.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folder(PathBuf);

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn the_library_keeps_brushes_and_their_order() {
        let name = format!("i-create-{}-brushes", std::process::id());
        let folder = Folder(std::env::temp_dir().join(name));
        let opened = Library::open(&folder.0).unwrap();
        assert!(opened.brushes.is_none());
        let library = opened.library;
        assert_eq!(opened.next, 1);
        let mut brushes: Vec<_> = Brush::presets()
            .into_iter()
            .zip(1..)
            .map(|(brush, id)| (BrushId(id), brush))
            .collect();
        for (id, brush) in &brushes {
            library.save(*id, brush).unwrap();
        }
        brushes.reverse();
        let ids: Vec<_> = brushes.iter().map(|(id, _)| *id).collect();
        library.save_order(&ids).unwrap();
        brushes[2].1.size = 33.0;
        library.save(ids[2], &brushes[2].1).unwrap();
        library.remove(ids[0]).unwrap();
        brushes.remove(0);

        let damaged = folder.0.join(file_name(ids[1]));
        std::fs::write(&damaged, b"oops").unwrap();
        brushes.remove(0);
        // Not in the order yet, as after a crash.
        let late = BrushId(9);
        library.save(late, &Brush::default()).unwrap();
        let palettes = [Palette {
            name: "Sky".into(),
            colors: vec![[1, 2, 255]],
        }];
        library.save_palettes(&palettes).unwrap();
        let again = Library::open(&folder.0).unwrap();
        let read = again.brushes.unwrap();
        assert_eq!(&read[..read.len() - 1], &brushes[..]);
        assert_eq!(read.last().unwrap(), &(late, Brush::default()));
        assert_eq!((again.problems.len(), again.next), (1, 10));
        assert_eq!(again.palettes, palettes);
        assert!(damaged.exists());

        for (id, _) in read {
            again.library.remove(id).unwrap();
        }
        std::fs::remove_file(&damaged).unwrap();
        let emptied = Library::open(&folder.0).unwrap().brushes.unwrap();
        assert!(emptied.is_empty(), "an emptied library is not a new one");
    }
}
