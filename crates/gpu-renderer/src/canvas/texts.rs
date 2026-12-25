//! Layers of text. The pixels come from outside, as this knows nothing about fonts. What is
//! done here is to make sure that the words of a layer always belong to its pixels: whatever
//! else changes those turns the layer into ordinary paint, and undo makes it text again.

use super::{GpuCanvas, PictureError};
use crate::GpuContext;
use crate::history::Before;
use crate::tile_pool::TileSlot;
use core_engine::{CanvasSize, LayerId, LayerStack, TextBlock, TileCoord, TileId};
use glam::{Affine2, IVec2, Vec2};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

type Replaced = Vec<(TileId, Option<TileSlot>)>;
/// Tiles as they come from outside, premultiplied.
type Pixels = [(TileCoord, Vec<u8>)];

/// A text that is being written.
pub(super) struct Texting {
    layer: LayerId,
    before: LayerStack,
    /// What the layer held before. Everything it has now is made for this.
    old: Replaced,
}

/// Texts that could be sharper than they are, after something was done to all of the canvas.
#[derive(Default)]
pub(super) struct Blurred {
    layers: Vec<LayerId>,
    /// The step that did it.
    step: Option<u64>,
}

impl GpuCanvas {
    /// Show a text on this layer, or on a new one above the active one, instead of what is
    /// there. Until [`end_text`](Self::end_text) this can be done as often as needed. `None` is
    /// no text at all. If there is no memory for it, everything stays as it is.
    pub fn set_text(
        &mut self,
        gpu: &GpuContext,
        layer: Option<LayerId>,
        name: Option<&str>,
        text: Option<Arc<TextBlock>>,
        tiles: &Pixels,
    ) -> Result<LayerId, PictureError> {
        let going_on = |t: &Texting| layer.is_none_or(|layer| layer == t.layer);
        let starts = !self.texting.as_ref().is_some_and(going_on);
        if starts {
            self.settle(gpu);
            self.end_warp();
            let before = self.layers.clone();
            let id = match layer {
                Some(id) => self.layers.select(id).then_some(id),
                None => self.layers.add(),
            };
            let layer = id.ok_or(PictureError::TooManyLayers)?;
            self.texting = Some(Texting {
                layer,
                before,
                old: Vec::new(),
            });
        }
        let id = self.texting.as_ref().expect("made above").layer;
        // Those of the text so far can be used again.
        let mut own: HashMap<_, _> = if starts {
            HashMap::new()
        } else {
            let tiles = self.layer_tiles(id).into_iter();
            tiles.map(|(tile, slot)| (tile.coord, slot)).collect()
        };
        let Some(new) = self.text_slots(gpu, tiles.len().saturating_sub(own.len())) else {
            // Its tiles have not been touched yet.
            if starts && let Some(texting) = self.texting.take() {
                self.layers = texting.before;
            }
            self.pool.ran_out = true;
            return Err(PictureError::OutOfMemory);
        };
        if starts {
            let old = self.take_layer_tiles(id);
            self.texting.as_mut().expect("made above").old = old;
        }
        let wanted: HashSet<_> = tiles.iter().map(|(coord, _)| *coord).collect();
        let mut spare = new;
        for (coord, slot) in own.extract_if(|coord, _| !wanted.contains(coord)) {
            self.tiles.set(TileId { layer: id, coord }, None);
            spare.push(slot);
        }
        for (coord, rgba) in tiles {
            let slot = own.remove(coord).or_else(|| spare.pop());
            let slot = slot.expect("there are enough of them");
            let tile = TileId {
                layer: id,
                coord: *coord,
            };
            self.pool.write(&gpu.queue, slot, rgba);
            self.tiles.set(tile, Some(slot));
            self.tiles.repainted(tile, slot);
        }
        spare.into_iter().for_each(|slot| self.pool.release(slot));
        let layer = self.layers.get_mut(id).expect("it was found above");
        layer.text = text;
        if let Some(name) = name {
            layer.name = name.into();
        }
        Ok(id)
    }

