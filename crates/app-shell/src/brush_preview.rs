use brush_engine::{Brush, Stroke, StrokePoint};
use core_engine::CanvasSize;
use document_io::Picture;
use glam::Vec2;
use gpu_renderer::{GpuCanvas, GpuContext, TileBudget};

pub const STROKE_SIZE: (u32, u32) = (512, 160);
/// Drawn at most at once, so that the interface stays smooth.
pub const STROKES_PER_FRAME: usize = 3;

/// sRGB, bright, as they are shown on something dark.
const COLOR: [f32; 3] = [0.89, 0.88, 0.86];

/// The brush as its sample stroke shows it. Two with the same result look the same.
pub fn for_preview(brush: &Brush) -> Brush {
    let size = brush.size.clamp(Brush::MIN_SIZE, Brush::MAX_SIZE);
    // Thin ones look thinner, but all of them can be seen.
    let shown = 7.0 + 53.0 * (size.ln() / Brush::MAX_SIZE.ln());
    // Whole numbers, or it would be drawn again for every little change.
    let shown = (shown / (1.0 + brush.scatter * 0.8)).round().max(3.0);
    let mut grain_scale = brush.grain_scale;
    if brush.grain_image.is_some() && shown < size {
        // As fine compared to the tip as it really is, but not a blur.
        grain_scale = (grain_scale * shown / size).max(grain_scale.min(64.0));
    }
    Brush {
        name: String::new(),
        missing_tip: None,
        size: shown,
        grain_scale,
        stabilizer: 0.0,
        ..brush.clone()
    }
}

/// Draws sample strokes exactly like real ones, on a small canvas of its own.
pub struct BrushPreviews {
    canvas: GpuCanvas,
}

impl BrushPreviews {
    pub fn new(gpu: &GpuContext) -> Self {
        let budget = TileBudget {
            gpu_tiles: 16,
            undo_gpu_tiles: 0,
            undo_ram_bytes: 0,
        };
        let (width, height) = STROKE_SIZE;
        let mut canvas = GpuCanvas::new(gpu, CanvasSize::new(width, height), budget);
        canvas.edit_layers(gpu, |layers| layers.background.visible = false);
        canvas.commit_edit();
        Self { canvas }
    }

    /// `brush` comes from [`for_preview`].
    pub fn draw(&mut self, gpu: &GpuContext, brush: &Brush) -> Option<Picture> {
        self.canvas.begin_stroke(gpu, brush.paint(COLOR, false));
        let (width, height) = STROKE_SIZE;
        let size = Vec2::new(width as f32, height as f32);
        // Always the same, or it would flicker while settings change.
        let mut stroke = Stroke::new(brush.clone(), 7);
        let mut dabs = Vec::new();
        const POINTS: usize = 64;
        for i in 0..=POINTS {
            let t = i as f32 / POINTS as f32;
            let wave = (t * std::f32::consts::TAU).sin();
            stroke.push(
                StrokePoint {
                    pos: size * Vec2::new(0.1 + 0.8 * t, 0.5 - 0.2 * wave),
                    pressure: (t * std::f32::consts::PI).sin().powf(0.6).max(0.05),
                    tilt: 0.3,
                    azimuth: -0.8,
                    time: i as f64 * 0.008,
                    speed: 0.0,
                },
                &mut dabs,
            );
        }
        stroke.finish(&mut dabs);
        self.canvas.add_dabs(&dabs);
        self.canvas.end_stroke(gpu);
        let rgba = self.canvas.flat_pixels(gpu);
        // Empty again for the next one, which also makes it forget this one.
        self.canvas.undo(gpu);
        let rgba = rgba.ok()?;
        Some(Picture {
            width,
            height,
            rgba,
        })
    }
}
