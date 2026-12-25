//! All that changes a canvas, in any order.

use brush_engine::{
    Brush, Dab, Effects, Paint, Second, Smear, SmearKind, Stroke, StrokePoint, Warp, WarpKind,
};
use core_engine::{
    Adjustment, CanvasSize, Change, Distortion, Gradient, GradientKind, GradientStop, LayerId,
    LayerKind, LayerNode, LayerStack, Selection, Spot, TextBlock, TileCoord, TileId, ViewTransform,
};
use glam::{Affine2, Vec2, ivec2, vec2};
use gpu_renderer::{GpuContext, LoadedPicture, Renderer, Snapshot, TileBudget, wgpu};
use std::sync::Arc;

/// Not a whole number of tiles, on purpose.
const SIZE: CanvasSize = CanvasSize {
    width: 600,
    height: 300,
};
const RED: Paint = Paint {
    color: [1.0, 0.0, 0.0],
    opacity: 1.0,
    erase: false,
    tip: None,
    grain: None,
    sheet: None,
    effects: Effects::NONE,
};

fn renderer(gpu_tiles: u32, undo_gpu_tiles: usize) -> Renderer {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let gpu = GpuContext::new(instance, None).expect("these tests need a GPU adapter");
    let budget = TileBudget {
        gpu_tiles,
        undo_gpu_tiles,
        undo_ram_bytes: 512 << 20,
    };
    Renderer::new(gpu, SIZE, budget)
}

/// Different everywhere, with partly covered pixels.
fn pattern(x: i32, y: i32) -> [u8; 4] {
    let a = if x / 40 % 3 == 0 { 100 } else { 255 };
    let c = |v: i32| (v % 256 * a / 255) as u8;
    [c(x), c(y * 2), c(x / 3 + y), a as u8]
}

/// Whole tiles are filled, so there is something beyond the edge as well.
fn put(r: &mut Renderer, layer: LayerId) {
    for coord in r.canvas.size().tiles() {
        let [left, top] = coord.origin().map(|v| v as i32);
        let pixels: Vec<u8> = (0..256 * 256)
            .flat_map(|i| pattern(left + i % 256, top + i / 256))
            .collect();
        let id = TileId { layer, coord };
        r.canvas.write_tile(&r.gpu, id, &pixels).unwrap();
    }
}

fn noise(r: &Renderer) -> LoadedPicture {
    let pixels: Vec<u8> = (0..300 * 200)
        .flat_map(|i| pattern(i % 300 * 3, i / 300 * 5))
        .collect();
    LoadedPicture::new(&r.gpu, 300, 200, &pixels).unwrap()
}

fn active(r: &Renderer) -> LayerId {
    r.canvas.layers().active().id
}

fn dabs(from: Vec2, to: Vec2, count: usize) -> Vec<Dab> {
    let shift = (to - from) / count as f32;
    let dab = |i| Dab {
        pos: from + shift * i as f32,
        shift,
        flow: 0.7,
        radii: Vec2::splat(30.0),
        ..Dab::default()
    };
    (0..count).map(dab).collect()
}

/// The same with a real brush, which does more than leaving dabs.
fn strokes(brush: Brush, from: Vec2, to: Vec2) -> Vec<Dab> {
    let (mut stroke, mut dabs) = (Stroke::new(brush, 1), Vec::new());
    for i in 0..=5 {
        let point = StrokePoint {
            pos: from.lerp(to, i as f32 / 5.0),
            pressure: 1.0,
            tilt: 0.0,
            azimuth: 0.0,
            time: i as f64 * 0.01,
            speed: 0.0,
        };
        stroke.push(point, &mut dabs);
    }
    stroke.finish(&mut dabs);
    dabs
}

/// Everything that undo has to bring back.
#[derive(Clone, PartialEq)]
struct Whole {
    size: CanvasSize,
    selection: Option<Selection>,
    /// Pixels of all layers and masks on the canvas, premultiplied and row by row.
    layers: Vec<(LayerId, Vec<[u8; 4]>)>,
    stack: LayerStack,
}

