//! Font files as they come from anywhere, alone or in an archive. Nothing in them is trusted.

use crate::{Bytes, Face, FaceInfo};
use std::collections::HashSet;
use std::io::{Read, Seek, SeekFrom};
use std::sync::Arc;
use zip::ZipArchive;

/// Of one file. The largest fonts, with all of Chinese, take less.
pub const MOST_BYTES: u64 = 64 << 20;
/// Of all fonts in an archive together, once they are unpacked.
const MOST_UNPACKED: u64 = 256 << 20;
const MOST_FONTS: usize = 500;
const MOST_ENTRIES: usize = 10_000;

/// A file with one or more fonts.
pub struct Found {
    pub name: String,
    pub bytes: Vec<u8>,
    pub faces: Vec<FaceInfo>,
}

/// Pass on what a file has, going by its contents: names and tablets often say nothing useful.
/// One font at a time, as all of an archive could be too much for the memory of a tablet.
/// Returns what could not be read, with the reasons.
pub fn read_fonts(
    name: &str,
    mut file: impl Read + Seek,
    is_done: &dyn Fn() -> bool,
    keep: &mut dyn FnMut(Found),
) -> Vec<(String, String)> {
    let mut start = Vec::new();
    let read_start = (&mut file).take(4).read_to_end(&mut start);
    if let Err(e) = read_start.and_then(|_| file.seek(SeekFrom::Start(0))) {
        return vec![(name.into(), e.to_string())];
    }
    if start != b"PK\x03\x04" {
        let mut bytes = Vec::new();
        let all = file.take(MOST_BYTES + 1).read_to_end(&mut bytes);
        return match all
            .map_err(|e| e.to_string())
            .and_then(|_| read(name, bytes))
        {
            Ok(found) => {
                keep(found);
                Vec::new()
            }
            Err(e) => vec![(name.into(), e)],
        };
    }
    let mut failed = Vec::new();
    let Ok(mut archive) = ZipArchive::new(file) else {
        return vec![(name.into(), "the archive is damaged".into())];
    };
    let mut room = MOST_UNPACKED;
    let mut seen = HashSet::new();
    for index in 0..archive.len().min(MOST_ENTRIES) {
        if is_done() {
            break;
        }
        let Ok(mut entry) = archive.by_index(index) else {
            continue;
        };
        let Ok(inside) = entry.name().map(|name| name.replace('\\', "/")) else {
            continue;
        };
        let short = inside.rsplit('/').next().unwrap_or_default().to_owned();
        // Macs put a hidden file beside each.
        let hidden = short.starts_with('.') || inside.starts_with("__MACOSX");
        let lower = short.to_lowercase();
        let is_font = [".ttf", ".otf", ".ttc", ".otc", ".woff", ".woff2"]
            .iter()
            .any(|end| lower.ends_with(end));
        if entry.is_dir() || hidden || !is_font {
            continue;
        }
        if seen.len() >= MOST_FONTS {
            failed.push((short, "there are too many fonts in the archive".into()));
            break;
        }
        // Whatever it says about its size, no more than this is unpacked.
        let most = room.min(MOST_BYTES);
        let mut bytes = Vec::new();
        let read_all = (&mut entry).take(most + 1).read_to_end(&mut bytes);
        if read_all.is_err() {
            failed.push((short, "it is damaged".into()));
            continue;
        }
        if bytes.len() as u64 > most {
            failed.push((short, "it is too large".into()));
            if most == room {
                break;
            }
            continue;
        }
        room -= bytes.len() as u64;
        match read(&short, bytes) {
            // The same font is often in several folders.
            Ok(font) => {
                if seen.insert(font.faces[0].hash) {
                    keep(font);
                }
            }
            Err(e) => failed.push((short, e)),
        }
    }
    if seen.is_empty() && failed.is_empty() {
        failed.push((name.into(), "there are no fonts in it".into()));
    }
    failed
}

