use brush_engine::{Brush, Follow};
use brush_io::Palette;
use std::path::Path;
use std::sync::Arc;
use switch_io::ibis;
use switch_io::qr::Codes;

const MAX_BYTES: u64 = 256 << 20;

/// What was in a file from outside.
#[derive(Debug, Default, PartialEq)]
pub struct Imported {
    pub brushes: Vec<Brush>,
    pub palettes: Vec<Palette>,
    /// QR codes that are damaged or too blurry.
    pub unreadable: usize,
}

/// Goes by what is in the file, as names often get lost on the way.
pub fn import(path: &Path) -> Result<Imported, String> {
    let bytes = read(path)?;
    let name = path.file_stem().unwrap_or_default().to_string_lossy();
    if bytes.starts_with(b"IPCF") {
        let backup = switch_io::ibis::read_backup(&bytes).map_err(|e| e.to_string())?;
        return Ok(from_ibis(backup));
    }
    if is_picture(&bytes) {
        let codes = match switch_io::qr::read_codes(&bytes) {
            // Still fine as a tip.
            Err(switch_io::Error::TooLarge) if is_png(&bytes) => Ok(Codes::default()),
            codes => codes.map_err(|e| e.to_string()),
        };
        match codes.and_then(from_codes) {
            Ok(Some(imported)) => return Ok(imported),
            Ok(None) => {}
            // Anything goes in the picture of a tip, even something that looks like a code.
            Err(_) if brush_io::has_transparency(&bytes) => {}
            Err(e) => return Err(e),
        }
    }
    if switch_io::qr::is_jpeg(&bytes) {
        return Err("there is no QR code in it. Tips have to be PNG pictures".into());
    }
    let brushes = if is_png(&bytes) {
        let tip = brush_io::tip_from_png(&bytes).map_err(|e| e.to_string())?;
        vec![Brush {
            name: name.into_owned(),
            tip: Some(Arc::new(tip)),
            spacing: 0.1,
            follow: Follow::Nothing,
            ..Brush::default()
        }]
    } else {
        brush_io::read_brushes(&bytes).map_err(|e| e.to_string())?
    };
    Ok(Imported {
        brushes,
        ..Imported::default()
    })
}

/// What the QR codes in a picture hold.
pub fn import_codes(path: &Path) -> Result<Imported, String> {
    let bytes = read(path)?;
    if !is_picture(&bytes) {
        return Err("this is not a PNG or JPEG picture".into());
    }
    let codes = switch_io::qr::read_codes(&bytes).map_err(|e| match e {
        switch_io::Error::TooLarge => {
            "the picture is too large. Cut out the part with the QR code".into()
        }
        e => e.to_string(),
    })?;
    from_codes(codes)?.ok_or_else(|| "there is no QR code in it".into())
}

/// `None` if there are no codes at all.
fn from_codes(codes: Codes) -> Result<Option<Imported>, String> {
    if codes.contents.is_empty() && codes.unreadable == 0 {
        return Ok(None);
    }
    let mut found = switch_io::ibis::Backup::default();
    let mut problem = None;
    for content in &codes.contents {
        match switch_io::ibis::read_code(content) {
            Ok(ibis::Code::Brush(brush)) => found.brushes.push(brush),
            Ok(ibis::Code::Palette(palette)) => found.palettes.push(palette),
            Err(switch_io::Error::WrongKind) => {
                problem = Some("the QR code in it holds no ibis Paint brush or palette".into());
            }
            Err(e) => problem = Some(format!("the QR code in it cannot be used: {e}")),
        }
    }
    if found.brushes.is_empty() && found.palettes.is_empty() {
        return Err(problem.unwrap_or_else(|| {
            "the QR code in it is too blurry. Try the picture as ibis Paint saved it, not a \
             screenshot or a copy from a chat"
                .into()
        }));
    }
    Ok(Some(Imported {
        unreadable: codes.unreadable,
        ..from_ibis(found)
    }))
}

pub fn read(path: &Path) -> Result<Vec<u8>, String> {
    let size = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if size > MAX_BYTES {
        return Err("the file is too large".into());
    }
    std::fs::read(path).map_err(|e| e.to_string())
}

fn is_picture(bytes: &[u8]) -> bool {
    is_png(bytes) || switch_io::qr::is_jpeg(bytes)
}

fn is_png(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x89PNG\r\n\x1a\n")
}