impl Whole {
    /// What is different, if anything is. Which layer is active is not part of a step.
    fn unlike(&self, other: &Self) -> Option<String> {
        if self.size != other.size {
            return Some(format!("size {:?}, not {:?}", self.size, other.size));
        }
        if self.selection != other.selection {
            return Some("selection".into());
        }
        if !self.stack.same_content(&other.stack) {
            return Some("layers".into());
        }
        for ((id, a), (_, b)) in self.layers.iter().zip(&other.layers) {
            if let Some(i) = a.iter().zip(b).position(|(a, b)| a != b) {
                let (x, y) = (i as u32 % self.size.width, i as u32 / self.size.width);
                return Some(format!("{id:?} at {x} {y}: {:?}, not {:?}", a[i], b[i]));
            }
        }
        None
    }

    /// All layers on white paper, as blend modes are never used.
    fn flat(&self) -> Vec<[f32; 4]> {
        let mut out = vec![[255.0; 4]; (self.size.width * self.size.height) as usize];
        self.draw(&self.stack.visible_nodes(None), &mut out);
        out
    }

    fn draw(&self, nodes: &[LayerNode], out: &mut [[f32; 4]]) {
        let pixels = |id| {
            let found = self.layers.iter().find(|(layer, _)| *layer == id);
            &found.expect("all of them are there").1
        };
        for node in nodes {
            let layer = &self.stack.layers()[node.index];
            let mut inside = vec![[0.0; 4]; out.len()];
            if layer.is_folder() {
                self.draw(&node.children, &mut inside);
            } else {
                for (inside, p) in inside.iter_mut().zip(pixels(layer.id)) {
                    *inside = p.map(f32::from);
                }
            }
            if !node.clipped.is_empty() {
                // As if it was opaque, and then only as much of it as there was.
                let alpha: Vec<_> = inside.iter().map(|p| p[3] / 255.0).collect();
                for p in &mut inside {
                    let a = (p[3] / 255.0).max(1e-6);
                    *p = p.map(|v| v / a);
                }
                self.draw(&node.clipped, &mut inside);
                for (p, a) in inside.iter_mut().zip(alpha) {
                    *p = p.map(|v| v * a);
                }
            }
            let mask = layer.active_mask().map(pixels);
            for (i, out) in out.iter_mut().enumerate() {
                let shown = mask.map_or(1.0, |mask| 1.0 - mask[i][3] as f32 / 255.0);
                let share = layer.opacity * shown;
                let p = inside[i];
                let clear = 1.0 - p[3] / 255.0 * share;
                for (out, p) in out.iter_mut().zip(p) {
                    *out = *out * clear + p * share;
                }
            }
        }
    }
}

fn read(
    r: &mut Renderer,
    mut snapshot: Snapshot,
    size: CanvasSize,
) -> Vec<(LayerId, Vec<[u8; 4]>)> {
    let empty = vec![[0; 4]; (size.width * size.height) as usize];
    let owners = snapshot.layers.tile_owners().into_iter();
    let mut out: Vec<_> = owners.map(|id| (id, empty.clone())).collect();
    while snapshot.tiles_left() > 0 {
        for (id, pixels) in r.canvas.read_snapshot(&r.gpu, &mut snapshot, true) {
            let [left, top] = id.coord.origin();
            assert!(left < size.width && top < size.height, "{id:?} is outside");
            let Some((_, out)) = out.iter_mut().find(|(layer, _)| *layer == id.layer) else {
                panic!("{id:?} has no layer");
            };
            for (i, pixel) in pixels.as_chunks::<4>().0.iter().enumerate() {
                let (x, y) = (left + i as u32 % 256, top + i as u32 / 256);
                if x < size.width && y < size.height {
                    out[(y * size.width + x) as usize] = *pixel;
                }
            }
        }
    }
    r.canvas.drop_snapshot(snapshot);
    out
}

fn whole(r: &mut Renderer) -> Whole {
    let snapshot = r.canvas.snapshot(&r.gpu);
    let size = r.canvas.size();
    let whole = Whole {
        size,
        selection: r.canvas.selection().map(|s| (**s).clone()),
        layers: read(r, snapshot, size),
        stack: r.canvas.layers().clone(),
    };
    assert!(whole.selection.as_ref().is_none_or(|s| s.size() == size));
    whole
}

