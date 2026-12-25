//! What is painted on each layer, in the layers panel of both interfaces. Saves images for a
//! human to look at.

use app_shell::{App, AppUi, CanvasOp, Hand, Interface, LayerOp, TabletSettings, UiInfo};
use core_engine::{BlendMode, CanvasSize, InputSample, Phase, PointerButton, TileId, Tool};
use glam::Vec2;
use gpu_renderer::{GpuContext, Renderer, TileBudget, wgpu};
use std::time::Duration;

struct Screen {
    app: App,
    ui: AppUi,
    renderer: Renderer,
    size: (u32, u32),
    scale: f32,
}

impl Screen {
    /// `size` is in points.
    fn new(interface: Interface, size: (u32, u32), scale: f32, canvas: CanvasSize) -> Self {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let gpu = GpuContext::new(instance, None).expect("this test needs a GPU adapter");
        let budget = TileBudget {
            gpu_tiles: 1024,
            undo_gpu_tiles: 0,
            undo_ram_bytes: 0,
        };
        let pixels = |v: u32| (v as f32 * scale) as u32;
        let size = (pixels(size.0), pixels(size.1));
        let mut app = App::new(canvas);
        app.set_viewport(Vec2::new(size.0 as f32, size.1 as f32), scale);
        let mut ui = AppUi::new(interface);
        ui.set_tablet_settings(TabletSettings {
            hand: Some(Hand::Right),
            ..Default::default()
        });
        let mut screen = Self {
            app,
            ui,
            renderer: Renderer::new(gpu, canvas, budget),
            size,
            scale,
        };
        screen.settle();
        screen
    }

