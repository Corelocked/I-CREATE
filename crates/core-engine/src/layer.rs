mod tree;

use crate::{BlendMode, TextBlock, TileCoord};
use std::sync::Arc;

pub use tree::{LayerNode, Spot};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LayerId(pub u32);

/// A tile of one layer, or of its mask.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TileId {
    pub layer: LayerId,
    pub coord: TileCoord,
}

/// What a layer is made of.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LayerKind {
    #[default]
    Paint,
    /// Holds the layers right below it that name it as their parent, and no paint of its own.
    Folder {
        /// The panel shows what is in it.
        open: bool,
        /// Its layers mix with everything below the folder, as if it was not there. Otherwise
        /// they are flattened by themselves first. See [`LayerStack::is_through`].
        through: bool,
    },
}

/// Hides parts of a layer without erasing them. It has tiles of its own, in which black paint
/// hides: the more of it there is, the less the layer shows. So where a mask is empty, or was
/// moved, cropped or erased away, everything shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mask {
    /// Of its tiles. Never the same as that of a layer.
    pub id: LayerId,
    /// It can be ignored for a while.
    pub on: bool,
}

/// What painting on the active layer changes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Surface {
    #[default]
    Paint,
    Mask,
    /// Nothing, as a folder has no paint.
    Folder,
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
    pub kind: LayerKind,
    /// The folder it is in.
    pub parent: Option<LayerId>,
    pub mask: Option<Mask>,
    /// What its paint says, as long as nothing else was painted on it.
    pub text: Option<Arc<TextBlock>>,
}

impl Layer {
    /// An ordinary layer without any paint.
    pub fn new(id: LayerId, name: impl Into<String>) -> Self {
        Self {
            id,
            name: name.into(),
            visible: true,
            opacity: 1.0,
            blend: BlendMode::Normal,
            clip: false,
            lock_alpha: false,
            kind: LayerKind::Paint,
            parent: None,
            mask: None,
            text: None,
        }
    }

    pub fn is_folder(&self) -> bool {
        matches!(self.kind, LayerKind::Folder { .. })
    }

    /// Whether the panel shows what is in it.
    pub fn is_open(&self) -> bool {
        matches!(self.kind, LayerKind::Folder { open: true, .. })
    }

    /// Of a mask that is in use.
    pub fn active_mask(&self) -> Option<LayerId> {
        self.mask.filter(|mask| mask.on).map(|mask| mask.id)
    }

    /// Whether both look the same. Opening a folder changes nothing.
    fn same_content(&self, other: &Self) -> bool {
        let mut own = self.clone();
        if let (LayerKind::Folder { open, .. }, LayerKind::Folder { open: wanted, .. }) =
            (&mut own.kind, other.kind)
        {
            *open = wanted;
        }
        own == *other
    }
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
///
/// A folder comes right after everything that is in it. So the list alone says what is drawn in
/// which order, and layers that belong together are never apart.
#[derive(Clone, Debug, PartialEq)]
pub struct LayerStack {
    pub background: Background,
    layers: Vec<Layer>,
    active: LayerId,
    /// The mask of the active layer is painted on, if it has one.
    on_mask: bool,
    next_id: u32,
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
            on_mask: false,
            next_id: 1,
        };
        stack.add();
        stack
    }
}

impl LayerStack {
    /// More than this helps nobody and would only strain memory. Folders count as well.
    pub const MAX_LAYERS: usize = 128;
    /// Nobody gets there by painting, and it leaves plenty to go on with.
    const MAX_ID: u32 = u32::MAX / 2;

    /// Rebuild a stack from a file. `None` if the layers do not form a valid one.
    pub fn from_parts(background: Background, layers: Vec<Layer>, active: LayerId) -> Option<Self> {
        let known = layers.iter().any(|l| l.id == active);
        let valid = (1..=Self::MAX_LAYERS).contains(&layers.len())
            && known
            && tree::is_sound(&layers)
            && layers.iter().all(|l| (0.0..=1.0).contains(&l.opacity));
        let highest = tree::ids(&layers).map(|id| id.0).max()?;
        let next_id = highest.checked_add(1).filter(|_| highest < Self::MAX_ID)?;
        valid.then_some(Self {
            background,
            layers,
            active,
            on_mask: false,
            next_id,
        })
    }

    pub fn layers(&self) -> &[Layer] {
        &self.layers
    }

    /// Whether both look the same, whichever layer is active.
    pub fn same_content(&self, other: &Self) -> bool {
        let mut pairs = self.layers.iter().zip(&other.layers);
        self.background == other.background
            && self.layers.len() == other.layers.len()
            && pairs.all(|(a, b)| a.same_content(b))
    }

