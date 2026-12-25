//! Makes layers of the records in a file.

use super::mode_of;
use super::records::{Folder, Kind, LayerMask, Record};
use core_engine::{Background, Layer, LayerId, LayerKind, LayerStack, Mask};
use std::fmt;

/// What a drawing loses on the way here.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LeftOut {
    /// Why it became a single layer.
    pub flat: Option<String>,
    pub adjustments: usize,
    /// Patterns, gradients and outlines without pixels in the file.
    pub fills: usize,
    pub effects: bool,
    /// Outlines that hide parts of layers.
    pub shapes: bool,
    /// Softer or weaker masks.
    pub masks: bool,
    pub modes: bool,
    pub folders: bool,
    /// Paint beyond the edges of the canvas.
    pub outside: bool,
    /// Text and pictures that are nothing but paint now.
    pub painted: bool,
    pub profile: bool,
}

impl fmt::Display for LeftOut {
    /// One or two sentences for the user, or nothing.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let count = |n: usize, what: &str| match n {
            0 => None,
            1 => Some(format!("1 {what}")),
            _ => Some(format!("{n} {what}s")),
        };
        let when = |is: bool, what: &str| is.then(|| what.to_owned());
        let lost: Vec<String> = [
            count(self.adjustments, "adjustment layer"),
            count(self.fills, "fill layer"),
            when(self.effects, "layer effects"),
            when(self.shapes, "vector masks"),
            when(self.masks, "soft edges of masks"),
            when(self.folders, "some folders in folders"),
            when(self.outside, "paint beyond the edges"),
        ]
        .into_iter()
        .flatten()
        .collect();
        let mut parts: Vec<String> = Vec::new();
        parts.extend(self.flat.clone());
        if let Some((last, others)) = lost.split_last() {
            let list = match others {
                [] => last.clone(),
                _ => format!("{} and {last}", others.join(", ")),
            };
            parts.push(format!("Left out: {list}"));
        }
        if self.painted {
            parts.push("Text and linked pictures are paint now".into());
        }
        if self.modes {
            parts.push("Some blend modes are different".into());
        }
        if self.profile {
            parts.push("Colours may look a little different".into());
        }
        f.write_str(&parts.join(". "))
    }
}

/// Where the pixels of a layer or mask come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    /// The record with this number.
    Paint(usize),
    Mask(usize),
    Fill([u8; 3]),
    /// The whole picture at the end of the file.
    Picture,
}

pub struct Plan {
    pub layers: LayerStack,
    pub parts: Vec<(LayerId, What)>,
    pub left_out: LeftOut,
}

/// The lowest layer, if it is just one colour that covers the whole canvas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bottom {
    pub color: [u8; 3],
}

const WHITE: Background = Background {
    color: [1.0; 3],
    visible: true,
};

/// `None` if there are more layers than there can be here. `is_opaque` if the lowest layer is of
/// the kind that has nothing below it.
pub fn plan(records: &[Record], bottom: Option<Bottom>, is_opaque: bool) -> Option<Plan> {
    if let Some(Bottom { color }) = bottom {
        let paper = Background {
            color: color.map(|v| v as f32 / 255.0),
            visible: !records[0].hidden,
        };
        return build(records, 1..records.len(), paper);
    }
    let paper = Background {
        visible: is_opaque && !records[0].hidden,
        ..WHITE
    };
    build(records, 0..records.len(), paper)
}

/// For a drawing without layers.
pub fn flat_plan(is_opaque: bool, left_out: LeftOut) -> Plan {
    let layer = Layer::new(LayerId(1), "Picture");
    let paper = Background {
        visible: is_opaque,
        ..WHITE
    };
    let layers = LayerStack::from_parts(paper, vec![layer], LayerId(1));
    Plan {
        layers: layers.expect("a single layer is fine"),
        parts: vec![(LayerId(1), What::Picture)],
        left_out,
    }
}

fn clean(name: &str, number: usize) -> String {
    let words: Vec<_> = name
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|word| !word.is_empty())
        .collect();
    if words.is_empty() {
        format!("Layer {number}")
    } else {
        words.join(" ")
    }
}

#[derive(Default)]
struct Builder {
    layers: Vec<Layer>,
    parts: Vec<(LayerId, What)>,
    left_out: LeftOut,
    last_id: u32,
}

impl Builder {
    fn id(&mut self) -> LayerId {
        self.last_id += 1;
        LayerId(self.last_id)
    }

    /// What there is to paint a layer with. `None` if it has to be left out.
    fn paint(&mut self, record: &Record, index: usize) -> Option<What> {
        match record.kind {
            Kind::Adjustment => {
                self.left_out.adjustments += 1;
                return None;
            }
            Kind::Fill(color) if record.area.is_empty() => {
                // Its outline would be missing, and it is all that such a layer is about.
                let color = color.filter(|_| !record.has_shape);
                self.left_out.fills += color.is_none() as usize;
                return color.map(What::Fill);
            }
            Kind::Text | Kind::Object => self.left_out.painted = true,
            Kind::Fill(_) | Kind::Pixels => {}
        }
        Some(What::Paint(index))
    }