/// The screen and the pictures of the layers show what is there.
fn expect_shown(r: &mut Renderer, whole: &Whole, what: &str) {
    let CanvasSize { width, height } = whole.size;
    r.canvas.take_ran_out();
    let seen = r.picture((width, height), true).wait(&r.gpu);
    if !r.canvas.take_ran_out() {
        let wanted = whole.flat();
        let off =
            |(a, b): (&[u8], &[f32; 4])| a.iter().zip(b).any(|(a, b)| (*a as f32 - b).abs() > 2.6);
        let wrong = seen
            .chunks(4)
            .zip(&wanted)
            .enumerate()
            .position(|(i, both)| {
                let (x, y) = (i as u32 % width, i as u32 / width);
                // The edge of the canvas is a little soft.
                let inside = x > 0 && y > 0 && x + 1 < width && y + 1 < height;
                inside && off(both)
            });
        if let Some(i) = wrong {
            let (x, y) = (i as u32 % width, i as u32 / width);
            let seen = &seen[i * 4..][..4];
            panic!("{what}: {x} {y} shows {seen:?}, not {:?}", wanted[i]);
        }
    }
    let ids: Vec<_> = whole.layers.iter().map(|(id, _)| *id).collect();
    while r.update_previews((width, height), &ids).more {}
    for (id, wanted) in &whole.layers {
        let Some((_, pixels)) = r.preview_pixels(*id) else {
            assert!(
                wanted.iter().all(|p| *p == [0; 4]),
                "{what}: no preview of {id:?}"
            );
            continue;
        };
        let off = |(a, b): (&[u8], &[u8; 4])| a.iter().zip(b).any(|(a, b)| a.abs_diff(*b) > 1);
        let wrong = pixels.chunks(4).zip(wanted).position(off);
        assert_eq!(wrong, None, "{what}: preview of {id:?}");
    }
}

/// With texts that are being drawn anew, as that takes a while.
#[derive(Default)]
struct Random {
    seed: u64,
    waiting: Vec<(LayerId, Arc<TextBlock>)>,
    /// The step that made this necessary.
    blurred: usize,
    /// The steps that such texts became part of.
    redrawn: Vec<usize>,
}

impl Random {
    fn below(&mut self, below: i32) -> i32 {
        self.seed = (self.seed)
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((self.seed >> 33) % below as u64) as i32
    }

    fn on(&mut self, size: CanvasSize) -> Vec2 {
        let (w, h) = (size.width as i32, size.height as i32);
        vec2(self.below(w) as f32, self.below(h) as f32)
    }

    fn change(&mut self) -> Affine2 {
        let scale = Vec2::splat(0.3 + self.below(20) as f32 / 10.0);
        let angle = self.below(4) as f32 * 0.4;
        let shift = vec2(self.below(500) as f32, self.below(300) as f32) - 150.0;
        Affine2::from_scale_angle_translation(scale, angle, shift)
    }

    fn gradient(&mut self, size: CanvasSize) -> Gradient {
        let kinds = [
            GradientKind::Straight,
            GradientKind::Round,
            GradientKind::Mirrored,
            GradientKind::Around,
        ];
        let stop = |at, strength| GradientStop {
            at,
            color: [0.1, 0.8, 0.5],
            strength,
        };
        Gradient {
            kind: kinds[self.below(4) as usize],
            from: self.on(size),
            to: self.on(size),
            stops: vec![stop(0.0, 1.0), stop(1.0, self.below(2) as f32)],
            strength: 0.7,
        }
    }

    /// Moved, in perspective, or pulled like cloth.
    fn placed(&mut self) -> Change {
        let change = self.change();
        if self.below(3) == 0 {
            return change.into();
        }
        let corners = Distortion::CORNERS.map(|c| {
            let off = vec2(self.below(120) as f32, self.below(120) as f32) - 60.0;
            change.transform_point2(c * vec2(500.0, 250.0) + off)
        });
        let Some(mut distortion) = Distortion::new(corners) else {
            return change.into();
        };
        for _ in 0..self.below(3) {
            let by = vec2(self.below(300) as f32, self.below(300) as f32) - 150.0;
            distortion.pull(self.below(16) as usize, by);
        }
        Change::Distorted(distortion)
    }
}

/// Look at it from anywhere, as the app does between any two steps.
fn frame(r: &mut Renderer, random: &mut Random) {
    if random.below(3) == 0 {
        redraw_waiting(r, random);
    }
    let view = ViewTransform {
        pan: vec2(-random.below(500) as f32, -random.below(200) as f32),
        zoom: [0.4, 1.0, 1.5][random.below(3) as usize],
        rotation: 0.0,
        mirrored: false,
    };
    r.canvas.flush_move(&r.gpu);
    r.canvas.flush_stroke(&r.gpu);
    r.canvas.maintain(&r.gpu);
    r.render_to_pixels((300, 200), &view, false);
    let ids = r.canvas.layers().tile_owners();
    r.update_previews((60, 30), &ids);
}

