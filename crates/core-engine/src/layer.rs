use crate::{BlendMode, TileCoord};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LayerId(pub u32);

/// A tile of one layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TileId {
    pub layer: LayerId,
    pub coord: TileCoord,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Layer {
    pub id: LayerId,
    pub name: String,
    pub visible: bool,
    /// 0..=1
    pub opacity: f32,
    pub blend: BlendMode,
    /// Only show where the nearest unclipped layer below has paint.
    pub clip: bool,
    /// Painting changes colours but never coverage.
    pub lock_alpha: bool,
}

/// What lies under all layers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Background {
    /// sRGB-encoded.
    pub color: [f32; 3],
    pub visible: bool,
}

/// The layers of a document, bottom first, without their pixels. There is always at least one,
/// and always an active one.
#[derive(Clone, Debug, PartialEq)]
pub struct LayerStack {
    pub background: Background,
    layers: Vec<Layer>,
    active: LayerId,
    next_id: u32,
}

/// A visible layer together with the layers clipped to it, as indices into the stack.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipGroup {
    pub base: usize,
    pub clipped: Vec<usize>,
}

impl Default for LayerStack {
    fn default() -> Self {
        let mut stack = Self {
            background: Background {
                color: [1.0; 3],
                visible: true,
            },
            layers: Vec::new(),
            active: LayerId(0),
            next_id: 1,
        };
        stack.add();
        stack
    }
}

impl LayerStack {
    /// More than this helps nobody and would only strain memory.
    pub const MAX_LAYERS: usize = 128;

    /// Rebuild a stack from a file. `None` if the layers do not form a valid one.
    pub fn from_parts(background: Background, layers: Vec<Layer>, active: LayerId) -> Option<Self> {
        let unique: std::collections::HashSet<_> = layers.iter().map(|l| l.id).collect();
        let valid = (1..=Self::MAX_LAYERS).contains(&layers.len())
            && unique.len() == layers.len()
            && unique.contains(&active)
            && layers.iter().all(|l| (0.0..=1.0).contains(&l.opacity));
        let next_id = layers.iter().map(|l| l.id.0).max()?.checked_add(1)?;
        valid.then_some(Self {
            background,
            layers,
            active,
            next_id,
        })
    }

    pub fn layers(&self) -> &[Layer] {
        &self.layers
    }

    /// Whether both look the same, whichever layer is active.
    pub fn same_content(&self, other: &Self) -> bool {
        self.background == other.background && self.layers == other.layers
    }

    /// Whether a layer can be merged into the one below without changing how others look.
    pub fn can_merge_down(&self, id: LayerId) -> bool {
        let Some(index) = self.index_of(id).filter(|&index| index > 0) else {
            return false;
        };
        let (lower, upper) = (&self.layers[index - 1], &self.layers[index]);
        // Layers clipped to the upper one would suddenly show wherever the lower one has paint.
        let is_base = self.layers.get(index + 1).is_some_and(|l| l.clip);
        let fits = upper.clip || !(is_base || self.is_clipped(index - 1));
        lower.visible && upper.visible && fits
    }

    /// Whether a layer is clipped to another one. The bottom layer never is, whatever it says.
    pub fn is_clipped(&self, index: usize) -> bool {
        index > 0 && self.layers[index].clip
    }

    pub fn index_of(&self, id: LayerId) -> Option<usize> {
        self.layers.iter().position(|l| l.id == id)
    }

    pub fn get(&self, id: LayerId) -> Option<&Layer> {
        self.layers.iter().find(|l| l.id == id)
    }

    pub fn get_mut(&mut self, id: LayerId) -> Option<&mut Layer> {
        self.layers.iter_mut().find(|l| l.id == id)
    }

    pub fn active(&self) -> &Layer {
        self.get(self.active).expect("the active layer exists")
    }

    pub fn select(&mut self, id: LayerId) -> bool {
        let exists = self.index_of(id).is_some();
        if exists {
            self.active = id;
        }
        exists
    }

    /// Add an empty layer above the active one and make it active. `None` if there are too many.
    /// Between a layer and those clipped to it, it is clipped as well, so that they still show.
    pub fn add(&mut self) -> Option<LayerId> {
        let index = self.index_of(self.active).map_or(0, |i| i + 1);
        let id = LayerId(self.next_id);
        let layer = Layer {
            id,
            name: format!("Layer {}", self.next_id),
            visible: true,
            opacity: 1.0,
            blend: BlendMode::Normal,
            clip: self.layers.get(index).is_some_and(|l| l.clip),
            lock_alpha: false,
        };
        self.insert(index, layer)
    }

    /// Copy a layer's settings into a new layer right above it.
    pub fn duplicate(&mut self, id: LayerId) -> Option<LayerId> {
        let index = self.index_of(id)?;
        let mut copy = self.layers[index].clone();
        copy.id = LayerId(self.next_id);
        copy.name.push_str(" copy");
        self.insert(index + 1, copy)
    }

    fn insert(&mut self, index: usize, layer: Layer) -> Option<LayerId> {
        if self.layers.len() >= Self::MAX_LAYERS {
            return None;
        }
        self.next_id += 1;
        self.active = layer.id;
        self.layers.insert(index, layer);
        Some(self.active)
    }

    /// The last layer cannot be removed.
    pub fn remove(&mut self, id: LayerId) -> bool {
        let Some(index) = self.index_of(id).filter(|_| self.layers.len() > 1) else {
            return false;
        };
        self.layers.remove(index);
        if self.active == id {
            self.active = self.layers[index.saturating_sub(1)].id;
        }
        true
    }

