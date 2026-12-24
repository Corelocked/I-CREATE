//! Full frame (canvas plus HUD) rendered offscreen. Saves the image for a human to look at.

use app_shell::{App, Hud, HudInfo, Summary, fill_test_pattern};
use core_engine::CanvasSize;
use glam::Vec2;
use gpu_renderer::{GpuContext, Renderer, TileBudget, wgpu};

#[test]
fn hud_draws_over_the_canvas_and_only_there() {
    let size = (1280, 800);
    let canvas = CanvasSize::new(4096, 4096);
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let gpu = GpuContext::new(instance, None).expect("this test needs a GPU adapter");
    let mut renderer = Renderer::new(
        gpu,
        canvas,
        TileBudget {
            gpu_tiles: 256,
            undo_gpu_tiles: 0,
            undo_ram_bytes: 0,
        },
    );
    fill_test_pattern(&mut renderer).unwrap();

    let mut app = App::new(canvas);
    app.set_viewport(Vec2::new(1280.0, 800.0), 1.0);
    app.navigate(Vec2::new(640.0, 400.0), Vec2::ZERO, 1.5, 0.35);

    let info = HudInfo {
        gpu: &renderer.gpu.describe(),
        present_mode: "offscreen",
        refresh_hz: 120.0,
        memory: renderer.canvas.memory_use(),
        stats: Summary::default(),
    };
    let ui = Hud::default().run(&app, &info, 1.0);
    renderer.update_ui(size, ui);
    let without = renderer.render_to_pixels(size, &app.view, false);
    let with = renderer.render_to_pixels(size, &app.view, true);

    let path = concat!(env!("CARGO_TARGET_TMPDIR"), "/hud.png");
    let file = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
    let mut encoder = png::Encoder::new(file, size.0, size.1);
    encoder.set_color(png::ColorType::Rgba);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&with)
        .unwrap();
    println!("wrote {path}");

    let changed: Vec<_> = with
        .chunks(4)
        .zip(without.chunks(4))
        .enumerate()
        .filter(|(_, (a, b))| a != b)
        .map(|(i, _)| (i as u32 % size.0, i as u32 / size.0))
        .collect();
    assert!(changed.len() > 20_000, "HUD covers {} px", changed.len());
    assert!(changed.iter().all(|&(x, y)| x < 400 && y < 400));
}