/// Something to stand for letters: a box where the text is.
fn letters(text: &TextBlock, size: CanvasSize) -> Vec<(TileCoord, Vec<u8>)> {
    let place = text.place();
    let [lo, hi] = text.frame();
    let corners = [lo, vec2(hi.x, lo.y), hi, vec2(lo.x, hi.y)].map(|p| place.transform_point2(p));
    let lo = corners.into_iter().fold(Vec2::MAX, Vec2::min);
    let hi = corners.into_iter().fold(Vec2::MIN, Vec2::max);
    let (w, h) = (size.width as f32, size.height as f32);
    let tiles = size.tiles().filter_map(|coord| {
        let [left, top] = coord.origin().map(|v| v as f32);
        let mut any = false;
        let pixels = (0..256 * 256).flat_map(|i| {
            let p = vec2(left + (i % 256) as f32, top + (i / 256) as f32) + 0.5;
            let inside = p.cmpgt(lo).all() && p.cmplt(hi).all() && p.x < w && p.y < h;
            any |= inside;
            if inside { [0, 90, 200, 255] } else { [0; 4] }
        });
        let pixels: Vec<u8> = pixels.collect();
        any.then_some((coord, pixels))
    });
    tiles.collect()
}

/// Texts that were scaled or turned are drawn anew, as the app does. They may be ready at once,
/// or in the middle of something else.
fn redraw_texts(r: &mut Renderer, random: &mut Random) {
    random.waiting = r.canvas.take_blurred_texts();
    random.blurred = r.canvas.memory_use().undo_steps;
    if random.below(2) == 0 {
        redraw_waiting(r, random);
    }
}

fn redraw_waiting(r: &mut Renderer, random: &mut Random) {
    let size = r.canvas.size();
    for (id, text) in std::mem::take(&mut random.waiting) {
        let tiles = letters(&text, size);
        if r.canvas.redraw_text(&r.gpu, id, &text, &tiles) {
            // All since then show it as well.
            let now = r.canvas.memory_use().undo_steps;
            random.redrawn.extend(random.blurred.min(now)..=now);
        }
    }
}

