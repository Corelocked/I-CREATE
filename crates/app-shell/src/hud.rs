use crate::{App, Summary};
use gpu_renderer::{MemoryUse, UiFrame};

pub struct HudInfo<'a> {
    pub gpu: &'a str,
    pub present_mode: &'a str,
    pub refresh_hz: f64,
    pub memory: MemoryUse,
    pub stats: Summary,
}

/// The debug overlay. Grows into the real HUD in Milestone 2.
pub struct Hud {
    ctx: egui::Context,
}

impl Default for Hud {
    fn default() -> Self {
        let ctx = egui::Context::default();
        ctx.set_theme(egui::Theme::Dark);
        Self { ctx }
    }
}

impl Hud {
    pub fn run(&mut self, app: &App, info: &HudInfo<'_>, pixels_per_point: f32) -> UiFrame {
        let size = app.viewport() / pixels_per_point;
        self.ctx.set_pixels_per_point(pixels_per_point);
        let input = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(size.x, size.y),
            )),
            ..Default::default()
        };
        // The first pass measures, the second one draws at the measured size.
        let mut textures = self
            .ctx
            .run_ui(input(), |ui| panel(ui.ctx(), app, info))
            .textures_delta;
        let output = self.ctx.run_ui(input(), |ui| panel(ui.ctx(), app, info));
        textures.append(output.textures_delta);
        UiFrame {
            primitives: self.ctx.tessellate(output.shapes, output.pixels_per_point),
            textures,
            pixels_per_point: output.pixels_per_point,
        }
    }
}

fn panel(ctx: &egui::Context, app: &App, info: &HudInfo<'_>) {
    let s = &info.stats;
    egui::Area::new(egui::Id::unique("debug hud"))
        .fixed_pos(egui::pos2(12.0, 12.0))
        // The HUD redraws too rarely to animate.
        .fade_in(false)
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_width(270.0);
                ui.label(egui::RichText::new(info.gpu).strong());
                ui.monospace(format!(
                    "{:.0} Hz display, {}",
                    info.refresh_hz, info.present_mode
                ));
                ui.separator();
                ui.monospace(format!("fps     {:6.1}", s.fps));
                ui.monospace(format!("p50/p99 {:5.2} / {:.2} ms", s.p50_ms, s.p99_ms));
                ui.monospace(format!("cpu p99 {:5.2} ms", s.cpu_p99_ms));
                ui.monospace(format!("missed  {} of last {}", s.missed, s.frames));
                ui.separator();
                let brush = app.active_brush();
                ui.monospace(format!("{}, {:.0} px", brush.name, brush.size));
                if app.pen.last_seen.is_some() {
                    ui.monospace(format!(
                        "pen  {:.0} Hz  p {:.2}  tilt {:.0}",
                        app.pen.samples_per_second,
                        app.pen.pressure,
                        app.pen.tilt.to_degrees()
                    ));
                }
                let m = &info.memory;
                ui.monospace(format!("undo {} steps", m.undo_steps));
                ui.monospace(format!(
                    "     {} tiles GPU, {:.1} MB RAM",
                    m.undo_gpu_tiles,
                    m.undo_ram_bytes as f64 / 1e6
                ));
                ui.separator();
                ui.monospace(format!(
                    "{}x{}, {} tiles GPU",
                    app.canvas.width, app.canvas.height, m.gpu_tiles
                ));
                ui.monospace(format!(
                    "zoom {:.1}%  rot {:.1} deg",
                    app.view.zoom * 100.0,
                    app.view.rotation.to_degrees()
                ));
            });
        });
}