    /// Empty tiles that nobody else has, or none at all.
    fn text_slots(&mut self, gpu: &GpuContext, count: usize) -> Option<Vec<TileSlot>> {
        self.make_room(count);
        while self.pool.available() < count {
            if !self.history.evict(gpu, &mut self.pool) {
                return None;
            }
        }
        let slots = (0..count).map(|_| self.pool.alloc(&gpu.device).expect("counted above"));
        Some(slots.collect())
    }

    pub fn is_texting(&self) -> bool {
        self.texting.is_some()
    }

    /// Keep the text as it was last shown, as a single step, or go back to what was there.
    pub fn end_text(&mut self, _gpu: &GpuContext, keep: bool) {
        let Some(Texting { layer, before, old }) = self.texting.take() else {
            return;
        };
        if !keep || before.same_content(&self.layers) {
            for (_, slot) in self.take_layer_tiles(layer) {
                slot.into_iter().for_each(|slot| self.pool.release(slot));
            }
            for (tile, slot) in old {
                self.tiles.set(tile, slot);
            }
            self.layers = before;
            return;
        }
        let mut replaced = old;
        let known: HashSet<_> = replaced.iter().map(|(tile, _)| *tile).collect();
        let new = self.layer_tiles(layer).into_iter().map(|(tile, _)| tile);
        let new = new.filter(|tile| !known.contains(tile));
        replaced.extend(new.map(|tile| (tile, None)));
        self.record_as_it_is(
            replaced,
            Before {
                stack: Some(before),
                ..Default::default()
            },
        );
    }

    /// Forget the words of a layer. It looks the same.
    pub fn text_to_paint(&mut self, gpu: &GpuContext, id: LayerId) -> bool {
        self.settle(gpu);
        let before = self.layers.clone();
        let text = self.layers.get_mut(id).and_then(|layer| layer.text.take());
        if text.is_some() {
            let stack = Some(before);
            self.record_as_it_is(
                Vec::new(),
                Before {
                    stack,
                    ..Default::default()
                },
            );
        }
        text.is_some()
    }

    /// The uppermost text that can be seen at a place.
    pub fn text_at(&self, at: Vec2) -> Option<LayerId> {
        let layers = self.layers.layers().iter().rev();
        let mut texts = layers.filter(|layer| self.layers.is_shown(layer.id));
        let found = texts.find(|layer| layer.text.as_ref().is_some_and(|text| text.contains(at)));
        found.map(|layer| layer.id)
    }

    /// Whether a text became paint since the last call, because something was done to it.
    pub fn take_text_lost(&mut self) -> bool {
        std::mem::take(&mut self.text_lost)
    }

    fn has_texts(&self) -> bool {
        self.layers
            .layers()
            .iter()
            .any(|layer| layer.text.is_some())
    }

    /// The layers as they are, for undo, if any of them can be about to lose its words.
    pub(super) fn texts_before(&self) -> Option<LayerStack> {
        self.has_texts().then(|| self.layers.clone())
    }

    /// Before a step is recorded that replaced these tiles: layers whose paint is another one
    /// now have no words any more, unless all of it only went somewhere else.
    pub(super) fn part_from_texts(
        &mut self,
        replaced: &[(TileId, Option<TileSlot>)],
        before: &mut Before,
        change: Option<Affine2>,
    ) {
        let touched: HashSet<_> = replaced.iter().map(|(tile, _)| tile.layer).collect();
        let is_touched = |id: LayerId, layers: &LayerStack| {
            touched.contains(&id) && layers.get(id).is_some_and(|l| l.text.is_some())
        };
        let ids: Vec<_> = self.layers.layers().iter().map(|l| l.id).collect();
        let ids = ids.into_iter().filter(|id| is_touched(*id, &self.layers));
        let ids: Vec<_> = ids.collect();
        if ids.is_empty() {
            return;
        }
        before.stack.get_or_insert_with(|| self.layers.clone());
        self.move_texts(&ids, change);
    }