/// Returns whether it worked, and says what it was. It may still be going on.
fn step(r: &mut Renderer, picture: &LoadedPicture, random: &mut Random) -> (bool, &'static str) {
    let size = r.canvas.size();
    let id = active(r);
    let new_size = |random: &mut Random| {
        CanvasSize::new(1 + random.below(800) as u32, 1 + random.below(500) as u32)
    };
    match random.below(49) {
        0 => {
            let origin = random.on(size).as_ivec2() - ivec2(150, 150);
            let size = new_size(random);
            let done = r.canvas.crop(&r.gpu, origin, size).is_ok();
            redraw_texts(r, random);
            (done, "crop")
        }
        1 => {
            let size = new_size(random);
            let done = r.canvas.resize(&r.gpu, size).is_ok();
            redraw_texts(r, random);
            (done, "resize")
        }
        2 | 3 => (r.canvas.flip(&r.gpu, random.below(2) == 0).is_ok(), "flip"),
        4 => (r.canvas.add_layer(&r.gpu).is_some(), "add"),
        5 => (r.canvas.duplicate_layer(&r.gpu, id).is_some(), "duplicate"),
        6 => (r.canvas.merge_down(&r.gpu, id).is_ok(), "merge"),
        7 => (r.canvas.remove_layer(&r.gpu, id), "remove"),
        8 => {
            let from = random.on(size);
            let some = Selection::rectangle(size, from, from + 230.0);
            r.canvas.select(&r.gpu, some);
            (true, "select")
        }
        9 => {
            r.canvas.select(&r.gpu, None);
            (true, "deselect")
        }
        10 => {
            let all = Selection::all(size);
            (r.canvas.fill(&r.gpu, &RED, all).is_ok(), "fill")
        }
        11 => {
            let layers = r.canvas.layers().layers();
            let id = layers[random.below(layers.len() as i32) as usize].id;
            (r.canvas.select_layer(&r.gpu, id), "choose")
        }
        12 => {
            let opacity = random.below(11) as f32 / 10.0;
            r.canvas.edit_layers(&r.gpu, |layers| {
                layers.get_mut(id).unwrap().opacity = opacity;
            });
            r.canvas.commit_edit();
            (true, "opacity")
        }
        13 => {
            let cut = random.below(2) == 0;
            (r.canvas.copy_selected(&r.gpu, cut).is_ok(), "copy")
        }
        14..=16 => {
            let change = random.change();
            let added = r.canvas.begin_picture(&r.gpu, picture, "Photo", change);
            for _ in 0..random.below(3) {
                r.canvas.set_move(random.placed());
                frame(r, random);
            }
            if added.is_ok() && random.below(4) == 0 {
                r.canvas.end_move(&r.gpu, false);
            }
            (true, "picture")
        }
        17 | 18 => {
            let lifted = r.canvas.begin_move(&r.gpu);
            for _ in 0..random.below(3) {
                r.canvas.set_move(random.placed());
                frame(r, random);
            }
            if lifted.is_ok() && random.below(4) == 0 {
                r.canvas.end_move(&r.gpu, false);
            } else if random.below(2) == 0 {
                r.canvas.end_move(&r.gpu, true);
                redraw_texts(r, random);
            }
            (true, "move")
        }
        19 | 20 => {
            let ready = r.canvas.begin_adjust(&r.gpu);
            for _ in 0..random.below(4) {
                let adjustment = Adjustment {
                    hue: random.below(100) as f32,
                    invert: random.below(2) == 0,
                    ..Default::default()
                };
                r.canvas.set_adjust(adjustment, random.below(4) == 0);
                frame(r, random);
            }
            if ready.is_ok() && random.below(4) == 0 {
                r.canvas.end_adjust(&r.gpu, false);
            }
            (true, "adjust")
        }
        25 | 26 => (r.canvas.add_folder(&r.gpu).is_some(), "folder"),
        27..=30 => {
            // Most places are not possible.
            for _ in 0..8 {
                let layers = r.canvas.layers().layers();
                let any = |random: &mut Random| random.below(layers.len() as i32) as usize;
                let (id, folder) = (layers[any(random)].id, &layers[any(random)]);
                let parent = folder.is_folder().then_some(folder.id);
                let at = random.below(layers.len() as i32 + 1) as usize;
                if r.canvas.move_layer(&r.gpu, id, Spot { parent, at }) {
                    return (true, "arrange");
                }
            }
            (true, "arrange nothing")
        }
        31 => {
            let clip = random.below(2) == 0;
            r.canvas.edit_layers(&r.gpu, |layers| {
                let layer = layers.get_mut(id).unwrap();
                if let LayerKind::Folder { through, .. } = &mut layer.kind {
                    *through = !*through;
                }
                if let Some(mask) = &mut layer.mask {
                    mask.on = !mask.on;
                }
                layer.clip = clip;
                layer.lock_alpha = !layer.lock_alpha;
            });
            r.canvas.commit_edit();
            r.canvas.open_folder(id, random.below(2) == 0);
            (true, "settings")
        }
        32 | 33 => (r.canvas.add_mask(&r.gpu, id).is_ok(), "mask"),
        34 => (r.canvas.invert_mask(&r.gpu, id).is_ok(), "invert mask"),
        35 => {
            if random.below(2) == 0 {
                (r.canvas.apply_mask(&r.gpu, id).is_ok(), "apply mask")
            } else {
                (r.canvas.remove_mask(&r.gpu, id), "remove mask")
            }
        }
        36 => {
            r.canvas.select_mask(&r.gpu, id);
            (true, "choose mask")
        }
        37 | 38 => {
            // Copied, taken away or not, and pasted at the same place.
            let Some(cutout) = r.canvas.cutout(&r.gpu) else {
                return (true, "nothing to copy");
            };
            let cut = random.below(2) == 0;
            if cut && r.canvas.erase_selected(&r.gpu).is_err() {
                return (false, "cut");
            }
            let (w, h) = (cutout.width, cutout.height);
            let copy = LoadedPicture::new(&r.gpu, w, h, &cutout.rgba).unwrap();
            let place = Affine2::from_translation(cutout.origin.as_vec2());
            let pasted = r.canvas.begin_picture(&r.gpu, &copy, "Pasted", place);
            if pasted.is_ok() && r.canvas.selection().is_none() {
                r.canvas.end_move(&r.gpu, true);
                if !r.canvas.take_ran_out() {
                    assert!(r.canvas.cutout(&r.gpu) == Some(cutout), "not the same");
                }
            }
            (true, "paste")
        }
        39 | 40 => {
            let ready = r.canvas.begin_gradient(&r.gpu);
            for _ in 0..random.below(4) {
                r.canvas.set_gradient(random.gradient(size));
                frame(r, random);
            }
            if ready.is_ok() && random.below(4) == 0 {
                r.canvas.end_gradient(&r.gpu, false);
            }
            (true, "gradient")
        }
        45..=48 => {
            let old = r.canvas.layers().active().text.clone();
            let layer = old.is_some().then_some(id);
            let mut text = old.map(|old| (*old).clone()).unwrap_or_default();
            text.bounds = [Vec2::ZERO, vec2(3.0, 1.0)];
            for _ in 0..random.below(4) {
                text.content.push('a');
                text.size = 20.0 + random.below(100) as f32;
                text.pos = random.on(size) - 50.0;
                let text = Arc::new(text.clone());
                let tiles = letters(&text, size);
                let shown = r
                    .canvas
                    .set_text(&r.gpu, layer, Some("Text"), Some(text), &tiles);
                if shown.is_err() {
                    r.canvas.end_text(&r.gpu, false);
                    return (false, "text");
                }
                frame(r, random);
            }
            if random.below(4) == 0 {
                r.canvas.end_text(&r.gpu, false);
            }
            if random.below(6) == 0 {
                r.canvas.text_to_paint(&r.gpu, id);
            }
            (true, "text")
        }
        what => {
            let mut rich = None;
            let name = match what {
                21..=22 => {
                    let kind = [WarpKind::Push, WarpKind::Grow, WarpKind::PutBack];
                    let kind = kind[random.below(3) as usize];
                    r.canvas.begin_warp(
                        &r.gpu,
                        Warp {
                            kind,
                            strength: 1.0,
                        },
                    );
                    "liquify"
                }
                23 => {
                    let smear = Smear {
                        kind: SmearKind::Blur,
                        strength: 0.8,
                        tip: None,
                        grain: None,
                    };
                    r.canvas.begin_smear(&r.gpu, smear);
                    "smear"
                }
                _ if random.below(2) == 0 => {
                    // Wet, textured, or both.
                    let brush = Brush {
                        size: 60.0,
                        mixing: [0.0, 0.7][random.below(2) as usize],
                        wet_edges: [0.0, 0.7][random.below(2) as usize],
                        second: (random.below(2) == 0).then(Second::default),
                        ..Brush::default()
                    };
                    r.canvas
                        .begin_stroke(&r.gpu, brush.paint(RED.color, random.below(4) == 0));
                    rich = Some(brush);
                    "rich stroke"
                }
                _ => {
                    r.canvas.begin_stroke(&r.gpu, RED);
                    "stroke"
                }
            };
            let (from, to) = (random.on(size), random.on(size));
            let mut all = match rich {
                Some(brush) => strokes(brush, from, to),
                None => dabs(from, to, 20),
            };
            if random.below(3) == 0 {
                // With a copy on the other side.
                let x = size.width as f32;
                let other = Affine2::from_cols_array(&[-1.0, 0.0, 0.0, 1.0, x, 0.0]);
                let both = |dab: Dab| {
                    let copy = 1;
                    let there = dab.moved(&other);
                    [dab, Dab { copy, ..there }]
                };
                all = all.into_iter().flat_map(both).collect();
            }
            for part in all.chunks((all.len() / 2).max(1)) {
                if random.below(2) == 0 {
                    r.canvas.set_tail(part.to_vec());
                    frame(r, random);
                }
                r.canvas.add_dabs(part);
                if random.below(2) == 0 {
                    frame(r, random);
                }
            }
            if random.below(5) == 0 {
                r.canvas.cancel_stroke();
            }
            (true, name)
        }
    }
}

