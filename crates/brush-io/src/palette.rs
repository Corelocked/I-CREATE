use crate::Error;
use serde::{Deserialize, Serialize};

const MAX_COLORS: usize = 4096;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Palette {
    pub name: String,
    /// sRGB.
    pub colors: Vec<[u8; 3]>,
}

pub(crate) fn read_palettes(bytes: &[u8]) -> Result<Vec<Palette>, Error> {
    let mut palettes: Vec<Palette> = serde_json::from_slice(bytes)?;
    for palette in &mut palettes {
        palette.colors.truncate(MAX_COLORS);
    }
    Ok(palettes)
}
