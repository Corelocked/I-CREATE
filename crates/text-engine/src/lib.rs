//! Fonts, and what is written with them: which characters go where, and the pixels they make.
//! Knows nothing about the GPU or the interface.

mod book;
mod face;
mod files;
mod layout;
mod raster;
mod system;

pub use book::{Book, Cut};
pub use face::{Bytes, Face, FaceInfo, font_hash};
pub use files::{Found, MOST_BYTES, read_fonts};
pub use layout::Layout;
pub use raster::{Sample, draw, sample};

/// The fonts that come with the app: file names and contents. All of them are under the SIL Open
/// Font License, whose text is beside them.
pub const BUILT_IN: [(&str, &[u8]); 8] = [
    ("Nunito.ttf", include_bytes!("../fonts/Nunito.ttf")),
    ("Lora.ttf", include_bytes!("../fonts/Lora.ttf")),
    (
        "PatrickHand-Regular.ttf",
        include_bytes!("../fonts/PatrickHand-Regular.ttf"),
    ),
    (
        "ComicNeue-Regular.ttf",
        include_bytes!("../fonts/ComicNeue-Regular.ttf"),
    ),
    (
        "ComicNeue-Bold.ttf",
        include_bytes!("../fonts/ComicNeue-Bold.ttf"),
    ),
    (
        "ComicNeue-Italic.ttf",
        include_bytes!("../fonts/ComicNeue-Italic.ttf"),
    ),
    (
        "ComicNeue-BoldItalic.ttf",
        include_bytes!("../fonts/ComicNeue-BoldItalic.ttf"),
    ),
    (
        "Bangers-Regular.ttf",
        include_bytes!("../fonts/Bangers-Regular.ttf"),
    ),
];

/// Who made them, and under which terms, as the licence wants it told.
pub const LICENCES: [(&str, &str); 5] = [
    ("Nunito", include_str!("../fonts/Nunito-OFL.txt")),
    ("Lora", include_str!("../fonts/Lora-OFL.txt")),
    ("Patrick Hand", include_str!("../fonts/PatrickHand-OFL.txt")),
    ("Comic Neue", include_str!("../fonts/ComicNeue-OFL.txt")),
    ("Bangers", include_str!("../fonts/Bangers-OFL.txt")),
];