#[test]
fn all_steps_together_can_be_undone() {
    let (mut done, mut refused, mut ended) = (0, 0, 0);
    // More of them can be tried by hand, from any seed on.
    let number = |name| std::env::var(name).ok().and_then(|v| v.parse::<u64>().ok());
    let first = number("FIRST_SEED").unwrap_or(0);
    for seed in first..first + number("SEEDS").unwrap_or(12) {
        let mut random = Random {
            seed: seed * 7919 + 1,
            ..Default::default()
        };
        // Some have hardly any room.
        let room = [30, 44, 70, 400][seed as usize % 4];
        let mut r = renderer(room, [4, 64][seed as usize / 4 % 2]);
        let picture = noise(&r);
        let first = active(&r);
        put(&mut r, first);
        // Those that were never looked at are missing.
        let mut states = vec![Some(whole(&mut r))];
        let mut now = 0;
        let mut held: Option<(Snapshot, Whole)> = None;
        let mut log = Vec::new();
        for _ in 0..50 {
            // Whatever is going on may be interrupted by the next one.
            let mut names = Vec::new();
            for _ in 0..1 + random.below(2) {
                if random.below(4) == 0 {
                    let before = now;
                    let redo = random.below(3) == 0;
                    let worked = if redo {
                        r.canvas.redo(&r.gpu)
                    } else {
                        r.canvas.undo(&r.gpu)
                    };
                    now = r.canvas.memory_use().undo_steps;
                    if !names.is_empty() {
                        // It may have ended something first.
                        states.truncate(before + 1);
                    }
                    names.push(match (redo, worked) {
                        (true, true) => "redo",
                        (true, false) => "no redo",
                        (false, true) => "undo",
                        (false, false) => "no undo",
                    });
                } else {
                    let (ok, name) = step(&mut r, &picture, &mut random);
                    names.push(if ok { name } else { "refused" });
                    if ok {
                        done += 1
                    } else {
                        refused += 1
                    }
                    let steps = r.canvas.memory_use().undo_steps;
                    if steps > now {
                        states.truncate(now + 1);
                        now = steps;
                    }
                }
            }
            log.push(names.join("+"));
            for step in random.redrawn.drain(..) {
                if let Some(state) = states.get_mut(step) {
                    *state = None;
                }
            }
            let at = format!("seed {seed}, {room} tiles, {log:?}");
            // This ends what is going on.
            let here = whole(&mut r);
            let steps = r.canvas.memory_use().undo_steps;
            if steps > now {
                states.truncate(now + 1);
                now = steps;
            }
            let count = now + 1 + r.canvas.memory_use().redo_steps;
            states.resize(count, None);
            match &states[now] {
                Some(wanted) => assert_eq!(here.unlike(wanted), None, "{at}"),
                None => states[now] = Some(here.clone()),
            }
            expect_shown(&mut r, &here, &at);
            if let Some((snapshot, then)) = held.take_if(|_| random.below(3) == 0) {
                let layers = read(&mut r, snapshot, then.size);
                assert!(layers == then.layers, "{at}: the snapshot is different");
            }
            if held.is_none() && random.below(5) == 0 {
                held = Some((r.canvas.snapshot(&r.gpu), here));
            }
        }
        if let Some((snapshot, _)) = held {
            r.canvas.drop_snapshot(snapshot);
        }
        let at = format!("seed {seed}, {room} tiles, {log:?}");
        r.canvas.end_warp();
        // Mirroring takes memory of its own, so only that much room is enough for sure.
        let ample = room == 400;
        for redo in [false, true, false] {
            loop {
                let worked = if redo {
                    r.canvas.redo(&r.gpu)
                } else {
                    r.canvas.undo(&r.gpu)
                };
                let here = whole(&mut r);
                now = r.canvas.memory_use().undo_steps;
                if let Some(wanted) = &states[now] {
                    assert_eq!(here.unlike(wanted), None, "{at}: at {now}, redo: {redo}");
                }
                if !worked {
                    break;
                }
            }
            let end = if redo { states.len() - 1 } else { 0 };
            assert!(now == end || !ample, "{at}: stuck at {now}, redo: {redo}");
        }
        if now > 0 {
            continue;
        }
        // Nothing can be done again after this, and a single layer is shown as it is.
        r.canvas.select(&r.gpu, Some(Selection::all(SIZE)));
        r.canvas.select(&r.gpu, None);
        r.picture((600, 300), true).wait(&r.gpu);
        while r.canvas.maintain(&r.gpu) {
            std::thread::yield_now();
        }
        ended += 1;
        let used = r.canvas.memory_use().gpu_tiles;
        assert_eq!(used, r.canvas.tile_count(), "{at}: lost tiles");
    }
    println!("{done} steps, {refused} refused, {ended} undone to the end");
    assert!(done > 100 && refused > 0 && ended > 5);
}