fn from_ibis(backup: switch_io::ibis::Backup) -> Imported {
    let brushes = backup.brushes.into_iter().map(|brush| Brush {
        size: brush.size.clamp(Brush::MIN_SIZE, Brush::MAX_SIZE),
        spacing: brush.spacing.clamp(0.01, 10.0),
        flow: brush.flow.max(0.01),
        angle: Brush::normal_angle(brush.angle.to_radians()),
        // There is no way to paint more with less pressure.
        min_size: (1.0 - brush.pressure_to_size).clamp(0.02, 1.0),
        min_flow: (1.0 - brush.pressure_to_flow).clamp(0.02, 1.0),
        follow: if brush.follows_stroke {
            Follow::Stroke
        } else {
            Follow::Nothing
        },
        missing_tip: (!brush.is_round()).then(|| {
            let id = u128::from_be_bytes(brush.tip);
            format!("ibis {id:032x}")
        }),
        name: brush.name,
        ..Brush::default()
    });
    let palettes = backup.palettes.into_iter().map(|palette| Palette {
        name: if palette.name.trim().is_empty() {
            "Imported palette".into()
        } else {
            palette.name
        },
        colors: palette
            .colors
            .into_iter()
            .flatten()
            .map(|[r, g, b, _]| [r, g, b])
            .collect(),
    });
    Imported {
        brushes: brushes.collect(),
        palettes: palettes.filter(|p| !p.colors.is_empty()).collect(),
        unreadable: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `IBIS_CODE=picture.png cargo test -p app-shell a_real_code -- --ignored --nocapture`
    #[test]
    #[ignore = "needs a real picture"]
    fn a_real_code_becomes_a_brush() {
        let path = std::env::var_os("IBIS_CODE").expect("IBIS_CODE names the file");
        let path = Path::new(&path);
        let imported = import_codes(path).unwrap();
        println!("{:#?}", imported.brushes);
        assert_eq!(import(path), Ok(imported));
    }

    #[test]
    #[ignore = "needs a real backup"]
    fn a_real_backup_survives_the_library() {
        let path = std::env::var_os("IBIS_BACKUP").expect("IBIS_BACKUP names the file");
        let imported = import(Path::new(&path)).unwrap();
        let mut shelf = crate::Shelf::default();
        let brushes = shelf.add(imported.brushes);
        let missing = |b: &Brush| b.missing_tip.is_some();
        let missing = shelf.brushes().iter().filter(|(_, b)| missing(b)).count();
        let palettes = shelf.add_palettes(imported.palettes);
        println!("{brushes} brushes, {missing} without their tip, {palettes} palettes");
        let bytes = brush_io::write_brushes(shelf.brushes().iter().map(|(_, b)| b)).unwrap();
        let again = brush_io::read_brushes(&bytes).unwrap();
        for (after, (_, before)) in again.iter().zip(shelf.brushes()) {
            assert_eq!(after, before);
        }
    }

    #[test]
    fn ibis_brushes_say_which_tip_they_miss() {
        let brush = |name: &str, tip: u128| ibis::Brush {
            name: name.into(),
            size: 0.2,
            spacing: 0.0,
            flow: 0.5,
            angle: 90.0,
            pressure_to_size: 1.5,
            pressure_to_flow: -1.0,
            follows_stroke: tip == 5,
            tip: tip.to_be_bytes(),
        };
        let backup = ibis::Backup {
            palettes: vec![switch_io::Palette {
                name: String::new(),
                colors: vec![Some([1, 2, 3, 255]), None, Some([4, 5, 6, 0])],
            }],
            brushes: vec![
                brush("Round", 0xb0e8_3936_69c5_dbd4_84f4_5440_91f2_7a46),
                brush("Star", 5),
            ],
        };
        let imported = from_ibis(backup);
        let [round, star] = &imported.brushes[..] else {
            panic!("{imported:?}")
        };
        assert_eq!((round.size, round.spacing, round.flow), (1.0, 0.01, 0.5));
        assert!((round.angle - std::f32::consts::FRAC_PI_2).abs() < 1e-6);
        assert_eq!(round.missing_tip, None);
        assert_eq!((round.min_size, round.min_flow), (0.02, 1.0));
        assert_eq!(
            (round.follow, star.follow),
            (Follow::Nothing, Follow::Stroke)
        );
        assert!(star.missing_tip.as_ref().unwrap().ends_with("05"));
        assert_eq!(imported.palettes[0].colors, [[1, 2, 3], [4, 5, 6]]);
        assert!(!imported.palettes[0].name.is_empty());
    }
}
