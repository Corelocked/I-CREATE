use brush_engine::{Brush, Stroke, StrokePoint};
use core_engine::{CanvasSize, TILE_SIZE, TileCoord, TileId};
use document_io::Picture;
use glam::Vec2;
use gpu_renderer::{GpuCanvas, GpuContext, TileBudget};

pub const STROKE_SIZE: (u32, u32) = (512, 160);
/// Drawn at most at once, so that the interface stays smooth.
pub const STROKES_PER_FRAME: usize = 3;

/// sRGB, bright, as they are shown on something dark.
const COLOR: [f32; 3] = [0.89, 0.88, 0.86];

/// Something for brushes that mix colours to pick up: where it is, as a share of the width, and
/// its colour.
const PAINT: [(f32, [f32; 3]); 2] = [(0.36, [210.0, 74.0, 52.0]), (0.66, [48.0, 112.0, 214.0])];
/// Half of the width of these stripes in pixels, and the share of the height that they cover.
const STRIPE: (f32, f32) = (24.0, 0.8);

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
        let mixes = brush.mixing > 0.0;
        if mixes && !self.lay_paint(gpu, true) {
            return None;
        }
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
        if mixes {
            self.lay_paint(gpu, false);
        }
        let rgba = rgba.ok()?;
        Some(Picture {
            width,
            height,
            rgba,
        })
    }

    /// Stripes to paint over, or nothing at all. Returns whether there was room for them.
    fn lay_paint(&mut self, gpu: &GpuContext, visible: bool) -> bool {
        let layer = self.canvas.layers().active().id;
        let (cols, rows) = self.canvas.size().tile_counts();
        let coords = (0..rows).flat_map(|y| (0..cols).map(move |x| TileCoord { x, y }));
        coords.into_iter().all(|coord| {
            let mut rgba = Vec::with_capacity((TILE_SIZE * TILE_SIZE * 4) as usize);
            for y in 0..TILE_SIZE {
                for x in 0..TILE_SIZE {
                    let at = [coord.x * TILE_SIZE + x, coord.y * TILE_SIZE + y];
                    rgba.extend(if visible { stripe(at) } else { [0; 4] });
                }
            }
            self.canvas
                .write_tile(gpu, TileId { layer, coord }, &rgba)
                .is_ok()
        })
    }
}

/// Premultiplied, with soft edges.
fn stripe([x, y]: [u32; 2]) -> [u8; 4] {
    let (width, height) = STROKE_SIZE;
    let (half, share) = STRIPE;
    let up = (y as f32 + 0.5 - height as f32 * 0.5).abs();
    for (at, [r, g, b]) in PAINT {
        let across = (x as f32 + 0.5 - width as f32 * at).abs();
        let inside = (half - across).min(height as f32 * share * 0.5 - up);
        let cover = (inside + 0.5).clamp(0.0, 1.0);
        if cover > 0.0 {
            return [r * cover, g * cover, b * cover, 255.0 * cover].map(|v| v.round() as u8);
        }
    }
    [0; 4]
}

#[cfg(test)]
mod tests {
    use super::*;
    use brush_engine::Second;
    use gpu_renderer::wgpu;

    /// The sample strokes of all built-in brushes, to look at.
    #[test]
    fn sample_strokes_show_mixing_and_leave_nothing_behind() {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let gpu = GpuContext::new(instance, None).expect("this test needs a GPU adapter");
        let mut previews = BrushPreviews::new(&gpu);
        let plain = for_preview(&Brush::default());
        let before = previews.draw(&gpu, &plain).unwrap();
        let mut sheet = Vec::new();
        let brushes = Brush::presets();
        for brush in &brushes {
            let picture = previews.draw(&gpu, &for_preview(brush)).unwrap();
            let pixels = picture.rgba.as_chunks::<4>().0;
            let colored = pixels
                .iter()
                .filter(|p| p[3] > 200 && p[0].abs_diff(p[2]) > 60);
            assert_eq!(colored.count() > 500, brush.mixing > 0.0, "{}", brush.name);
            for [r, g, b, a] in pixels {
                let on_dark = |v: &u8| {
                    let (v, a) = (*v as u32, *a as u32);
                    ((v * a + 30 * (255 - a)) / 255) as u8
                };
                sheet.extend([r, g, b].map(on_dark));
            }
        }
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/tmp");
        std::fs::create_dir_all(folder).unwrap();
        let file = std::fs::File::create(format!("{folder}/brush-samples.png")).unwrap();
        let (width, height) = STROKE_SIZE;
        let mut encoder = png::Encoder::new(file, width, height * brushes.len() as u32);
        encoder.set_color(png::ColorType::Rgb);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&sheet).unwrap();

        assert_eq!(previews.draw(&gpu, &plain).unwrap().rgba, before.rgba);
        let textured = Brush {
            second: Some(Second::default()),
            ..plain
        };
        assert_ne!(previews.draw(&gpu, &textured).unwrap().rgba, before.rgba);
    }
}