    /// Whether a layer can be merged into the one below without changing how others look, or a
    /// folder into a single layer.
    pub fn can_merge_down(&self, id: LayerId) -> bool {
        let Some(index) = self.index_of(id) else {
            return false;
        };
        let upper = &self.layers[index];
        if upper.is_folder() {
            // Hidden, nobody could see what becomes of it.
            return self.is_shown(id) && upper.opacity > 0.0;
        }
        let Some(below) = self.sibling_below(index) else {
            return false;
        };
        let lower = &self.layers[below];
        // Layers clipped to the upper one would suddenly show wherever the lower one has paint.
        let is_base = self.has_clipped(index);
        let fits = upper.clip || !(is_base || self.is_clipped(below));
        !lower.is_folder() && lower.visible && upper.visible && fits
    }

    /// Whether a layer is clipped to another one. The lowest one never is, whatever it says.
    pub fn is_clipped(&self, index: usize) -> bool {
        self.layers[index].clip && self.sibling_below(index).is_some()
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
            (self.active, self.on_mask) = (id, false);
        }
        exists
    }

    /// Add an empty layer above the active one, or in the active folder, and make it active.
    /// `None` if there are too many. Between a layer and those clipped to it, it is clipped as
    /// well, so that they still show.
    pub fn add(&mut self) -> Option<LayerId> {
        let mut layer = Layer::new(LayerId(self.next_id), format!("Layer {}", self.next_id));
        let Some(index) = self.index_of(self.active) else {
            return self.insert(0, layer);
        };
        let active = &mut self.layers[index];
        if active.is_folder() {
            layer.parent = Some(active.id);
            let id = self.insert(index, layer)?;
            // It should be seen where it went.
            self.reveal(id);
            return Some(id);
        }
        layer.parent = active.parent;
        layer.clip = self.has_clipped(index);
        self.insert(index + 1, layer)
    }

    fn insert(&mut self, index: usize, layer: Layer) -> Option<LayerId> {
        if self.layers.len() >= Self::MAX_LAYERS {
            return None;
        }
        self.next_id += 1;
        (self.active, self.on_mask) = (layer.id, false);
        self.layers.insert(index, layer);
        Some(self.active)
    }

    /// With everything in it, if it is a folder. There has to be something left.
    pub fn remove(&mut self, id: LayerId) -> bool {
        let Some(index) = self.index_of(id) else {
            return false;
        };
        let range = self.range(index);
        if range.len() == self.layers.len() {
            return false;
        }
        if range.contains(&self.index_of(self.active).expect("it exists")) {
            let next = self.sibling_below(index).or(self.sibling_above(index));
            let next = next.map(|i| self.layers[i].id);
            let next = next.or(self.layers[index].parent);
            self.select(next.expect("this is not all there is"));
        }
        self.layers.drain(range);
        true
    }

    /// Take over the settings of a layer, but neither its place nor what it is made of.
    pub fn update(&mut self, new: Layer) {
        let Some(old) = self.get_mut(new.id) else {
            return;
        };
        let kind = match (old.kind, new.kind) {
            (LayerKind::Folder { open, .. }, LayerKind::Folder { through, .. }) => {
                LayerKind::Folder { open, through }
            }
            (kind, _) => kind,
        };
        let mask = old.mask.map(|mask| Mask {
            on: new.mask.map_or(mask.on, |new| new.on),
            ..mask
        });
        *old = Layer {
            kind,
            mask,
            parent: old.parent,
            text: old.text.take(),
            ..new
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(stack: &LayerStack) -> Vec<u32> {
        stack.layers().iter().map(|l| l.id.0).collect()
    }

    fn spot(parent: Option<u32>, at: usize) -> Spot {
        Spot {
            parent: parent.map(LayerId),
            at,
        }
    }

    /// Without folders, by index.
    fn group(index: usize, clipped: &[usize]) -> LayerNode {
        let node = |index, clipped| LayerNode {
            index,
            through: false,
            children: Vec::new(),
            clipped,
        };
        let clipped = clipped.iter().map(|&i| node(i, Vec::new()));
        node(index, clipped.collect())
    }

    #[test]
    fn add_remove_and_move() {
        let mut s = LayerStack::default();
        let two = s.add().unwrap();
        let three = s.add().unwrap();
        s.select(two);
        let four = s.add().unwrap();
        assert_eq!(names(&s), [1, 2, 4, 3]);
        assert!(s.move_to(four, spot(None, 4)));
        assert_eq!(names(&s), [1, 2, 3, 4]);
        assert!(!s.move_to(four, spot(None, 3)) && !s.move_to(four, spot(None, 5)));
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
        let all = [group(0, &[]), group(1, &[2, 3]), group(4, &[5])];
        assert_eq!(s.visible_nodes(None), all);
        s.layers[3].visible = false;
        assert_eq!(s.visible_nodes(None)[1], group(1, &[2]));
        s.layers[1].visible = false;
        assert_eq!(s.visible_nodes(None), [group(0, &[]), group(4, &[5])]);
    }

    #[test]
    fn adding_a_layer_keeps_clipped_ones_visible() {
        let mut s = LayerStack::default();
        s.add();
        s.layers[1].clip = true;
        s.select(LayerId(1));
        s.add();
        assert_eq!(names(&s), [1, 3, 2]);
        assert_eq!(s.visible_nodes(None), [group(0, &[1, 2])]);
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

    /// From the top: 7, folder 6 with 5 and folder 4 with 3 and 2, and 1.
    fn nested() -> LayerStack {
        let layers = [(1, 0), (2, 4), (3, 4), (4, 6), (5, 6), (6, 0), (7, 0)];
        let layers = layers.map(|(id, folder)| {
            let name = if id == 6 { "Folder 2" } else { "" };
            let mut layer = Layer::new(LayerId(id), name);
            layer.parent = (folder > 0).then_some(LayerId(folder));
            if id == 4 || id == 6 {
                layer.kind = LayerKind::Folder {
                    open: true,
                    through: true,
                };
            }
            layer
        });
        let background = LayerStack::default().background;
        LayerStack::from_parts(background, layers.into(), LayerId(6)).unwrap()
    }

    #[test]
    fn folders_hold_layers() {
        let s = nested();
        let index = |id| s.index_of(LayerId(id)).unwrap();
        assert_eq!(s.range(index(6)), 1..6);
        assert_eq!(s.range(index(4)), 1..4);
        assert_eq!(s.children(None), [0, 5, 6]);
        assert_eq!(s.children(Some(LayerId(6))), [3, 4]);
        assert_eq!(s.children(Some(LayerId(4))), [1, 2]);
        assert_eq!(s.sibling_below(index(6)), Some(0));
        assert_eq!(s.sibling_below(index(2)), None);
        assert_eq!(s.sibling_above(index(1)), Some(5));
        assert_eq!(s.sibling_above(index(3)), None);
        assert_eq!(s.ancestors(LayerId(2)).count(), 2);
        assert_eq!(s.tile_owners(), [1, 2, 3, 5, 7].map(LayerId));
        let depths = s.rows().into_iter().map(|(_, depth)| depth);
        assert_eq!(depths.collect::<Vec<_>>(), [0, 0, 1, 1, 2, 2, 0]);
        let built = LayerStack::from_parts(s.background, s.layers.clone(), LayerId(7));
        assert!(built.unwrap().same_content(&s));
    }

    #[test]
    fn closed_folders_hide_their_rows_only() {
        let mut s = nested();
        let before = s.clone();
        s.open_folder(LayerId(4), false);
        assert_eq!(s.rows().len(), 5);
        s.open_folder(LayerId(6), false);
        assert_eq!(s.rows(), [(6, 0), (5, 0), (0, 0)]);
        assert!(s.same_content(&before), "it looks the same");
        // Nothing comes to be where it cannot be seen.
        s.select(LayerId(4));
        s.add();
        assert_eq!(s.rows().len(), 8);
        assert!(s.is_shown(LayerId(2)));
        s.get_mut(LayerId(6)).unwrap().visible = false;
        assert!(!s.is_shown(LayerId(2)));
        assert!(s.get(LayerId(2)).unwrap().visible);
    }

    #[test]
    fn steps_go_into_folders_and_out_of_them() {
        let mut s = nested();
        let step = |s: &mut LayerStack, id, up| {
            let spot = s.next_spot(LayerId(id), up)?;
            assert!(s.move_to(LayerId(id), spot));
            Some(s.get(LayerId(id)).unwrap().parent.map(|p| p.0))
        };
        let up: Vec<_> = std::iter::from_fn(|| step(&mut s, 1, true)).collect();
        assert_eq!(
            up,
            [6, 4, 4, 4, 6, 6, 0, 0].map(|p| (p > 0).then_some(p)),
            "past everything"
        );
        let down: Vec<_> = std::iter::from_fn(|| step(&mut s, 1, false)).collect();
        assert_eq!(down, [0, 6, 6, 4, 4, 4, 6, 0].map(|p| (p > 0).then_some(p)));
        assert_eq!(s, nested());
        // One that is closed is passed.
        s.open_folder(LayerId(6), false);
        assert_eq!(step(&mut s, 1, true), Some(None));
        assert_eq!(names(&s), [2, 3, 4, 5, 6, 1, 7]);
    }

    #[test]
    fn folders_move_as_a_whole_but_never_into_themselves() {
        let mut s = nested();
        assert!(s.move_to(LayerId(4), spot(None, 0)));
        assert_eq!(names(&s), [2, 3, 4, 1, 5, 6, 7]);
        for at in 0..=7 {
            for parent in [Some(2), Some(4), Some(99)] {
                assert!(!s.move_to(LayerId(4), spot(parent, at)), "{parent:?} {at}");
            }
        }
        // Not next to anything in that folder.
        assert!(!s.move_to(LayerId(1), spot(Some(6), 7)));
        assert!(!s.move_to(LayerId(1), spot(None, 1)));
        assert!(!s.move_to(LayerId(1), spot(None, 8)));
    }

    #[test]
    fn folders_cannot_be_nested_forever() {
        let mut s = LayerStack::default();
        let mut depth = 0;
        while s.add_folder().is_some() {
            // The next one goes in here.
            s.add();
            depth += 1;
        }
        assert_eq!(depth, LayerStack::MAX_DEPTH);
        assert!(s.add().is_some());
    }

    #[test]
    fn folders_are_copied_and_removed_with_everything_in_them() {
        let mut s = nested();
        s.add_mask(LayerId(3)).unwrap();
        s.add_mask(LayerId(6)).unwrap();
        let pairs = s.duplicate(LayerId(6)).unwrap();
        assert_eq!(pairs.len(), 7);
        assert_eq!(s.layers().len(), 12);
        assert_eq!(s.active().name, "Folder 2 copy");
        assert_eq!(s.range(s.index_of(s.active().id).unwrap()), 6..11);
        assert!(is_sound(&s));
        for (old, new) in &pairs {
            assert_eq!(s.owns_tiles(*old), s.owns_tiles(*new));
        }
        let copy = s.active().id;
        assert!(s.remove(copy));
        assert_eq!(names(&s), [1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(s.active().id, LayerId(6));
        assert!(s.remove(LayerId(6)));
        assert_eq!(names(&s), [1, 7]);
        // The last one in a folder leaves the folder.
        let mut s = nested();
        s.select(LayerId(2));
        assert!(s.remove(LayerId(2)) && s.active().id == LayerId(3));
        assert!(s.remove(LayerId(3)) && s.active().id == LayerId(4));
        // What is removed may have been in use without being chosen.
        s.select(LayerId(5));
        assert!(s.remove(LayerId(6)) && s.active().id == LayerId(1));
        assert!(s.remove(LayerId(1)) && !s.remove(LayerId(7)));
    }

    #[test]
    fn too_many_layers_are_not_copied() {
        let mut s = nested();
        s.select(LayerId(7));
        while s.layers().len() < LayerStack::MAX_LAYERS - 4 {
            s.add();
        }
        let before = s.clone();
        assert_eq!(s.duplicate(LayerId(6)), None);
        assert_eq!(s, before);
        assert!(s.duplicate(LayerId(4)).is_some());
    }

    fn is_sound(s: &LayerStack) -> bool {
        LayerStack::from_parts(s.background, s.layers.clone(), s.active).is_some()
    }

    #[test]
    fn masks_have_numbers_of_their_own() {
        let mut s = LayerStack::default();
        assert_eq!(s.surface(), Surface::Paint);
        let mask = s.add_mask(LayerId(1)).unwrap();
        assert_eq!(s.add_mask(LayerId(1)), None, "there is one already");
        assert_eq!((s.surface(), s.painted_id()), (Surface::Mask, Some(mask)));
        assert_eq!(s.tile_owners(), [LayerId(1), mask]);
        s.select(LayerId(1));
        assert_eq!(s.painted_id(), Some(LayerId(1)));
        assert_ne!(s.add(), Some(mask));
        assert!(!s.select_mask(s.active().id), "it has none");
        assert!(s.select_mask(LayerId(1)));
        assert_eq!(s.remove_mask(LayerId(1)), Some(mask));
        assert_eq!(s.surface(), Surface::Paint);
        let folder = s.add_folder().unwrap();
        assert_eq!((s.surface(), s.painted_id()), (Surface::Folder, None));
        s.add_mask(folder).unwrap();
        assert_eq!(s.surface(), Surface::Mask);
    }

    #[test]
    fn settings_do_not_move_layers() {
        let mut s = nested();
        let mask = s.add_mask(LayerId(5)).unwrap();
        let mut new = s.get(LayerId(5)).unwrap().clone();
        (new.parent, new.kind, new.opacity) = (None, nested().layers[3].kind, 0.5);
        new.mask = Some(Mask {
            id: LayerId(1),
            on: false,
        });
        s.update(new);
        let layer = s.get(LayerId(5)).unwrap();
        assert_eq!((layer.parent, layer.opacity), (Some(LayerId(6)), 0.5));
        assert_eq!(layer.kind, LayerKind::Paint);
        assert_eq!(
            layer.mask,
            Some(Mask {
                id: mask,
                on: false
            })
        );
        assert!(is_sound(&s));
    }

    #[test]
    fn folders_that_do_not_fit_together_are_refused() {
        let good = nested();
        let build = |change: &dyn Fn(&mut Vec<Layer>)| {
            let mut layers = good.layers.clone();
            change(&mut layers);
            LayerStack::from_parts(good.background, layers, LayerId(7))
        };
        assert!(build(&|_| ()).is_some());
        let inside = |id| Some(LayerId(id));
        // Not next to the others, not a folder, unknown, itself, and each other.
        assert_eq!(build(&|l| l[2].parent = inside(6)), None);
        assert_eq!(build(&|l| l[6].parent = inside(6)), None);
        assert_eq!(build(&|l| l[2].parent = None), None);
        assert_eq!(build(&|l| l[0].parent = inside(7)), None);
        assert_eq!(build(&|l| l[0].parent = inside(99)), None);
        assert_eq!(build(&|l| l[3].parent = inside(4)), None);
        assert_eq!(build(&|l| l[5].parent = inside(4)), None);
        assert_eq!(build(&|l| l[5].kind = LayerKind::Paint), None);
        assert_eq!(build(&|l| l.swap(4, 5)), None);
        let mask = |id| {
            Some(Mask {
                id: LayerId(id),
                on: true,
            })
        };
        assert!(build(&|l| l[1].mask = mask(50)).is_some());
        assert_eq!(build(&|l| l[1].mask = mask(3)), None, "a number twice");
        assert_eq!(
            build(&|l| (l[1].mask, l[2].mask) = (mask(50), mask(50))),
            None
        );
        // Deeper than can be drawn.
        let mut layers = vec![Layer::new(LayerId(1), "")];
        for i in 2..=LayerStack::MAX_DEPTH as u32 + 2 {
            layers.last_mut().unwrap().parent = inside(i);
            let mut folder = Layer::new(LayerId(i), "");
            folder.kind = good.layers[3].kind;
            layers.push(folder);
        }
        let build = |layers| LayerStack::from_parts(good.background, layers, LayerId(1));
        assert_eq!(build(layers.clone()), None);
        layers.pop();
        layers.last_mut().unwrap().parent = None;
        assert!(build(layers).is_some());
    }

    #[test]
    fn hidden_and_clipped_folders() {
        let mut s = nested();
        let nodes = s.visible_nodes(None);
        assert_eq!(nodes.len(), 3);
        assert!(nodes[1].through && nodes[1].index == 5);
        assert_eq!(nodes[1].children.len(), 2);
        assert_eq!(nodes[1].children[0].children.len(), 2);
        // A folder is a picture by itself where that is what clipping needs.
        s.layers[6].clip = true;
        let nodes = s.visible_nodes(None);
        assert!(!nodes[1].through && nodes[1].clipped.len() == 1);
        s.layers[6].clip = false;
        s.layers[5].clip = true;
        assert!(!s.visible_nodes(None)[0].clipped[0].through);
        // At the bottom of a folder, there is nothing to be clipped to.
        s.layers[1].clip = true;
        assert!(!s.is_clipped(1));
        s.layers[5].visible = false;
        assert_eq!(s.visible_nodes(None).len(), 2);
    }

    #[test]
    fn merging_stays_in_the_folder() {
        let mut s = nested();
        let can_merge = |s: &LayerStack, id| s.can_merge_down(LayerId(id));
        // The lowest ones have nothing below, and folders are merged by themselves first.
        assert_eq!(
            [1, 2, 3, 4, 5, 6, 7].map(|id| can_merge(&s, id)),
            [false, false, true, true, false, true, false]
        );
        s.get_mut(LayerId(6)).unwrap().visible = false;
        assert!(!can_merge(&s, 4) && !can_merge(&s, 6));
        s.flatten_folder(LayerId(4));
        assert_eq!(names(&s), [1, 4, 5, 6, 7]);
        assert!(can_merge(&s, 5) && is_sound(&s));
    }
}
