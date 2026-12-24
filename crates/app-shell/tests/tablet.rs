//! Integration tests and screenshots for the tablet interface.

use app_shell::{
    App, AppUi, BrushPreviews, CanvasOp, FileRequest, Gallery, GalleryInfo, Hand, InputEvent,
    Interface, LayerOp, OwnBrush, PictureKey, SelectionOp, StatsInfo, Summary, TabletSettings,
    ToolMode, UiInfo,
};
use core_engine::{
    CanvasSize, Combine, InputSample, LayerStack, Phase, PointerButton, Selection, Tool,
};
use document_io::{DocumentWriter, Meta, Picture};
use glam::Vec2;
use gpu_renderer::{GpuContext, Renderer, TileBudget, wgpu};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct GalleryState {
    gallery: Gallery,
    pictures: Receiver<(PictureKey, Option<Picture>)>,
    outstanding: usize,
}

struct Screen {
    app: App,
    ui: AppUi,
    renderer: Renderer,
    layers: LayerStack,
    size: (u32, u32),
    stats: bool,
    gallery: Option<GalleryState>,
    previews: BrushPreviews,
    open_doc: Option<PathBuf>,
    now_ms: u64,
}

impl Screen {
    fn new(size: (u32, u32), hand: Option<Hand>) -> Self {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let gpu = GpuContext::new(instance, None).expect("this test needs a GPU adapter");
        let budget = TileBudget {
            gpu_tiles: 64,
            undo_gpu_tiles: 0,
            undo_ram_bytes: 0,
        };
        let canvas = CanvasSize::new(1024, 1024);
        let mut app = App::new(canvas);
        app.set_viewport(Vec2::new(size.0 as f32, size.1 as f32), 1.0);
        let mut ui = AppUi::new(Interface::Tablet);
        if let Some(hand) = hand {
            ui.set_tablet_settings(TabletSettings {
                hand: Some(hand),
                ..Default::default()
            });
        }
        let previews = BrushPreviews::new(&gpu);
        let mut screen = Self {
            app,
            ui,
            renderer: Renderer::new(gpu, canvas, budget),
            layers: LayerStack::default(),
            size,
            stats: false,
            gallery: None,
            previews,
            open_doc: None,
            now_ms: 1000,
        };
        screen.run();
        screen
    }

    fn with_gallery(folder: &Path, size: (u32, u32), hand: Hand) -> Self {
        let mut s = Self::new(size, Some(hand));
        let (sender, pictures) = channel();
        let gallery = Gallery::open(folder, move |key, picture| {
            let _ = sender.send((key, picture));
        })
        .unwrap();
        s.gallery = Some(GalleryState {
            gallery,
            pictures,
            outstanding: 0,
        });
        s.app.in_gallery = true;
        s.settle();
        s
    }

    fn run(&mut self) {
        let gpu = self.renderer.gpu.describe();
        let info = UiInfo {
            layers: &self.layers,
            undo_steps: 3,
            redo_steps: 2,
            document: "Untitled",
            unsaved: true,
            gallery: self.gallery.as_ref().map(|g| GalleryInfo {
                artworks: &g.gallery.artworks,
                folders: &g.gallery.folders,
                kept: true,
                open: self.open_doc.as_deref(),
            }),
            stats: self.stats.then(|| StatsInfo {
                gpu: &gpu,
                present_mode: "offscreen",
                refresh_hz: 120.0,
                memory: self.renderer.canvas.memory_use(),
                summary: Summary::default(),
            }),
        };
        let frame = self.ui.run(&mut self.app, &info, 1.0);
        self.renderer.update_ui(self.size, frame);
        let wanted_strokes = self.ui.take_wanted_strokes();
        let drew_strokes = !wanted_strokes.is_empty();
        for (id, brush) in wanted_strokes {
            if let Some(picture) = self.previews.draw(&self.renderer.gpu, &brush) {
                self.ui.show_stroke(id, brush, &picture);
            }
        }
        if drew_strokes {
            let frame = self.ui.run(&mut self.app, &info, 1.0);
            self.renderer.update_ui(self.size, frame);
        }
        if let Some(g) = &mut self.gallery {
            let wanted = self.ui.gallery.take_wanted();
            g.outstanding += wanted.len();
            for key in wanted {
                g.gallery.ask_for(key);
            }
        }
    }