    /// Texts on these layers went somewhere else together with their paint.
    fn move_texts(&mut self, ids: &[LayerId], change: Option<Affine2>) {
        let size = self.size;
        self.blurred = Blurred::default();
        for id in ids {
            let Some(layer) = self.layers.get_mut(*id) else {
                continue;
            };
            let Some(text) = layer.text.take() else {
                continue;
            };
            let new = change.and_then(|change| text.moved(change));
            if let (Some(new), Some(change)) = (&new, change)
                && !(is_exact(change) && is_within(&text, size))
                && new.has_room()
            {
                self.blurred.layers.push(*id);
            }
            self.text_lost |= new.is_none();
            layer.text = new.map(Arc::new);
        }
    }

    /// The same for all of them, once the whole canvas is another one. `before` is how large it
    /// was.
    pub(super) fn move_all_texts(&mut self, before: CanvasSize, change: Affine2) {
        let ids: Vec<_> = self.layers.layers().iter().map(|l| l.id).collect();
        let now = std::mem::replace(&mut self.size, before);
        self.move_texts(&ids, Some(change));
        self.size = now;
    }

    /// What was just done can only be told apart from later steps once it is recorded.
    pub(super) fn remember_blurred(&mut self) {
        self.blurred.step = self.history.last();
    }

    /// Texts that should be drawn anew because they were scaled or turned, or because parts of
    /// them were outside of the canvas. Until that is done, they look nearly the same.
    pub fn take_blurred_texts(&mut self) -> Vec<(LayerId, Arc<TextBlock>)> {
        let layers = std::mem::take(&mut self.blurred.layers).into_iter();
        let text = |id| Some((id, self.layers.get(id)?.text.clone()?));
        layers.filter_map(text).collect()
    }

    /// Whether something is going on that ends with a step or with nothing.
    pub fn is_busy(&self) -> bool {
        self.stroke.is_active()
            || self.smear.is_active()
            || self.warp.is_active()
            || self.is_moving()
            || self.is_adjusting()
            || self.is_filling()
            || self.is_texting()
    }

    /// The pixels for one of those, as part of the step that made it necessary, even if others
    /// followed. Returns false, with nothing changed, if something is going on or was done to
    /// the text in the meantime.
    pub fn redraw_text(
        &mut self,
        gpu: &GpuContext,
        id: LayerId,
        text: &Arc<TextBlock>,
        tiles: &Pixels,
    ) -> bool {
        let Some(step) = self.blurred.step else {
            return false;
        };
        let same = |layer: &core_engine::Layer| layer.text.as_ref() == Some(text);
        if self.is_busy()
            || !self.history.is_latest_for(step, id)
            || !self.layers.get(id).is_some_and(same)
        {
            return false;
        }
        self.end_warp();
        let Some(slots) = self.text_slots(gpu, tiles.len()) else {
            return false;
        };
        // It could have been forgotten to make room.
        if !self.history.is_latest_for(step, id) {
            slots.into_iter().for_each(|slot| self.pool.release(slot));
            return false;
        }
        let mut replaced = self.take_layer_tiles(id);
        let new = tiles.iter().zip(slots).map(|((coord, rgba), slot)| {
            self.pool.write(&gpu.queue, slot, rgba);
            (*coord, slot)
        });
        let new = new.collect();
        self.put_tiles(id, new, &mut replaced);
        self.history.amend(step, replaced, &mut self.pool);
        self.revision += 1;
        true
    }
}

/// Whether pixels are the same ones after this, only elsewhere.
fn is_exact(change: Affine2) -> bool {
    let sides = change.matrix2.to_cols_array();
    let offset = change.translation;
    let straight = sides[1] == 0.0 && sides[2] == 0.0;
    straight && sides[0].abs() == 1.0 && sides[3].abs() == 1.0 && offset == offset.round()
}

/// Whether nothing of a text is outside of the canvas.
fn is_within(text: &TextBlock, size: CanvasSize) -> bool {
    let [lo, hi] = text.frame();
    let size = IVec2::new(size.width as i32, size.height as i32).as_vec2();
    let place = text.place();
    let corners = [lo, Vec2::new(hi.x, lo.y), hi, Vec2::new(lo.x, hi.y)];
    corners.iter().all(|p| {
        let p = place.transform_point2(*p);
        p.cmpge(Vec2::ZERO).all() && p.cmple(size).all()
    })
}
