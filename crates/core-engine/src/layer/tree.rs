//! Folders: where layers are in them, and how to get them in and out. Masks are here as well, as
//! both come down to which layers and tiles belong together.

use super::{Layer, LayerId, LayerKind, LayerStack, Mask, Surface};
use crate::BlendMode;
use std::collections::HashSet;
use std::ops::Range;

/// A place between two layers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spot {
    /// The folder it is in.
    pub parent: Option<LayerId>,
    /// How many layers of the list are below it.
    pub at: usize,
}

/// A layer that is drawn, as an index into the stack, with what depends on it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayerNode {
    pub index: usize,
    /// See [`LayerStack::is_through`].
    pub through: bool,
    /// What is in it, if it is a folder.
    pub children: Vec<LayerNode>,
    /// The layers that only show inside of it.
    pub clipped: Vec<LayerNode>,
}

/// All ids in use, those of masks included.
pub(super) fn ids(layers: &[Layer]) -> impl Iterator<Item = LayerId> + '_ {
    let masks = layers.iter().filter_map(|l| Some(l.mask?.id));
    layers.iter().map(|l| l.id).chain(masks)
}

/// Whether no id is there twice, and all layers are right below the folder they are in, which is
/// not in too many others.
pub(super) fn is_sound(layers: &[Layer]) -> bool {
    let mut seen = HashSet::new();
    if !ids(layers).all(|id| seen.insert(id)) {
        return false;
    }
    // From the top, so that a folder comes before what is in it. Once left it is gone, so what
    // is in it cannot be anywhere else, and nothing can be inside itself.
    let mut path: Vec<LayerId> = Vec::new();
    for layer in layers.iter().rev() {
        while path.last().copied() != layer.parent {
            if path.pop().is_none() {
                return false;
            }
        }
        if layer.is_folder() {
            path.push(layer.id);
        }
        if path.len() > LayerStack::MAX_DEPTH {
            return false;
        }
    }
    true
}

impl LayerStack {
    /// So many folders can be inside of each other. Each takes memory of its own to draw.
    pub const MAX_DEPTH: usize = 8;

    /// A layer together with everything in it, which comes right before it.
    pub fn range(&self, index: usize) -> Range<usize> {
        let id = Some(self.layers[index].id);
        let mut start = index;
        while start > 0 && self.layers[start - 1].parent == id {
            start = self.range(start - 1).start;
        }
        start..index + 1
    }

    /// The next one below in the same folder.
    pub fn sibling_below(&self, index: usize) -> Option<usize> {
        let below = self.range(index).start.checked_sub(1)?;
        (self.layers[below].parent == self.layers[index].parent).then_some(below)
    }

    /// The next one above in the same folder.
    pub fn sibling_above(&self, index: usize) -> Option<usize> {
        let parent = self.layers[index].parent;
        let above = self.layers[index + 1..]
            .iter()
            .take_while(|l| Some(l.id) != parent);
        let found = above.enumerate().find(|(_, l)| l.parent == parent);
        found.map(|(i, _)| index + 1 + i)
    }

    /// What is directly in a folder, or in none, bottom first.
    pub fn children(&self, folder: Option<LayerId>) -> Vec<usize> {
        let top = match folder {
            Some(id) => self.index_of(id).unwrap_or(0),
            None => self.layers.len(),
        };
        let top = top.checked_sub(1);
        let mut next = top.filter(|&top| self.layers[top].parent == folder);
        let mut children = Vec::new();
        while let Some(index) = next {
            children.push(index);
            next = self.sibling_below(index);
        }
        children.reverse();
        children
    }

    /// The folders a layer is in, from the inside.
    pub fn ancestors(&self, id: LayerId) -> impl Iterator<Item = &Layer> {
        let parent = |id: LayerId| self.get(self.get(id)?.parent?);
        std::iter::successors(parent(id), move |l| parent(l.id))
    }

    /// Whether the layer above it is clipped to this one.
    pub fn has_clipped(&self, index: usize) -> bool {
        self.sibling_above(index)
            .is_some_and(|above| self.layers[above].clip)
    }

    /// Whether what is in a folder mixes with everything below it. A folder that is clipped, or
    /// that others are clipped to, has to be a picture by itself, and so does one with a blend
    /// mode of its own.
    pub fn is_through(&self, index: usize) -> bool {
        let layer = &self.layers[index];
        matches!(layer.kind, LayerKind::Folder { through: true, .. })
            && layer.blend == BlendMode::Normal
            && !self.is_clipped(index)
            && !self.has_clipped(index)
    }

    /// Whether neither the layer nor a folder it is in is hidden.
    pub fn is_shown(&self, id: LayerId) -> bool {
        self.get(id).is_some_and(|l| l.visible) && self.ancestors(id).all(|l| l.visible)
    }