    fn settle(&mut self) {
        loop {
            self.run();
            let mut news = false;
            if let Some(g) = &mut self.gallery {
                news = g.outstanding > 0;
                for _ in 0..std::mem::take(&mut g.outstanding) {
                    let (key, picture) = g.pictures.recv().unwrap();
                    self.ui.show_picture(key, picture);
                }
            }
            let soon = Duration::from_millis(100);
            let moving = self
                .ui
                .due()
                .is_some_and(|due| due.saturating_duration_since(std::time::Instant::now()) < soon);
            if !news && !moving && !self.ui.needs_run() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Offers a sample to the UI (and to `app` if the UI did not take it).
    fn touch(&mut self, tool: Tool, id: u64, phase: Phase, pos: Vec2, ms: u64) -> bool {
        self.now_ms = self.now_ms.max(ms);
        let sample = InputSample {
            pointer_id: id,
            tool,
            phase,
            button: PointerButton::Primary,
            pos,
            pressure: 1.0,
            tilt: 0.0,
            azimuth: 0.0,
            timestamp: Duration::from_millis(ms),
        };
        let taken = self.ui.pointer(&sample, self.app.is_drawing());
        if taken && matches!(tool, Tool::Pen | Tool::Eraser) {
            self.app.pen.last_seen = Some(sample.timestamp);
        }
        if !taken && !self.app.in_gallery {
            self.app.handle(InputEvent::Pointer(sample));
        }
        if self.ui.needs_run() || !taken {
            self.run();
        }
        taken
    }

    fn tap(&mut self, name: &str) -> Vec<CanvasOp> {
        let pos = self.ui.find(name).unwrap_or_else(|| panic!("no {name}"));
        self.now_ms += 500;
        let down = self.now_ms;
        assert!(
            self.touch(Tool::Finger, 1, Phase::Down, pos, down),
            "{name} not clickable"
        );
        self.now_ms += 40;
        assert!(self.touch(Tool::Finger, 1, Phase::Up, pos, self.now_ms));
        self.app.take_ops()
    }

    fn tap_gallery(&mut self, name: &str) -> Vec<FileRequest> {
        let pos = self.ui.find(name).unwrap_or_else(|| panic!("no {name}"));
        self.now_ms += 500;
        let down = self.now_ms;
        assert!(
            self.touch(Tool::Finger, 1, Phase::Down, pos, down),
            "{name} not clickable"
        );
        self.now_ms += 40;
        assert!(self.touch(Tool::Finger, 1, Phase::Up, pos, self.now_ms));
        self.settle();
        self.app.take_file_requests()
    }

    fn shot(&mut self, name: &str) {
        let view = self.app.view;
        let pixels = self.renderer.render_to_pixels(self.size, &view, true);
        let path = format!("{}/{name}.png", env!("CARGO_TARGET_TMPDIR"));
        let file = std::io::BufWriter::new(std::fs::File::create(&path).unwrap());
        let mut encoder = png::Encoder::new(file, self.size.0, self.size.1);
        encoder.set_color(png::ColorType::Rgba);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&pixels).unwrap();
        println!("wrote {path}");
    }

    fn check_targets_min_48(&self, context: &str) {
        let targets = self.ui.targets();
        assert!(!targets.is_empty(), "{context}: no targets");
        for (name, min, max) in targets {
            let size = max - min;
            assert!(
                size.x >= 47.5 && size.y >= 47.5,
                "{context}: target '{name}' is {:.1} x {:.1} (< 48)",
                size.x,
                size.y
            );
        }
    }
}

fn landscape(width: u32, height: u32, seed: f32) -> Picture {
    let mut rgba = Vec::new();
    for y in 0..height {
        for x in 0..width {
            let (u, v) = (x as f32 / width as f32, y as f32 / height as f32);
            let mut color = [0.25 + 0.5 * v, 0.35 + 0.25 * u, 0.65 - 0.3 * v];
            let hill = 0.55 + 0.1 * (u * 5.0 + seed * 4.0).sin();
            if v > hill {
                color = [0.3, 0.55 - 0.1 * seed.sin(), 0.25];
            }
            rgba.extend(color.map(|c| (c.clamp(0.0, 1.0) * 255.0) as u8));
            rgba.push(255);
        }
    }
    Picture {
        width,
        height,
        rgba,
    }
}

fn sample_gallery(name: &str) -> Folder {
    let name = format!("i-create-{}-tablet-{name}", std::process::id());
    let folder = Folder(std::env::temp_dir().join(name));
    std::fs::create_dir_all(folder.0.join("Sketches")).unwrap();
    for (i, (title, dims)) in [
        ("Quiet hills", (3000, 2000)),
        ("Poster", (2000, 3000)),
        ("Square study", (2048, 2048)),
        ("Evening", (3840, 2160)),
    ]
    .iter()
    .enumerate()
    {
        let meta = Meta {
            size: CanvasSize::new(dims.0, dims.1),
            layers: LayerStack::default(),
            note: None,
            painted: 3600 * (i as u64 + 1),
        };
        let pic = landscape(128, 96, i as f32);
        let path = folder.0.join(format!("{title}.icreate"));
        DocumentWriter::create(&path, &meta, &pic, Some(&pic))
            .unwrap()
            .finish()
            .unwrap();
        std::thread::sleep(Duration::from_millis(5));
    }
    folder
}

#[test]
fn everything_is_large_enough_for_a_finger() {
    for (size, suffix) in [((1280, 800), ""), ((800, 1280), "-upright")] {
        for hand in [Hand::Right, Hand::Left] {
            let tag = format!("{size:?} {hand:?}");
            let mut s = Screen::new(size, Some(hand));
            s.check_targets_min_48(&format!("canvas {tag}"));
            if hand == Hand::Right {
                s.shot(&format!("tablet-canvas{suffix}"));
            } else if size == (1280, 800) {
                s.shot("tablet-canvas-left");
            }

            // Menu panel
            s.tap("menu");
            s.check_targets_min_48(&format!("menu {tag}"));
            if hand == Hand::Right {
                s.shot(&format!("tablet-menu{suffix}"));
            }
            s.tap("close panel");

            // Brushes panel (Choose & Adjust)
            s.tap("brush");
            s.check_targets_min_48(&format!("brushes choose {tag}"));
            if hand == Hand::Right {
                s.shot(&format!("tablet-brushes{suffix}"));
            }
            s.tap("adjust tab");
            s.check_targets_min_48(&format!("brushes adjust {tag}"));
            if hand == Hand::Right && size == (1280, 800) {
                s.shot("tablet-brushes-adjust");
            }
            s.tap("close panel");

            // Colour panel
            s.tap("color");
            s.check_targets_min_48(&format!("color {tag}"));
            if hand == Hand::Right {
                s.shot(&format!("tablet-colors{suffix}"));
            }
            s.tap("close panel");

            // Layers panel
            let second = s.layers.add().unwrap();
            s.layers.get_mut(second).unwrap().opacity = 0.6;
            s.tap("layers");
            s.check_targets_min_48(&format!("layers {tag}"));
            if hand == Hand::Right {
                s.shot(&format!("tablet-layers{suffix}"));
            }
            s.tap("close panel");

            // Stroke panel (tap Size tile)
            s.tap("size");
            s.check_targets_min_48(&format!("stroke {tag}"));
            if hand == Hand::Right {
                s.shot(&format!("tablet-stroke{suffix}"));
            }
            s.tap("close panel");

            // New canvas form
            s.tap("menu");
            s.tap("new canvas");
            s.check_targets_min_48(&format!("new canvas {tag}"));
            if hand == Hand::Right {
                s.shot(&format!("tablet-new-canvas{suffix}"));
            }
            s.tap("cancel new canvas");
        }
    }

    // Gallery & brush page in both orientations
    let folder = sample_gallery("sizes");
    for (size, suffix) in [((1280, 800), ""), ((800, 1280), "-upright")] {
        let mut s = Screen::with_gallery(&folder.0, size, Hand::Right);
        s.open_doc = Some(folder.0.join("Evening.icreate"));
        s.settle();
        assert!(
            s.ui.find("back").is_some(),
            "Home should offer Back/Canvas when a doc is open"
        );
        s.check_targets_min_48(&format!("gallery top {size:?}"));
        s.shot(&format!("tablet-gallery-top{suffix}"));

        s.tap_gallery("Artworks");
        assert!(
            s.ui.find("back").is_some(),
            "Artworks should offer Back/Canvas when a doc is open"
        );
        s.check_targets_min_48(&format!("gallery all {size:?}"));
        s.shot(&format!("tablet-gallery-all{suffix}"));

        s.tap_gallery("Brushes");
        s.check_targets_min_48(&format!("brush page {size:?}"));
        if size == (800, 1280) {
            s.shot("tablet-brushes-page-upright");
            s.tap_gallery("raise sheet");
            s.check_targets_min_48("brush page upright raised");
            s.shot("tablet-brushes-upright-raised");
        } else {
            s.shot("tablet-brushes-page");
        }
    }

    // Empty gallery with "Bring brushes from another app"
    let empty_name = format!("i-create-{}-tablet-empty", std::process::id());
    let empty = Folder(std::env::temp_dir().join(empty_name));
    let mut s = Screen::with_gallery(&empty.0, (1280, 800), Hand::Right);
    s.check_targets_min_48("empty gallery");
    s.shot("tablet-gallery-empty");
    assert!(s.ui.find("bring brushes").is_some());
    s.tap_gallery("bring brushes");
    assert!(s.ui.find("brush name").is_some());
}

#[test]
fn the_drawing_side_stays_free() {
    for size in [(1280, 800), (800, 1280)] {
        let right = Screen::new(size, Some(Hand::Right));
        for (name, _, max) in right.ui.targets() {
            assert!(
                max.x <= 388.5,
                "right-hand {size:?}: '{name}' extends to x={}",
                max.x
            );
        }
        let left = Screen::new(size, Some(Hand::Left));
        for (name, min, _) in left.ui.targets() {
            assert!(
                min.x >= size.0 as f32 - 388.5,
                "left-hand {size:?}: '{name}' extends to x={}",
                min.x
            );
        }
    }
}

#[test]
fn controls_do_the_same_as_on_the_desktop() {
    let mut s = Screen::new((1280, 800), Some(Hand::Right));
    assert_eq!(s.tap("undo"), [CanvasOp::Undo]);
    assert_eq!(s.tap("redo"), [CanvasOp::Redo]);

    s.tap("eraser");
    assert_eq!(s.app.mode(), ToolMode::Erase);
    s.tap("eraser");
    assert_eq!(s.app.mode(), ToolMode::Paint);

    s.tap("picker");
    assert_eq!(s.app.mode(), ToolMode::Pick);
    s.tap("picker");
    assert_eq!(s.app.mode(), ToolMode::Paint);

    s.tap("eraser");
    s.tap("brush");
    assert_eq!(s.app.mode(), ToolMode::Paint);
    assert!(s.ui.find("choose tab").is_none());

    for (cell, marker) in [
        ("menu", "open"),
        ("brush", "choose tab"),
        ("layers", "add layer"),
        ("size", "size slider"),
    ] {
        s.tap(cell);
        assert!(s.ui.find(marker).is_some(), "{cell} did not open panel");
        s.tap(cell);
        assert!(
            s.ui.find(marker).is_none(),
            "second tap on {cell} did not close"
        );
    }
}

#[test]
fn sliding_changes_size_and_opacity() {
    let mut s = Screen::new((1280, 800), Some(Hand::Right));
    s.app.active_brush_mut().size = 24.0;
    s.run();
    let size_pos = s.ui.find("size").unwrap();

    // Moving 64 up (8 dead zone + 56 doubling) doubles the size to 48 px.
    assert!(s.touch(Tool::Finger, 1, Phase::Down, size_pos, 0));
    assert_eq!(
        s.app.active_brush().size,
        24.0,
        "touch alone changes nothing"
    );
    // Leaving the tile horizontally is fine.
    assert!(s.touch(
        Tool::Finger,
        1,
        Phase::Move,
        size_pos + Vec2::new(120.0, -64.0),
        30
    ));
    s.shot("tablet-bubble");
    assert_eq!(s.app.active_brush().size, 48.0);
    assert!(s.touch(
        Tool::Finger,
        1,
        Phase::Up,
        size_pos + Vec2::new(120.0, -64.0),
        60
    ));
    assert_eq!(s.app.active_brush().size, 48.0);
    assert!(
        s.ui.find("size slider").is_none(),
        "a slide does not open Stroke"
    );

    // Opacity slide: 48 down = 40 effective => -20%.
    s.app.active_brush_mut().opacity = 1.0;
    s.run();
    let op_pos = s.ui.find("opacity").unwrap();
    s.touch(Tool::Finger, 1, Phase::Down, op_pos, 100);
    s.touch(
        Tool::Finger,
        1,
        Phase::Move,
        op_pos + Vec2::new(0.0, 48.0),
        130,
    );
    s.touch(
        Tool::Finger,
        1,
        Phase::Up,
        op_pos + Vec2::new(0.0, 48.0),
        160,
    );
    assert!((s.app.active_brush().opacity - 0.80).abs() < 0.01);

    // Stabilizer slide: 8 dead zone + 60 = 6 steps, for whichever brush is in use.
    assert_eq!(s.app.stabilizer, 0.0);
    let pos = s.ui.find("stabilizer").unwrap();
    s.touch(Tool::Finger, 1, Phase::Down, pos, 170);
    let up = pos - Vec2::new(0.0, 68.0);
    s.touch(Tool::Finger, 1, Phase::Move, up, 180);
    s.shot("tablet-bubble-stabilizer");
    s.touch(Tool::Finger, 1, Phase::Up, up, 190);
    assert!((s.app.stabilizer - 0.3).abs() < 1e-4);
    s.app.shelf.choose_next();
    assert!((s.app.stabilizer - 0.3).abs() < 1e-4);
    s.app.shelf.choose(0);
    s.run();

    // Eraser keeps its own size.
    s.tap("eraser");
    let eraser_before = s.app.active_brush().size;
    s.touch(Tool::Finger, 1, Phase::Down, size_pos, 200);
    s.touch(
        Tool::Finger,
        1,
        Phase::Move,
        size_pos + Vec2::new(0.0, -64.0),
        230,
    );
    s.touch(
        Tool::Finger,
        1,
        Phase::Up,
        size_pos + Vec2::new(0.0, -64.0),
        260,
    );
    assert!((s.app.active_brush().size - eraser_before * 2.0).abs() < 1.0);
    s.tap("eraser");
    assert_eq!(s.app.active_brush().size, 48.0);
}

#[test]
fn a_resting_thumb_can_still_slide() {
    let mut s = Screen::new((1280, 800), Some(Hand::Right));
    s.app.active_brush_mut().size = 20.0;
    s.run();
    let size_pos = s.ui.find("size").unwrap();
    s.touch(Tool::Finger, 1, Phase::Down, size_pos, 0);
    std::thread::sleep(Duration::from_millis(900));
    s.run();
    s.touch(
        Tool::Finger,
        1,
        Phase::Move,
        size_pos + Vec2::new(0.0, -64.0),
        950,
    );
    assert_eq!(s.app.active_brush().size, 40.0);
    s.touch(
        Tool::Finger,
        1,
        Phase::Up,
        size_pos + Vec2::new(0.0, -64.0),
        980,
    );

    // Also for a slider inside a panel (egui's max_click_duration = INFINITY keeps it alive).
    s.tap("size");
    let slider = s.ui.find("opacity slider").unwrap();
    s.touch(Tool::Finger, 2, Phase::Down, slider, 1000);
    std::thread::sleep(Duration::from_millis(900));
    s.run();
    let before = s.app.active_brush().opacity;
    s.touch(
        Tool::Finger,
        2,
        Phase::Move,
        slider - Vec2::new(80.0, 0.0),
        1950,
    );
    assert!(s.app.active_brush().opacity < before - 0.1);
    s.touch(
        Tool::Finger,
        2,
        Phase::Up,
        slider - Vec2::new(80.0, 0.0),
        1980,
    );
}

#[test]
fn a_cancelled_slide_restores_the_value() {
    let mut s = Screen::new((1280, 800), Some(Hand::Right));
    s.app.active_brush_mut().size = 24.0;
    s.run();
    let size_pos = s.ui.find("size").unwrap();

    // Cancelled by Phase::Cancel
    s.touch(Tool::Finger, 1, Phase::Down, size_pos, 0);
    s.touch(
        Tool::Finger,
        1,
        Phase::Move,
        size_pos + Vec2::new(0.0, -64.0),
        20,
    );
    assert_eq!(s.app.active_brush().size, 48.0);
    s.touch(
        Tool::Finger,
        1,
        Phase::Cancel,
        size_pos + Vec2::new(0.0, -64.0),
        40,
    );
    assert_eq!(s.app.active_brush().size, 24.0);

    // Cancelled by release_pointers
    s.touch(Tool::Finger, 2, Phase::Down, size_pos, 100);
    s.touch(
        Tool::Finger,
        2,
        Phase::Move,
        size_pos + Vec2::new(0.0, -64.0),
        120,
    );
    assert_eq!(s.app.active_brush().size, 48.0);
    s.ui.release_pointers();
    s.run();
    assert_eq!(s.app.active_brush().size, 24.0);
}

#[test]
fn a_long_press_clicks_nothing() {
    let mut s = Screen::new((1280, 800), Some(Hand::Right));
    s.tap("layers");
    let clear = s.ui.find("clear").unwrap();
    s.touch(Tool::Finger, 1, Phase::Down, clear, 0);
    s.touch(Tool::Finger, 1, Phase::Up, clear, 1200);
    assert_eq!(s.app.take_ops(), [], "1.2 s press must not clear the layer");
}

#[test]
fn the_first_stroke_closes_a_panel_and_is_painted() {
    let mut s = Screen::new((1280, 800), Some(Hand::Right));
    s.tap("layers");
    assert!(s.ui.find("add layer").is_some());

    // Pen stroke on the free canvas area closes the unpinned panel AND begins painting.
    let canvas = Vec2::new(900.0, 500.0);
    let t = s.now_ms + 500;
    assert!(!s.touch(Tool::Pen, 9, Phase::Down, canvas, t));
    let ops = s.app.take_ops();
    assert!(
        ops.iter().any(|op| matches!(op, CanvasOp::Begin(_))),
        "first stroke must be painted: {ops:?}"
    );
    assert!(
        s.ui.find("add layer").is_none(),
        "unpinned panel must close"
    );
    s.touch(Tool::Pen, 9, Phase::Up, canvas, t + 20);
    s.app.take_ops();

    // A quick dot within one run also closes the panel.
    s.tap("layers");
    assert!(s.ui.find("add layer").is_some());
    let t = s.now_ms + 500;
    s.now_ms = t + 10;
    let down = InputSample {
        pointer_id: 9,
        tool: Tool::Pen,
        phase: Phase::Down,
        button: PointerButton::Primary,
        pos: canvas,
        pressure: 1.0,
        tilt: 0.0,
        azimuth: 0.0,
        timestamp: Duration::from_millis(t),
    };
    let up = InputSample {
        phase: Phase::Up,
        timestamp: Duration::from_millis(t + 10),
        ..down
    };
    assert!(!s.ui.pointer(&down, false));
    s.app.handle(InputEvent::Pointer(down));
    assert!(!s.ui.pointer(&up, s.app.is_drawing()));
    s.app.handle(InputEvent::Pointer(up));
    s.run();
    assert!(s.ui.find("add layer").is_none());

    // A pinned panel stays open across strokes.
    s.tap("layers");
    s.tap("pin");
    let t = s.now_ms + 500;
    assert!(!s.touch(Tool::Pen, 9, Phase::Down, canvas, t));
    assert!(!s.touch(Tool::Pen, 9, Phase::Up, canvas, t + 20));
    assert!(
        s.ui.find("add layer").is_some(),
        "pinned panel must stay open"
    );
}

#[test]
fn a_pinch_or_a_pick_leaves_the_panel_open() {
    let mut s = Screen::new((1280, 800), Some(Hand::Right));
    s.tap("layers");
    assert!(s.ui.find("add layer").is_some());

    // Two-finger pinch before any pen was seen leaves the panel open.
    s.touch(Tool::Finger, 1, Phase::Down, Vec2::new(700.0, 400.0), 10);
    s.touch(Tool::Finger, 2, Phase::Down, Vec2::new(900.0, 400.0), 20);
    s.touch(Tool::Finger, 2, Phase::Move, Vec2::new(960.0, 400.0), 50);
    s.touch(Tool::Finger, 1, Phase::Up, Vec2::new(700.0, 400.0), 80);
    s.touch(Tool::Finger, 2, Phase::Up, Vec2::new(960.0, 400.0), 90);
    assert!(
        s.ui.find("add layer").is_some(),
        "pinch must not close panel"
    );

    // Picking a colour leaves the panel open.
    s.tap("picker");
    s.touch(Tool::Pen, 9, Phase::Down, Vec2::new(800.0, 500.0), 200);
    s.touch(Tool::Pen, 9, Phase::Up, Vec2::new(800.0, 500.0), 220);
    assert!(
        s.ui.find("add layer").is_some(),
        "picking must not close panel"
    );
}

#[test]
fn palms_press_nothing_near_the_pen() {
    for hand in [Hand::Right, Hand::Left] {
        let mut s = Screen::new((1280, 800), Some(hand));
        s.tap("layers");
        let add = s.ui.find("add layer").unwrap();
        let eraser = s.ui.find("eraser").unwrap();

        // Pen hovers near the canvas.
        let t = s.now_ms + 500;
        let pen_near = Vec2::new(640.0, 400.0);
        s.touch(Tool::Pen, 9, Phase::Hover, pen_near, t);

        // Finger on a panel within 300 ms is ignored as a palm.
        assert!(s.touch(Tool::Finger, 1, Phase::Down, add, t + 150));
        assert!(s.touch(Tool::Finger, 1, Phase::Up, add, t + 170));
        assert_eq!(s.app.take_ops(), [], "{hand:?}: panel finger within 300 ms");

        // After 400 ms it works again.
        assert!(s.touch(Tool::Finger, 2, Phase::Down, add, t + 410));
        assert!(s.touch(Tool::Finger, 2, Phase::Up, add, t + 430));
        assert_eq!(s.app.take_ops(), [CanvasOp::Layer(LayerOp::Add)]);

        // On the strip: pen on the free side of the strip (nib closer to free edge than finger,
        // and above finger) => finger is beyond and below nib => rejected as palm.
        let nib_before_strip = match hand {
            Hand::Right => Vec2::new(eraser.x - 10.0, eraser.y - 10.0),
            Hand::Left => Vec2::new(eraser.x + 10.0, eraser.y - 10.0),
        };
        s.touch(Tool::Pen, 9, Phase::Hover, nib_before_strip, t + 1000);
        assert!(s.touch(Tool::Finger, 3, Phase::Down, eraser, t + 1100));
        assert!(s.touch(Tool::Finger, 3, Phase::Up, eraser, t + 1120));
        assert_eq!(s.app.mode(), ToolMode::Paint, "{hand:?}: palm on strip");

        // Thumb on the free side of the nib keeps working even within 300 ms!
        let nib_on_drawing_side = match hand {
            Hand::Right => Vec2::new(eraser.x + 80.0, eraser.y),
            Hand::Left => Vec2::new(eraser.x - 80.0, eraser.y),
        };
        s.touch(Tool::Pen, 9, Phase::Hover, nib_on_drawing_side, t + 1200);
        assert!(s.touch(Tool::Finger, 4, Phase::Down, eraser, t + 1250));
        assert!(s.touch(Tool::Finger, 4, Phase::Up, eraser, t + 1270));
        assert_eq!(
            s.app.mode(),
            ToolMode::Erase,
            "{hand:?}: thumb on free side"
        );
    }
}

#[test]
fn the_pen_takes_over_from_a_palm() {
    let mut s = Screen::new((1280, 800), Some(Hand::Right));
    s.tap("layers");
    let add = s.ui.find("add layer").unwrap();
    let row = add + Vec2::new(40.0, 110.0);

    // Finger rests on the layer list.
    assert!(s.touch(Tool::Finger, 1, Phase::Down, row, 0));
    // Pen taps "add layer" while finger is still down.
    assert!(s.touch(Tool::Pen, 9, Phase::Down, add, 50));
    assert!(s.touch(Tool::Pen, 9, Phase::Up, add, 80));
    assert_eq!(s.app.take_ops(), [CanvasOp::Layer(LayerOp::Add)]);
    // Finger lifting later does nothing.
    assert!(s.touch(Tool::Finger, 1, Phase::Up, row, 120));
    assert_eq!(s.app.take_ops(), []);
}

#[test]
fn other_fingers_paint_while_the_strip_is_held() {
    let mut s = Screen::new((1280, 800), Some(Hand::Right));
    let size_pos = s.ui.find("size").unwrap();
    assert!(s.touch(Tool::Finger, 1, Phase::Down, size_pos, 0));
    // Pen starts a stroke on the canvas while thumb holds Size tile.
    let canvas = Vec2::new(700.0, 400.0);
    assert!(!s.touch(Tool::Pen, 9, Phase::Down, canvas, 20));
    assert!(s.app.is_drawing());
    assert!(!s.touch(Tool::Pen, 9, Phase::Up, canvas + Vec2::new(40.0, 0.0), 40));
    assert!(!s.app.is_drawing());
    let ops = s.app.take_ops();
    assert!(ops.iter().any(|op| matches!(op, CanvasOp::Begin(_))));
    assert!(ops.iter().any(|op| matches!(op, CanvasOp::End)));
}

#[test]
fn the_hand_is_asked_once() {
    // Choice
    let mut s = Screen::new((1280, 800), None);
    assert!(s.ui.find("left hand").is_some());
    s.shot("tablet-hand-card");
    s.tap("left hand");
    assert!(s.ui.find("left hand").is_none());
    let saved = s.ui.take_tablet_changes().unwrap();
    assert_eq!(saved.hand, Some(Hand::Left));

    // Back defaults to right-handed
    let mut s = Screen::new((1280, 800), None);
    assert!(s.ui.go_back());
    s.run();
    assert!(s.ui.find("left hand").is_none());
    assert_eq!(s.ui.take_tablet_changes().unwrap().hand, Some(Hand::Right));

    // Stroke defaults to right-handed
    let mut s = Screen::new((1280, 800), None);
    s.touch(Tool::Pen, 9, Phase::Down, Vec2::new(900.0, 700.0), 10);
    s.touch(Tool::Pen, 9, Phase::Up, Vec2::new(900.0, 700.0), 20);
    assert!(s.ui.find("left hand").is_none());
    assert_eq!(s.ui.take_tablet_changes().unwrap().hand, Some(Hand::Right));
}

impl Screen {
    /// Do to the canvas what the engine would do.
    fn work(&mut self) -> Vec<CanvasOp> {
        let ops = self.app.take_ops();
        let Renderer { gpu, canvas, .. } = &mut self.renderer;
        for op in &ops {
            match op {
                CanvasOp::Begin(paint) => canvas.begin_stroke(gpu, paint.clone()),
                CanvasOp::Dabs(dabs) => canvas.add_dabs(dabs),
                CanvasOp::End => canvas.end_stroke(gpu),
                CanvasOp::Select { around, how } => {
                    let new = Selection::polygon(canvas.size(), around);
                    let old = canvas.selection().cloned();
                    let new = Selection::combine(old.as_deref(), new.as_ref(), *how);
                    canvas.select(gpu, new);
                }
                CanvasOp::Selection(SelectionOp::Nothing) => canvas.select(gpu, None),
                CanvasOp::Lift => {
                    let lifted = canvas.begin_move(gpu).map_err(|_| "nothing");
                    self.app.lifted(lifted);
                }
                CanvasOp::Place => canvas.end_move(gpu, true),
                CanvasOp::PutBack => canvas.end_move(gpu, false),
                _ => {}
            }
            canvas.flush_stroke(gpu);
        }
        self.app.has_selection = canvas.selection().is_some();
        canvas.set_marks(gpu, &self.app.marks(), 2.0);
        self.run();
        self.run();
        ops
    }