    /// Runs until nothing is left to do.
    fn settle(&mut self) {
        let mut made = 0;
        // Lists slow down in real time.
        let start = std::time::Instant::now();
        while start.elapsed() < Duration::from_secs(20) {
            let info = UiInfo {
                layers: self.renderer.canvas.layers(),
                undo_steps: 3,
                redo_steps: 0,
                document: "Untitled",
                unsaved: true,
                gallery: None,
                stats: None,
            };
            let frame = self.ui.run(&mut self.app, &info, self.scale);
            self.renderer.update_ui(self.size, frame);
            let again = self.ui.update_layer_pictures(&mut self.renderer);
            made += again as usize;
            assert!(made < 30, "pictures are made again and again");
            if !again && !self.ui.needs_run() {
                return;
            }
            if !again {
                // Something in the interface is moving.
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        panic!("the panel never comes to rest");
    }

    fn touch(&mut self, phase: Phase, pos: Vec2, ms: u64) {
        let sample = InputSample {
            pointer_id: 1,
            tool: Tool::Finger,
            phase,
            button: PointerButton::Primary,
            pos,
            pressure: 1.0,
            tilt: 0.0,
            azimuth: 0.0,
            timestamp: Duration::from_millis(ms),
        };
        assert!(self.ui.pointer(&sample, false));
        self.settle();
    }

    fn tap(&mut self, name: &str) -> Vec<CanvasOp> {
        let pos = self.ui.find(name).unwrap_or_else(|| panic!("no {name}"));
        self.touch(Phase::Down, pos, 1000);
        self.touch(Phase::Up, pos, 1040);
        self.app.take_ops()
    }

    fn shot(&mut self, name: &str) -> Vec<u8> {
        let view = self.app.view;
        let pixels = self.renderer.render_to_pixels(self.size, &view, true);
        let path = format!("{}/{name}.png", env!("CARGO_TARGET_TMPDIR"));
        let file = std::io::BufWriter::new(std::fs::File::create(&path).unwrap());
        let mut encoder = png::Encoder::new(file, self.size.0, self.size.1);
        encoder.set_color(png::ColorType::Rgba);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&pixels).unwrap();
        println!("wrote {path}");
        pixels
    }

    fn target(&self, name: &str) -> (Vec2, Vec2) {
        let targets = self.ui.targets();
        let found = targets.into_iter().find(|(other, ..)| other == name);
        let (_, min, max) = found.unwrap_or_else(|| panic!("no {name}"));
        (min, max)
    }

    /// Discs of different colours on all layers but every fifth, with all kinds of settings.
    fn fill(&mut self, count: usize) {
        let (gpu, canvas) = (&self.renderer.gpu, &mut self.renderer.canvas);
        let size = canvas.size();
        while canvas.layers().layers().len() < count {
            canvas.add_layer(gpu).unwrap();
        }
        let ids: Vec<_> = canvas.layers().layers().iter().map(|l| l.id).collect();
        for (i, &layer) in ids.iter().enumerate() {
            canvas.edit_layers(gpu, |stack| {
                let layer = stack.get_mut(layer).unwrap();
                if i % 3 == 0 {
                    layer.name = format!("Layer {i} with a name that is far too long to fit");
                }
                layer.clip = i % 4 == 3;
                layer.visible = i % 7 != 5;
                layer.lock_alpha = i % 6 == 3;
                if i % 5 == 3 {
                    (layer.blend, layer.opacity) = (BlendMode::ALL[i % 12], 0.5);
                }
            });
            if i % 5 == 4 {
                continue;
            }
            let share = i as f32 / count as f32;
            let sides = Vec2::new(size.width as f32, size.height as f32);
            let center = sides * Vec2::new(0.2 + 0.6 * share, 0.3 + 0.4 * (1.0 - share));
            let radius = sides.min_element() * 0.25;
            let color = [255.0 * share, 90.0, 255.0 * (1.0 - share)].map(|v| v as u8);
            for coord in size.tiles() {
                let [left, top] = coord.origin();
                let mut any = false;
                let pixel = |at: u32| {
                    let at = Vec2::new((left + at % 256) as f32, (top + at / 256) as f32);
                    let inside = at.distance(center) < radius;
                    any |= inside;
                    if inside {
                        [color[0], color[1], color[2], 255]
                    } else {
                        [0; 4]
                    }
                };
                let pixels: Vec<u8> = (0..256 * 256).flat_map(pixel).collect();
                if any {
                    let id = TileId { layer, coord };
                    canvas.write_tile(gpu, id, &pixels).unwrap();
                }
            }
        }
        canvas.commit_edit();
    }
}

const SHAPE: CanvasSize = CanvasSize {
    width: 1000,
    height: 700,
};

#[test]
fn many_layers_fit_everywhere() {
    let tablet = Interface::Tablet;
    for (interface, size, scale, name) in [
        (tablet, (1280, 800), 1.0, "layer-pictures-tablet"),
        (tablet, (800, 1280), 2.0, "layer-pictures-upright"),
        (tablet, (1000, 480), 2.0, "layer-pictures-low"),
        (
            Interface::Desktop,
            (1280, 800),
            1.0,
            "layer-pictures-desktop",
        ),
        (
            Interface::Desktop,
            (900, 600),
            1.5,
            "layer-pictures-desktop-low",
        ),
    ] {
        let mut s = Screen::new(interface, size, scale, SHAPE);
        s.fill(40);
        let revision = s.renderer.canvas.revision();
        s.settle();
        assert_eq!(s.renderer.previews().count(), 0, "{name}: nobody looks");
        s.tap("layers");
        let made = s.renderer.previews().count();
        assert!((2..25).contains(&made), "{name}: {made} pictures");
        assert_eq!(s.renderer.canvas.revision(), revision);
        s.shot(name);
        let (min, max) = s.target("layer row");
        assert!(max.y - min.y >= 40.0 && max.x <= size.0 as f32);
        if interface == tablet {
            for (name, min, max) in s.ui.targets() {
                let size = max - min;
                assert!(size.min_element() >= 47.5, "{name} is {size}");
            }
        }

        // The eye and the row still do what they did.
        let ops = s.tap("layer eye");
        let hides = |op: &CanvasOp| matches!(op, CanvasOp::Layer(LayerOp::Update(l)) if !l.visible);
        assert!(ops.iter().any(hides), "{name}: {ops:?}");
        assert_eq!(s.tap("layer row"), [], "{name}: it is chosen already");

        // More come while scrolling.
        let at = s.ui.find("layer row").unwrap();
        s.touch(Phase::Down, at, 2000);
        for i in 1..=8 {
            s.touch(
                Phase::Move,
                at - Vec2::new(0.0, 60.0 * i as f32),
                2000 + i * 16,
            );
        }
        s.touch(Phase::Up, at - Vec2::new(0.0, 480.0), 2200);
        assert!(s.renderer.previews().count() > made, "{name}: no more");
        assert_eq!(s.app.take_ops(), [], "{name}: a swipe is not a click");
        s.shot(&format!("{name}-scrolled"));
    }
}

#[test]
fn the_picture_shows_the_paint() {
    let both = [Interface::Tablet, Interface::Desktop];
    for (interface, scale) in both.into_iter().flat_map(|i| [(i, 1.0), (i, 2.5)]) {
        let mut s = Screen::new(interface, (900, 700), scale, CanvasSize::new(512, 512));
        s.tap("layers");
        let before = s.shot("layer-pictures-empty");
        let layer = s.renderer.canvas.layers().active().id;
        let (gpu, canvas) = (&s.renderer.gpu, &mut s.renderer.canvas);
        // Hidden, so that it is only seen in the panel.
        canvas.edit_layers(gpu, |stack| stack.get_mut(layer).unwrap().visible = false);
        canvas.commit_edit();
        for coord in CanvasSize::new(512, 512).tiles().filter(|c| c.x == 0) {
            let red = [255, 0, 0, 255].repeat(256 * 256);
            canvas
                .write_tile(gpu, TileId { layer, coord }, &red)
                .unwrap();
        }
        s.settle();
        let after = s.shot("layer-pictures-half");
        let red = |shot: &[u8]| shot.chunks(4).filter(|p| p[..3] == [255, 0, 0]).count() as f32;
        let side = if interface == Interface::Tablet {
            48.0
        } else {
            36.0
        } * scale;
        let half = side * side * 0.5;
        assert_eq!(red(&before), 0.0);
        let found = red(&after);
        assert!((found - half).abs() <= side, "{found} instead of {half}");
    }
}

#[test]
fn unusual_canvases_have_pictures_too() {
    for (size, name) in [((4096, 64), "wide"), ((64, 4096), "tall")] {
        let canvas = CanvasSize::new(size.0, size.1);
        let mut s = Screen::new(Interface::Tablet, (1280, 800), 2.0, canvas);
        s.fill(3);
        s.tap("layers");
        assert_eq!(s.renderer.previews().count(), 3);
        s.shot(&format!("layer-pictures-{name}"));
    }
}

#[test]
fn settings_can_be_reached_on_low_screens() {
    let mut s = Screen::new(Interface::Tablet, (1000, 480), 1.0, SHAPE);
    s.fill(10);
    s.tap("layers");
    let bottom = |s: &Screen| s.target("lock shape").1.y;
    assert!(bottom(&s) > 480.0);
    let at = s.ui.find("blend").unwrap() - Vec2::new(0.0, 10.0);
    s.touch(Phase::Down, at, 2000);
    for i in 1..=10 {
        s.touch(
            Phase::Move,
            at - Vec2::new(0.0, 32.0 * i as f32),
            2000 + i * 16,
        );
    }
    s.touch(Phase::Up, at - Vec2::new(0.0, 320.0), 2200);
    s.shot("layer-pictures-low-settings");
    assert!(bottom(&s) < 470.0, "{}", bottom(&s));
    let ops = s.tap("lock shape");
    let locks = |op: &CanvasOp| matches!(op, CanvasOp::Layer(LayerOp::Update(_)));
    assert!(ops.iter().any(locks), "{ops:?}");
}

#[test]
fn turning_the_tablet_and_a_closed_panel_are_no_problem() {
    let mut s = Screen::new(Interface::Tablet, (1280, 800), 1.0, SHAPE);
    s.fill(5);
    s.tap("layers");
    let layer = s.renderer.canvas.layers().layers()[0].id;
    let wide = |s: &Screen| s.renderer.preview_pixels(layer).unwrap();
    assert_eq!(wide(&s).0, 48);

    // Upright, with a larger interface.
    (s.size, s.scale) = ((1200, 1920), 1.5);
    s.app.set_viewport(Vec2::new(1200.0, 1920.0), s.scale);
    s.ui.invalidate();
    s.settle();
    let before = wide(&s);
    assert_eq!(before.0, 72);

    s.tap("layers");
    let coord = SHAPE.tiles().next().unwrap();
    let (gpu, canvas) = (&s.renderer.gpu, &mut s.renderer.canvas);
    let gray = [60, 60, 60, 255].repeat(256 * 256);
    canvas
        .write_tile(gpu, TileId { layer, coord }, &gray)
        .unwrap();
    s.settle();
    assert!(wide(&s) == before, "nobody looks at it");
    s.tap("layers");
    let after = wide(&s);
    assert!(after != before);
    assert_eq!(after.1[..4], [60, 60, 60, 255]);

    // The interface shows the very same colour. The list fades out below that.
    let shot = s.shot("layer-pictures-turned");
    let shown = shot.chunks(4).filter(|p| p[..3] == [60, 60, 60]).count();
    assert!(shown > 100, "{shown}");
}