    /// Whether tiles can belong to this: layers with paint, and masks.
    pub fn owns_tiles(&self, id: LayerId) -> bool {
        let owns = |l: &Layer| l.mask.is_some_and(|m| m.id == id) || (l.id == id && !l.is_folder());
        self.layers.iter().any(owns)
    }

    /// Everything that can have tiles: layers with paint, and masks.
    pub fn tile_owners(&self) -> Vec<LayerId> {
        self.owners(0..self.layers.len())
    }

    /// The same for a layer with its mask, and everything in it.
    pub fn tile_owners_of(&self, id: LayerId) -> Vec<LayerId> {
        self.index_of(id)
            .map_or_else(Vec::new, |index| self.owners(self.range(index)))
    }

    fn owners(&self, range: Range<usize>) -> Vec<LayerId> {
        self.layers[range]
            .iter()
            .flat_map(|l| {
                let paint = (!l.is_folder()).then_some(l.id);
                paint.into_iter().chain(l.mask.map(|m| m.id))
            })
            .collect()
    }

    /// What painting changes.
    pub fn surface(&self) -> Surface {
        let active = self.active();
        if self.on_mask && active.mask.is_some() {
            Surface::Mask
        } else if active.is_folder() {
            Surface::Folder
        } else {
            Surface::Paint
        }
    }

    /// Whose tiles painting changes, unless there is nothing to paint on.
    pub fn painted_id(&self) -> Option<LayerId> {
        match self.surface() {
            Surface::Paint => Some(self.active().id),
            Surface::Mask => self.active().mask.map(|mask| mask.id),
            Surface::Folder => None,
        }
    }

    /// Make a layer active, to paint on its mask if it has one.
    pub fn select_mask(&mut self, id: LayerId) -> bool {
        let selected = self.select(id);
        self.on_mask = selected && self.active().mask.is_some();
        self.on_mask
    }

    /// Give the layer an empty mask, which is painted on from now on.
    pub fn add_mask(&mut self, id: LayerId) -> Option<LayerId> {
        let mask = LayerId(self.next_id);
        let layer = self.get_mut(id).filter(|l| l.mask.is_none())?;
        layer.mask = Some(Mask { id: mask, on: true });
        self.next_id += 1;
        self.select_mask(id);
        Some(mask)
    }

    /// Returns whose tiles are of no use any more.
    pub fn remove_mask(&mut self, id: LayerId) -> Option<LayerId> {
        let mask = self.get_mut(id)?.mask.take();
        if self.active == id {
            self.on_mask = false;
        }
        mask.map(|mask| mask.id)
    }

    /// Add an empty folder above the active layer and those that are clipped to it.
    pub fn add_folder(&mut self) -> Option<LayerId> {
        let mut index = self.index_of(self.active)?;
        while self.has_clipped(index) {
            index = self.sibling_above(index)?;
        }
        let parent = self.layers[index].parent;
        let depth = parent.map_or(0, |parent| 1 + self.ancestors(parent).count());
        if depth >= Self::MAX_DEPTH {
            return None;
        }
        let number = 1 + self.layers.iter().filter(|l| l.is_folder()).count();
        let mut folder = Layer::new(LayerId(self.next_id), format!("Folder {number}"));
        folder.parent = parent;
        folder.kind = LayerKind::Folder {
            open: true,
            through: true,
        };
        self.insert(index + 1, folder)
    }

    /// Show in the panel what is in a folder, or not. Changes nothing about the document.
    pub fn open_folder(&mut self, id: LayerId, open: bool) {
        if let Some(LayerKind::Folder { open: is_open, .. }) =
            self.get_mut(id).map(|layer| &mut layer.kind)
        {
            *is_open = open;
        }
    }

    /// Open all folders that a layer is in.
    pub fn reveal(&mut self, id: LayerId) {
        let folders: Vec<_> = self.ancestors(id).map(|l| l.id).collect();
        for folder in folders {
            self.open_folder(folder, true);
        }
    }

    /// Copy a layer with everything in it to right above it, and make the copy active. Returns
    /// whose tiles each of the new ones has to get. `None` if that would be too many layers.
    pub fn duplicate(&mut self, id: LayerId) -> Option<Vec<(LayerId, LayerId)>> {
        let index = self.index_of(id)?;
        let range = self.range(index);
        if self.layers.len() + range.len() > Self::MAX_LAYERS {
            return None;
        }
        let mut copies = self.layers[range].to_vec();
        let mut pairs = Vec::new();
        let mut next = |old: LayerId| {
            let new = LayerId(self.next_id);
            self.next_id += 1;
            pairs.push((old, new));
            new
        };
        for i in (0..copies.len()).rev() {
            let (old, new) = (copies[i].id, next(copies[i].id));
            copies[i].id = new;
            for inside in copies[..i].iter_mut().filter(|l| l.parent == Some(old)) {
                inside.parent = Some(new);
            }
            if let Some(mask) = &mut copies[i].mask {
                mask.id = next(mask.id);
            }
        }
        let top = copies.last_mut().expect("it has at least one");
        top.name.push_str(" copy");
        (self.active, self.on_mask) = (top.id, false);
        self.layers.splice(index + 1..index + 1, copies);
        Some(pairs)
    }