    fn drag(&mut self, points: &[Vec2]) {
        for (i, pos) in points.iter().enumerate() {
            let phase = if i == 0 { Phase::Down } else { Phase::Move };
            self.now_ms += 16;
            assert!(!self.touch(Tool::Pen, 9, phase, *pos, self.now_ms));
        }
        self.now_ms += 16;
        let last = points[points.len() - 1];
        self.touch(Tool::Pen, 9, Phase::Up, last, self.now_ms);
        // Fingers are taken for a palm right after the pen.
        self.now_ms += 2000;
    }
}

#[test]
fn tools_can_be_reached_and_used() {
    for (size, suffix) in [((1280, 800), ""), ((800, 1280), "-upright")] {
        for hand in [Hand::Right, Hand::Left] {
            let at =
                |x: f32, y: f32| Vec2::new(size.0 as f32, size.1 as f32) * 0.5 + Vec2::new(x, y);
            let show = |s: &mut Screen, what: &str| {
                s.check_targets_min_48(&format!("{what} {size:?} {hand:?}"));
                for (name, min, max) in s.ui.targets() {
                    let fits = min.x >= 0.0 && max.x <= size.0 as f32 && max.y <= size.1 as f32;
                    assert!(fits, "{what} {size:?} {hand:?}: {name} is off the screen");
                }
                if hand == Hand::Right {
                    s.shot(&format!("tablet-{what}{suffix}"));
                }
            };
            let mut s = Screen::new(size, Some(hand));
            s.app.active_brush_mut().size = 60.0;
            s.drag(&[at(-150.0, -100.0), at(0.0, 60.0), at(150.0, -100.0)]);
            s.work();

            s.tap("tools");
            show(&mut s, "tools");
            s.tap("mirror view");
            assert!(s.app.view.mirrored);
            s.tap("mirror view");
            assert_eq!(
                s.tap("flip canvas over"),
                [CanvasOp::Layer(LayerOp::Flip { vertical: true })]
            );
            s.tap("tool lasso");
            assert_eq!(s.app.mode(), ToolMode::Lasso);
            assert_eq!(s.ui.find("tool lasso"), None, "the panel closes");
            s.drag(&[
                at(-200.0, -160.0),
                at(200.0, -160.0),
                at(120.0, 60.0),
                at(-60.0, 100.0),
            ]);
            assert!(matches!(
                s.work()[..],
                [CanvasOp::Select {
                    how: Combine::Replace,
                    ..
                }]
            ));
            assert!(s.app.has_selection);
            show(&mut s, "selected");
            s.tap("select less");
            assert_eq!(s.app.combine, Combine::Subtract);
            for (name, op) in [
                ("invert", SelectionOp::Invert),
                ("copy selected", SelectionOp::Copy),
                ("cut selected", SelectionOp::Cut),
                ("delete selected", SelectionOp::Erase),
            ] {
                assert_eq!(s.tap(name), [CanvasOp::Selection(op)], "{name}");
            }
            assert!(matches!(
                s.tap("fill selected")[..],
                [CanvasOp::FillSelected(_)]
            ));

            // Painting goes on inside the selection.
            s.tap("brush");
            assert_eq!(s.app.mode(), ToolMode::Paint);
            show(&mut s, "paint-selected");
            s.tap("edit selection");
            assert_eq!(s.app.mode(), ToolMode::Lasso);

            let pos = s.ui.find("move selected").unwrap();
            s.touch(Tool::Finger, 1, Phase::Down, pos, s.now_ms + 500);
            s.touch(Tool::Finger, 1, Phase::Up, pos, s.now_ms + 40);
            assert_eq!(s.work(), [CanvasOp::Lift]);
            assert!(s.app.moving().is_some());
            s.tap("turn");
            s.work();
            show(&mut s, "moving");
            assert_eq!(s.tap("confirm"), [CanvasOp::Place]);
            assert_eq!(s.app.mode(), ToolMode::Paint);

            for tool in ["tool wand", "tool fill", "tool lasso fill", "tool liquify"] {
                s.tap("tools");
                s.tap(tool);
                show(&mut s, &tool.replace(' ', "-"));
            }
        }
    }
}

#[test]
fn any_brush_can_erase() {
    let mut s = Screen::new((1280, 800), Some(Hand::Right));
    let painting = s.app.shelf.brush().clone();
    s.tap("brush");
    s.tap("erase tab");
    assert_eq!(s.app.mode(), ToolMode::Erase);
    assert_eq!(s.app.shelf.own_index(OwnBrush::Eraser), None);
    s.check_targets_min_48("eraser brushes");
    s.shot("tablet-eraser-brushes");
    let name = s.app.shelf.brushes()[2].1.name.clone();
    s.app.shelf.choose_own(OwnBrush::Eraser, Some(2));
    s.run();
    assert_eq!(s.app.active_brush().name, name);
    s.tap("adjust tab");
    s.check_targets_min_48("eraser settings");
    s.shot("tablet-eraser-settings");
    s.app.active_brush_mut().size = 77.0;
    s.tap("paint tab");
    assert_eq!(s.app.active_brush(), &painting);
    s.tap("close panel");
    s.tap("eraser");
    s.tap("size");
    s.check_targets_min_48("eraser stroke");
    s.shot("tablet-eraser-stroke");
    s.tap("eraser brush");
    assert!(s.ui.find("erase tab").is_some());
}
