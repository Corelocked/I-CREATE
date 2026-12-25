use crate::app::PALM_GUARD;
use crate::{App, CanvasOp};
use brush_engine::{Dab, Stroke, StrokePoint};
use core_engine::{Background, CanvasSize, InputSample, Phase, PointerButton, TILE_SIZE, Tool};
use glam::Vec2;
use gpu_renderer::{GpuCanvas, Inset, Renderer, TileBudget};

const LIGHT: [f32; 3] = [0.97, 0.965, 0.95];
const DARK: [f32; 3] = [0.13, 0.13, 0.15];

struct Held {
    pointer: u64,
    tool: Tool,
    stroke: Stroke,
    pressure: f32,
}

/// A small canvas in the brush maker to try the brush on. What is painted there is not kept.
#[derive(Default)]
pub struct Pad {
    /// Left, top, width and height in pixels.
    rect: Option<[u32; 4]>,
    held: Option<Held>,
    ops: Vec<CanvasOp>,
    strokes: u64,
}

impl Pad {
    /// `None` while it is not shown.
    pub fn place(&mut self, rect: Option<[u32; 4]>) {
        if self.rect != rect {
            self.release();
            self.rect = rect;
        }
    }

    /// Returns false if the sample is not meant for it.
    pub fn input(&mut self, app: &mut App, s: &InputSample) -> bool {
        let Some([left, top, width, height]) = self.rect else {
            return false;
        };
        let pos = s.pos - Vec2::new(left as f32, top as f32);
        let inside =
            pos.cmpge(Vec2::ZERO).all() && pos.cmplt(Vec2::new(width as f32, height as f32)).all();
        let is_pen = matches!(s.tool, Tool::Pen | Tool::Eraser);
        let held = self.held.as_ref().map(|held| (held.pointer, held.tool));
        let is_held = held.is_some_and(|(pointer, _)| pointer == s.pointer_id);
        if is_pen && (inside || is_held) {
            app.pen.last_seen = Some(s.timestamp);
        }
        if !is_held {
            if s.phase != Phase::Down || !inside {
                return false;
            }
            let near_pen = |seen| s.timestamp.saturating_sub(seen) < PALM_GUARD;
            let is_palm = s.tool == Tool::Finger && app.pen.last_seen.is_some_and(near_pen);
            let taken = held.is_some_and(|(_, tool)| !is_pen || tool != Tool::Finger);
            if is_palm || taken || s.button != PointerButton::Primary {
                return true;
            }
            if self.held.take().is_some() {
                // That was the hand that holds the pen.
                self.ops.push(CanvasOp::Cancel);
            }
            self.strokes += 1;
            let mut brush = app.shelf.brush().clone();
            brush.stabilizer = brush.stabilizer.max(app.stabilizer);
            let color = app.varied_color(&brush, self.strokes);
            if s.tool == Tool::Eraser {
                brush = brush.for_erasing();
            }
            let paint = brush.paint(color, s.tool == Tool::Eraser);
            self.ops.push(CanvasOp::Begin(paint));
            self.held = Some(Held {
                pointer: s.pointer_id,
                tool: s.tool,
                stroke: Stroke::new(brush, self.strokes),
                pressure: s.pressure,
            });
        }
        let Some(held) = &mut self.held else {
            return true;
        };
        match s.phase {
            Phase::Cancel => {
                self.held = None;
                self.ops.push(CanvasOp::Cancel);
                return true;
            }
            Phase::Hover => return true,
            // Pens report no pressure when lifting, which must not thin out the end.
            Phase::Up => {}
            Phase::Down | Phase::Move => held.pressure = s.pressure,
        }
        let point = StrokePoint {
            pos,
            pressure: held.pressure,
            tilt: s.tilt,
            azimuth: s.azimuth,
            time: s.timestamp.as_secs_f64(),
            speed: 0.0,
        };
        let mut dabs = Vec::new();
        held.stroke.push(point, &mut dabs);
        self.ops.push(CanvasOp::Dabs(dabs));
        if s.phase == Phase::Up {
            self.release();
        }
        true
    }

    /// Finish what is being drawn.
    pub fn release(&mut self) {
        if let Some(held) = self.held.take() {
            let mut dabs = Vec::new();
            held.stroke.finish(&mut dabs);
            self.ops.extend([CanvasOp::Dabs(dabs), CanvasOp::End]);
        }
    }

    fn tail(&self) -> Vec<Dab> {
        let mut dabs = Vec::new();
        if let Some(held) = &self.held {
            held.stroke.clone().finish(&mut dabs);
        }
        dabs
    }

    /// Bring what is on the screen up to date. `clear` wipes it.
    pub fn update(&mut self, app: &App, renderer: &mut Renderer, clear: bool) {
        let Some(rect) = self.rect else {
            renderer.inset = None;
            self.ops.clear();
            return;
        };
        let gpu = &renderer.gpu;
        let size = CanvasSize::new(rect[2].max(1), rect[3].max(1));
        renderer
            .inset
            .take_if(|inset| clear || inset.canvas.size() != size);
        let inset = renderer.inset.get_or_insert_with(|| {
            let tiles = size.width.div_ceil(TILE_SIZE) * size.height.div_ceil(TILE_SIZE);
            let budget = TileBudget {
                gpu_tiles: tiles * 3 + 8,
                undo_gpu_tiles: 0,
                undo_ram_bytes: 0,
            };
            let canvas = GpuCanvas::new(gpu, size, budget);
            Inset { canvas, rect }
        });
        inset.rect = rect;
        let canvas = &mut inset.canvas;
        // So that the colour can be seen on it.
        let [r, g, b] = app.color();
        let is_bright = r * 0.21 + g * 0.72 + b * 0.07 > 0.6;
        let paper = Background {
            visible: true,
            color: if is_bright { DARK } else { LIGHT },
        };
        if canvas.layers().background != paper {
            canvas.edit_layers(gpu, |layers| layers.background = paper);
            canvas.commit_edit();
        }
        for op in self.ops.drain(..) {
            match op {
                CanvasOp::Begin(paint) => canvas.begin_stroke(gpu, paint),
                CanvasOp::Dabs(dabs) => canvas.add_dabs(&dabs),
                CanvasOp::Cancel => canvas.cancel_stroke(),
                _ => canvas.end_stroke(gpu),
            }
        }
        canvas.set_tail(self.tail());
        canvas.flush_stroke(gpu);
        canvas.maintain(gpu);
    }
}