    /// Turn a folder into a layer that shows the same, and forget what is in it.
    pub fn flatten_folder(&mut self, id: LayerId) {
        let Some(index) = self.index_of(id) else {
            return;
        };
        let range = self.range(index);
        self.select(id);
        self.layers[index].kind = LayerKind::Paint;
        self.layers.drain(range.start..index);
    }

    /// The list after putting a layer, with everything in it, somewhere else.
    fn moved(&self, id: LayerId, spot: Spot) -> Option<Vec<Layer>> {
        let range = self.range(self.index_of(id)?);
        let inside = range.start < spot.at && spot.at < range.end;
        if inside || spot.at > self.layers.len() {
            return None;
        }
        let at = if spot.at >= range.end {
            spot.at - range.len()
        } else {
            spot.at
        };
        let mut layers = self.layers.clone();
        let mut part: Vec<_> = layers.drain(range).collect();
        part.last_mut()?.parent = spot.parent;
        layers.splice(at..at, part);
        // Everything that can be wrong with a place shows in the result.
        is_sound(&layers).then_some(layers)
    }

    /// Whether a layer can be put there, and is not there already.
    pub fn can_move(&self, id: LayerId, spot: Spot) -> bool {
        self.moved(id, spot).is_some_and(|new| new != self.layers)
    }

    /// Put a layer somewhere else, with everything in it. Returns false if it cannot be there,
    /// or is already.
    pub fn move_to(&mut self, id: LayerId, spot: Spot) -> bool {
        let new = self.moved(id, spot).filter(|new| *new != self.layers);
        let moves = new.is_some();
        if let Some(new) = new {
            self.layers = new;
            self.reveal(id);
        }
        moves
    }

    /// Where a layer gets one step up or down, as the panel shows it: past the next layer, into
    /// a folder that is open, or out of the one it is in.
    pub fn next_spot(&self, id: LayerId, up: bool) -> Option<Spot> {
        let index = self.index_of(id)?;
        let own = &self.layers[index];
        let next = if up {
            self.sibling_above(index)
        } else {
            self.sibling_below(index)
        };
        let Some(next) = next else {
            let folder = self.index_of(own.parent?)?;
            return Some(Spot {
                parent: self.layers[folder].parent,
                at: if up {
                    folder + 1
                } else {
                    self.range(folder).start
                },
            });
        };
        let (past, inside) = if up {
            (next + 1, self.range(next).start)
        } else {
            (self.range(next).start, next)
        };
        let into = Spot {
            parent: Some(self.layers[next].id),
            at: inside,
        };
        if self.layers[next].is_open() && self.can_move(id, into) {
            return Some(into);
        }
        Some(Spot {
            parent: own.parent,
            at: past,
        })
    }

    /// The layers that the panel shows, from the top, with the number of folders each is in.
    pub fn rows(&self) -> Vec<(usize, usize)> {
        let mut rows = Vec::new();
        // The folders around the current place, with whether something is shown in them.
        let mut path: Vec<(LayerId, bool)> = Vec::new();
        for (index, layer) in self.layers.iter().enumerate().rev() {
            while path.last().map(|(id, _)| *id) != layer.parent {
                path.pop();
            }
            let shown = path.last().is_none_or(|(_, open)| *open);
            if shown {
                rows.push((index, path.len()));
            }
            if layer.is_folder() {
                path.push((layer.id, shown && layer.is_open()));
            }
        }
        rows
    }

    /// What there is to draw in a folder, or outside of all, bottom first. Hiding a layer hides
    /// what is clipped to it.
    pub fn visible_nodes(&self, folder: Option<LayerId>) -> Vec<LayerNode> {
        let mut nodes: Vec<LayerNode> = Vec::new();
        // Whether the layer that following clipped layers belong to is drawn.
        let mut base_shown = None;
        for index in self.children(folder) {
            let layer = &self.layers[index];
            let shown = layer.visible && layer.opacity > 0.0;
            // A clipped layer with nothing below it acts like a plain one.
            let base = base_shown.filter(|_| layer.clip);
            if base.is_none() {
                base_shown = Some(shown);
            }
            if !shown || base == Some(false) {
                continue;
            }
            let children = if layer.is_folder() {
                self.visible_nodes(Some(layer.id))
            } else {
                Vec::new()
            };
            let node = LayerNode {
                index,
                through: self.is_through(index),
                children,
                clipped: Vec::new(),
            };
            match nodes.last_mut().filter(|_| base.is_some()) {
                Some(base) => base.clipped.push(node),
                None => nodes.push(node),
            }
        }
        nodes
    }
}