    fn mask(&mut self, record: &Record, index: usize) -> Option<Mask> {
        let mask: LayerMask = record.mask?;
        self.left_out.masks |= mask.is_changed;
        let id = self.id();
        self.parts.push((id, What::Mask(index)));
        Some(Mask { id, on: !mask.off })
    }

    fn add(&mut self, record: &Record, index: usize, kind: LayerKind, clip: bool) {
        let mut blend = record.blend;
        if let Some(Folder::End {
            blend: Some(own), ..
        }) = record.folder
        {
            blend = own;
        }
        let id = self.id();
        let mask = self.mask(record, index);
        self.left_out.effects |= record.has_effects;
        // With pixels, it is part of these already.
        self.left_out.shapes |= record.has_shape
            && record.mask.is_none()
            && matches!(record.kind, Kind::Pixels | Kind::Object);
        self.left_out.modes |= &blend != b"pass" && mode_of(&blend).is_none();
        self.layers.push(Layer {
            visible: !record.hidden,
            opacity: record.opacity as f32 / 255.0 * (record.fill as f32 / 255.0),
            blend: mode_of(&blend).unwrap_or_default(),
            clip,
            lock_alpha: record.lock_alpha && kind == LayerKind::Paint,
            kind,
            mask,
            ..Layer::new(id, clean(&record.name, self.layers.len() + 1))
        });
    }

    /// Take apart the folders that are in too many others.
    fn limit_depth(&mut self) {
        let mut index = self.layers.len();
        while index > 0 {
            index -= 1;
            let mut depth = 0;
            let mut around = self.layers[index].parent;
            while let Some(id) = around {
                depth += 1;
                let folder = self.layers.iter().find(|l| l.id == id);
                around = folder.and_then(|l| l.parent);
            }
            if self.layers[index].is_folder() && depth >= LayerStack::MAX_DEPTH {
                let folder = self.layers.remove(index);
                let inside = self
                    .layers
                    .iter_mut()
                    .filter(|l| l.parent == Some(folder.id));
                inside.for_each(|l| l.parent = folder.parent);
                self.parts
                    .retain(|(id, _)| folder.mask.is_none_or(|mask| mask.id != *id));
                self.left_out.folders = true;
            }
        }
    }
}

fn build(records: &[Record], range: std::ops::Range<usize>, paper: Background) -> Option<Plan> {
    let mut builder = Builder::default();
    // The folders that began, each with whether what comes before it had to be left out.
    let mut begun: Vec<(usize, bool)> = Vec::new();
    // What was clipped to a layer that is gone shows everywhere, as it does above the paper and
    // most of what is left out.
    let mut base_gone = range.start > 0;
    for index in range {
        let record = &records[index];
        let kind = match record.folder {
            Some(Folder::Start) => {
                begun.push((builder.layers.len(), base_gone));
                base_gone = false;
                continue;
            }
            Some(Folder::End { open, blend }) => {
                let from;
                (from, base_gone) = begun.pop().unwrap_or((builder.layers.len(), base_gone));
                let through = blend.unwrap_or(record.blend) == *b"pass";
                let kind = LayerKind::Folder { open, through };
                builder.add(record, index, kind, record.clip && !base_gone);
                let (folder, inside) = builder.layers[from..].split_last_mut()?;
                let outer = inside.iter_mut().filter(|l| l.parent.is_none());
                outer.for_each(|l| l.parent = Some(folder.id));
                base_gone &= record.clip;
                None
            }
            None => Some(LayerKind::Paint),
        };
        if let Some(kind) = kind {
            match builder.paint(record, index) {
                Some(what) => {
                    builder.add(record, index, kind, record.clip && !base_gone);
                    let id = builder.layers.last()?.id;
                    builder.parts.push((id, what));
                    base_gone &= record.clip;
                }
                None => base_gone |= !record.clip,
            }
        }
        if builder.layers.len() > 2 * LayerStack::MAX_LAYERS {
            return None;
        }
    }
    builder.limit_depth();
    if builder.layers.is_empty() {
        let id = builder.id();
        builder.layers.push(Layer::new(id, "Layer 1"));
    }
    let top = builder.layers.last()?.id;
    let mut layers = LayerStack::from_parts(paper, builder.layers, top)?;
    // One to paint on, if there is one in sight.
    let rows = layers.rows();
    let mut shown = rows.iter().map(|(index, _)| &layers.layers()[*index]);
    if let Some(id) = shown.find(|l| !l.is_folder()).map(|l| l.id) {
        layers.select(id);
    }
    Some(Plan {
        layers,
        parts: builder.parts,
        left_out: builder.left_out,
    })
}