    /// Move a layer so that it ends up at `index`, counted from the bottom.
    pub fn move_to(&mut self, id: LayerId, index: usize) -> bool {
        let Some(from) = self.index_of(id) else {
            return false;
        };
        let index = index.min(self.layers.len() - 1);
        let layer = self.layers.remove(from);
        self.layers.insert(index, layer);
        from != index
    }

    /// What there is to draw, bottom first. Hiding a layer hides what is clipped to it.
    pub fn visible_groups(&self) -> Vec<ClipGroup> {
        let shows = |l: &Layer| l.visible && l.opacity > 0.0;
        let mut groups: Vec<ClipGroup> = Vec::new();
        // Whether the layer that following clipped layers belong to is drawn.
        let mut base_shown = None;
        for (index, layer) in self.layers.iter().enumerate() {
            match (layer.clip, base_shown) {
                (true, Some(true)) if shows(layer) => {
                    groups.last_mut().unwrap().clipped.push(index);
                }
                (true, Some(_)) => {}
                // A clipped layer with nothing below it acts like a plain one.
                _ => {
                    base_shown = Some(shows(layer));
                    if shows(layer) {
                        groups.push(ClipGroup {
                            base: index,
                            clipped: Vec::new(),
                        });
                    }
                }
            }
        }
        groups
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(stack: &LayerStack) -> Vec<u32> {
        stack.layers().iter().map(|l| l.id.0).collect()
    }

    #[test]
    fn add_remove_and_move() {
        let mut s = LayerStack::default();
        let two = s.add().unwrap();
        let three = s.add().unwrap();
        s.select(two);
        let four = s.add().unwrap();
        assert_eq!(names(&s), [1, 2, 4, 3]);
        assert!(s.move_to(four, 99));
        assert_eq!(names(&s), [1, 2, 3, 4]);
        assert!(!s.move_to(four, 3));
        assert!(s.remove(four));
        assert_eq!(s.active().id, three);
        assert!(s.remove(three) && s.remove(two));
        assert!(!s.remove(LayerId(1)), "the last layer has to stay");
        assert!(!s.select(three));
        // Ids are never reused, so undo data cannot end up in the wrong layer.
        assert_eq!(s.add(), Some(LayerId(5)));
    }

    #[test]
    fn duplicates_sit_above_the_original() {
        let mut s = LayerStack::default();
        s.add();
        s.get_mut(LayerId(1)).unwrap().opacity = 0.4;
        s.duplicate(LayerId(1)).unwrap();
        assert_eq!(names(&s), [1, 3, 2]);
        assert_eq!(s.active().opacity, 0.4);
        while s.add().is_some() {}
        assert_eq!(s.layers().len(), LayerStack::MAX_LAYERS);
        assert_eq!(s.duplicate(LayerId(1)), None);
    }

    #[test]
    fn clipping_groups() {
        let mut s = LayerStack::default();
        for _ in 0..5 {
            s.add();
        }
        for i in [0, 2, 3, 5] {
            s.layers[i].clip = true;
        }
        let group = |base, clipped: &[usize]| ClipGroup {
            base,
            clipped: clipped.to_vec(),
        };
        let all = [group(0, &[]), group(1, &[2, 3]), group(4, &[5])];
        assert_eq!(s.visible_groups(), all);
        s.layers[3].visible = false;
        assert_eq!(s.visible_groups()[1], group(1, &[2]));
        s.layers[1].visible = false;
        assert_eq!(s.visible_groups(), [group(0, &[]), group(4, &[5])]);
    }

    #[test]
    fn adding_a_layer_keeps_clipped_ones_visible() {
        let mut s = LayerStack::default();
        s.add();
        s.layers[1].clip = true;
        s.select(LayerId(1));
        s.add();
        assert_eq!(names(&s), [1, 3, 2]);
        let group = ClipGroup {
            base: 0,
            clipped: vec![1, 2],
        };
        assert_eq!(s.visible_groups(), [group]);
    }

    #[test]
    fn merging_respects_clipping() {
        let mut s = LayerStack::default();
        for _ in 0..3 {
            s.add();
        }
        let can_merge = |s: &LayerStack| [2, 3, 4].map(|id| s.can_merge_down(LayerId(id)));
        assert_eq!(can_merge(&s), [true; 3]);
        s.layers[2].clip = true;
        // 2 has a layer clipped to it, and 4 would become clipped itself.
        assert_eq!(can_merge(&s), [false, true, false]);
        // At the bottom, there is nothing to be clipped to.
        s.layers[2].clip = false;
        s.layers[0].clip = true;
        assert_eq!(can_merge(&s), [true; 3]);
    }

    #[test]
    fn broken_files_do_not_make_a_stack() {
        let good = LayerStack::default();
        let build = |layers: Vec<Layer>, active| {
            LayerStack::from_parts(good.background, layers, LayerId(active))
        };
        assert_eq!(build(good.layers.clone(), 1), Some(good.clone()));
        assert_eq!(build(vec![], 1), None);
        assert_eq!(build(good.layers.clone(), 2), None);
        assert_eq!(
            build([good.layers.clone(), good.layers.clone()].concat(), 1),
            None
        );
        let mut nan = good.layers.clone();
        nan[0].opacity = f32::NAN;
        assert_eq!(build(nan, 1), None);
        let mut last = good.layers.clone();
        last[0].id = LayerId(u32::MAX);
        assert_eq!(build(last, u32::MAX), None);
    }
}