fn read(name: &str, bytes: Vec<u8>) -> Result<Found, String> {
    if bytes.starts_with(b"wOFF") || bytes.starts_with(b"wOF2") {
        let text = "it is a font for websites (WOFF). Look for the same font as .ttf or .otf";
        return Err(text.into());
    }
    if bytes.len() as u64 > MOST_BYTES {
        return Err("it is too large".into());
    }
    let data = Arc::new(bytes);
    let faces = {
        let shared: Bytes = data.clone();
        // What reads fonts is careful, but there is no end to how odd a file can be.
        let read = std::panic::AssertUnwindSafe(|| Face::read(shared));
        let faces = std::panic::catch_unwind(read);
        let faces = faces.unwrap_or_else(|_| Err("it is damaged".into()))?;
        faces.into_iter().map(|face| face.info).collect()
    };
    let bytes = Arc::try_unwrap(data).unwrap_or_else(|data| data.to_vec());
    let name = name.into();
    Ok(Found { name, bytes, faces })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BUILT_IN;
    use std::io::{Cursor, Write};
    use zip::ZipWriter;
    use zip::write::SimpleFileOptions;

    fn archive(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, bytes) in files {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    fn never() -> bool {
        false
    }

    fn read_all(name: &str, bytes: Vec<u8>) -> (Vec<Found>, Vec<(String, String)>) {
        let mut found = Vec::new();
        let failed = read_fonts(name, Cursor::new(bytes), &never, &mut |f| found.push(f));
        (found, failed)
    }

    #[test]
    fn built_in_fonts_can_be_read_and_have_accents() {
        for (name, bytes) in BUILT_IN {
            let faces = Face::read(Arc::new(bytes)).unwrap();
            assert_eq!(faces.len(), 1, "{name}");
            let needed: Vec<_> = "AZaz019 ñÑáéíóúüçßàêöÅøœ¿¡ŋ’“”…-".chars().collect();
            let has = faces[0].has(&needed);
            let missing: String = (needed.iter().zip(has))
                .filter_map(|(c, has)| (!has).then_some(*c))
                .collect();
            assert!(missing.is_empty() || missing == "ŋ", "{name}: {missing}");
            println!("{:?}", faces[0].info);
        }
    }

    #[test]
    fn archives_are_searched() {
        let [(_, nunito), (_, lora), ..] = BUILT_IN;
        let zip = archive(&[
            ("Fonts/Nunito.ttf", nunito),
            ("static/Copy of Nunito.TTF", nunito),
            ("Fonts/Lora.otf", lora),
            ("Fonts/broken.ttf", &lora[..500]),
            ("Fonts/web.woff2", b"wOF2...."),
            ("__MACOSX/Fonts/._Lora.ttf", b"nothing"),
            ("OFL.txt", b"a licence"),
        ]);
        let (found, failed) = read_all("fonts.zip", zip);
        let families: Vec<_> = found.iter().map(|f| f.faces[0].family.as_str()).collect();
        assert_eq!(families, ["Nunito", "Lora"]);
        let failed: Vec<_> = failed.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(failed, ["broken.ttf", "web.woff2"]);

        let (found, failed) = read_all("a.zip", archive(&[("a.txt", b"hello")]));
        assert!(found.is_empty() && failed.len() == 1);
        let mut broken = archive(&[("Nunito.ttf", nunito)]);
        broken.truncate(1000);
        assert!(read_all("a.zip", broken).0.is_empty());
    }

    #[test]
    fn bombs_do_not_go_off() {
        let zeros = vec![0; MOST_BYTES as usize + 1];
        let zip = archive(&[("large.ttf", &zeros), ("Lora.ttf", BUILT_IN[1].1)]);
        assert!(zip.len() < 1 << 20);
        let (found, failed) = read_all("a.zip", zip);
        assert_eq!((found.len(), failed.len()), (1, 1));
        assert!(failed[0].1.contains("too large"));
    }

    #[test]
    fn damaged_fonts_do_no_harm() {
        let mut seed = 1u32;
        let mut random = move || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as usize
        };
        for round in 0..60 {
            let (_, font) = BUILT_IN[round % BUILT_IN.len()];
            let mut bytes = font.to_vec();
            if round % 3 == 0 {
                bytes.truncate(random() % bytes.len());
            } else {
                for _ in 0..1 + random() % 200 {
                    let at = random() % bytes.len();
                    bytes[at] = random() as u8;
                }
                // The first tables are what everything else depends on.
                let at = random() % 400;
                bytes[at] = random() as u8;
            }
            let Ok(faces) = Face::read(Arc::new(bytes)) else {
                continue;
            };
            let mut book = crate::Book::new(Vec::new(), Vec::new());
            for face in faces {
                let text = core_engine::TextBlock {
                    content: "Affe ñ\nيكب 12".into(),
                    font: face.info.font_ref(),
                    ..Default::default()
                };
                book.keep(face);
                let layout = crate::Layout::new(&text, &mut book);
                crate::draw(&text, &layout, core_engine::CanvasSize::new(300, 200));
            }
        }
    }
}
