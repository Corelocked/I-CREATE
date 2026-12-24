use brush_engine::{Brush, Follow};
use brush_io::Palette;
use std::path::Path;
use std::sync::Arc;

const MAX_BYTES: u64 = 256 << 20;

/// What was in a file from outside.
#[derive(Debug, Default, PartialEq)]
pub struct Imported {
    pub brushes: Vec<Brush>,
    pub palettes: Vec<Palette>,
}

/// Goes by what is in the file, as names often get lost on the way.
pub fn import(path: &Path) -> Result<Imported, String> {
    let bytes = read(path)?;
    let name = path.file_stem().unwrap_or_default().to_string_lossy();
    if bytes.starts_with(b"IPCF") {
        let backup = switch_io::ibis::read_backup(&bytes).map_err(|e| e.to_string())?;
        return Ok(from_ibis(backup));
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
        palettes: Vec::new(),
    })
}

pub fn read(path: &Path) -> Result<Vec<u8>, String> {
    let size = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if size > MAX_BYTES {
        return Err("the file is too large".into());
    }
    std::fs::read(path).map_err(|e| e.to_string())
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
        follow: Follow::Nothing,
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use switch_io::ibis;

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
        assert!(star.missing_tip.as_ref().unwrap().ends_with("05"));
        assert_eq!(imported.palettes[0].colors, [[1, 2, 3], [4, 5, 6]]);
        assert!(!imported.palettes[0].name.is_empty());
    }
}