/// Six tiles, all different.
fn paint_layers(r: &mut Renderer, count: usize) {
    for i in 0..count {
        if i > 0 {
            r.canvas.add_layer(&r.gpu).unwrap();
        }
        let layer = active(r);
        put(r, layer);
    }
}

fn liquify(r: &mut Renderer) {
    let kind = WarpKind::Push;
    r.canvas.begin_warp(
        &r.gpu,
        Warp {
            kind,
            strength: 1.0,
        },
    );
    r.canvas
        .add_dabs(&dabs(vec2(200.0, 100.0), vec2(300.0, 100.0), 20));
    r.canvas.end_stroke(&r.gpu);
}

#[test]
fn numbers_of_layers_come_back_without_old_tiles() {
    let mut r = renderer(64, 64);
    let first = active(&r);
    put(&mut r, first);
    let picture = noise(&r);
    let place = Affine2::from_translation(vec2(280.0, 20.0));
    r.canvas
        .begin_picture(&r.gpu, &picture, "Photo", place)
        .unwrap();
    r.canvas.end_move(&r.gpu, true);
    let photo = active(&r);
    // Leaves an empty tile on the layer of the photo.
    r.canvas.flip(&r.gpu, false).unwrap();
    for _ in 0..2 {
        assert!(r.canvas.undo(&r.gpu));
    }
    assert_eq!(r.canvas.tile_count(), 6);
    // With the same number as the photo had.
    let copy = r.canvas.duplicate_layer(&r.gpu, first).unwrap();
    assert_eq!(copy, photo);
    assert!(r.canvas.remove_layer(&r.gpu, copy));
    assert_eq!(r.canvas.tile_count(), 6);
    // The copy shared all of its tiles, and nothing else is left of the photo.
    assert_eq!(r.canvas.memory_use().gpu_tiles, 6);
}

#[test]
fn liquify_leaves_room_for_a_picture() {
    // For the layer and the picture.
    let mut r = renderer(12, 64);
    paint_layers(&mut r, 1);
    liquify(&mut r);
    let picture = noise(&r);
    let all = Affine2::from_scale(Vec2::splat(2.0));
    let added = r.canvas.begin_picture(&r.gpu, &picture, "Photo", all);
    assert_eq!(added, Ok(()));
    r.canvas.end_move(&r.gpu, true);
    assert_eq!(r.canvas.tile_count(), 12);
    assert!(!r.canvas.take_ran_out());
}

#[test]
fn liquify_leaves_room_to_undo_flipping() {
    // For all layers, and one of them again.
    let mut r = renderer(30, 64);
    paint_layers(&mut r, 4);
    let before = whole(&mut r);
    r.canvas.flip(&r.gpu, false).unwrap();
    liquify(&mut r);
    assert!(r.canvas.undo(&r.gpu), "the stroke");
    assert!(r.canvas.undo(&r.gpu), "flipping");
    assert_eq!(whole(&mut r).unlike(&before), None);
}

/// What liquify remembers is only for convenience, so nothing may fail because of it.
#[test]
fn liquify_leaves_room_for_everything_else() {
    type Act = fn(&mut Renderer) -> bool;
    let acts: [(&str, Act); 6] = [
        ("moving", |r| {
            if r.canvas.begin_move(&r.gpu).is_err() {
                return false;
            }
            r.canvas.set_move(Affine2::from_translation(vec2(9.0, 5.0)));
            r.canvas.end_move(&r.gpu, true);
            true
        }),
        ("mask", |r| {
            let id = active(r);
            r.canvas.add_mask(&r.gpu, id).is_ok() && r.canvas.invert_mask(&r.gpu, id).is_ok()
        }),
        ("copy", |r| {
            r.canvas.select(&r.gpu, Some(Selection::all(SIZE)));
            r.canvas.copy_selected(&r.gpu, true) == Ok(true)
        }),
        ("erase", |r| {
            r.canvas.select(&r.gpu, Some(Selection::all(SIZE)));
            r.canvas.erase_selected(&r.gpu).is_ok()
        }),
        ("merge", |r| r.canvas.merge_down(&r.gpu, active(r)).is_ok()),
        ("stroke", |r| {
            r.canvas.begin_stroke(&r.gpu, RED);
            r.canvas
                .add_dabs(&dabs(vec2(20.0, 40.0), vec2(580.0, 280.0), 60));
            r.canvas.end_stroke(&r.gpu);
            true
        }),
    ];
    for (what, act) in acts {
        let works = |tiles: u32, forgets: bool| {
            let mut r = renderer(tiles, 64);
            paint_layers(&mut r, 2);
            liquify(&mut r);
            if forgets {
                r.canvas.end_warp();
            }
            act(&mut r) && !r.canvas.take_ran_out()
        };
        let least = (13..60).find(|&tiles| works(tiles, true));
        let least = least.expect("possible at some point");
        assert!(works(least, false), "{what} with {least} tiles");
    }
}
