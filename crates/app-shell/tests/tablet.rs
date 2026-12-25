//! Integration tests and screenshots for the tablet interface.

use app_shell::{
    App, AppUi, BrushPreviews, CanvasOp, Copying, FileRequest, Gallery, GalleryInfo, Hand, Handles,
    InputEvent, Interface, LayerOp, OwnBrush, PictureKey, Placement, SelectionOp, StatsInfo,
    Summary, TabletSettings, ToolMode, UiInfo,
};
use core_engine::{
    CanvasSize, Combine, InputSample, LayerStack, Phase, PointerButton, Selection, Tool,
};
use document_io::{DocumentWriter, Meta, Picture};
use glam::Vec2;
use gpu_renderer::{GpuContext, LoadedPicture, Renderer, TileBudget, wgpu};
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
    undo_steps: usize,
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
            undo_steps: 3,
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
            undo_steps: self.undo_steps,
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
            "{name} not clickable at {pos} on {:?}",
            self.size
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
            "{name} not clickable at {pos} on {:?}",
            self.size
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
fn a_picture_can_be_added_and_placed() {
    let sizes = [
        ((1280, 800), ""),
        ((800, 1280), "-upright"),
        ((1024, 520), "-low"),
        ((420, 900), "-narrow"),
    ];
    for (size, suffix) in sizes {
        let mut s = Screen::new(size, Some(Hand::Right));
        s.tap("menu");
        s.check_targets_min_48("menu with pictures");
        s.shot(&format!("tablet-picture-menu{suffix}"));
        // On low screens the list has to be moved first.
        let entry = s.ui.find("add picture").unwrap();
        if entry.y < size.1 as f32 - 30.0 {
            s.tap("add picture");
            assert_eq!(s.app.take_file_requests(), [FileRequest::AddPicture]);
            assert!(s.ui.find("close panel").is_none(), "the menu is still open");
        } else {
            s.tap("close panel");
        }

        s.layers.add();
        s.layers.add();
        s.tap("layers");
        s.check_targets_min_48("layers with pictures");
        s.shot(&format!("tablet-picture-layers{suffix}"));
        // The active layer comes first where only one fits.
        if size.1 > 600 {
            s.tap("picture layer");
            assert_eq!(s.app.take_file_requests(), [FileRequest::AddPicture]);
        }

        let (width, height) = (1200, 1600);
        let picture = landscape(width, height, 1.0);
        let gpu = &s.renderer.gpu;
        let picture = LoadedPicture::new(gpu, width, height, &picture.rgba).unwrap();
        let start = Placement::fitted(Vec2::new(1200.0, 1600.0), 1.0, CanvasSize::new(1024, 1024));
        let canvas = &mut s.renderer.canvas;
        canvas
            .begin_picture(gpu, &picture, "Holiday", start.change())
            .unwrap();
        s.app.place_picture(start);
        s.layers = canvas.layers().clone();
        canvas.flush_move(gpu);
        canvas.set_marks(gpu, &s.app.marks(), 1.5);
        s.ui.invalidate();
        s.settle();
        assert!(s.ui.find("close panel").is_none(), "in the way");
        s.check_targets_min_48("placing a picture");
        s.shot(&format!("tablet-picture-placing{suffix}"));
        assert_eq!(s.tap("abandon"), [CanvasOp::PutBack]);
        assert_eq!(s.app.mode(), ToolMode::Paint);
    }
}

#[test]
fn a_picture_can_be_distorted_on_every_screen() {
    for (size, name) in [
        ((1280, 800), "wide"),
        ((800, 1280), "upright"),
        ((1280, 560), "low"),
        ((640, 360), "tiny"),
        ((480, 900), "narrow"),
        ((360, 780), "phone"),
    ] {
        for hand in [Hand::Right, Hand::Left] {
            let mut s = Screen::new(size, Some(hand));
            let picture = landscape(600, 450, 1.0);
            let gpu = &s.renderer.gpu;
            let picture = LoadedPicture::new(gpu, 600, 450, &picture.rgba).unwrap();
            let start =
                Placement::fitted(Vec2::new(600.0, 450.0), 1.0, CanvasSize::new(1024, 1024));
            let canvas = &mut s.renderer.canvas;
            canvas
                .begin_picture(gpu, &picture, "Holiday", start.change())
                .unwrap();
            s.app.place_picture(start);
            s.layers = canvas.layers().clone();
            let show = |s: &mut Screen, what: &str| {
                let canvas = &mut s.renderer.canvas;
                canvas.set_move(s.app.moving().unwrap().placed());
                canvas.flush_move(&s.renderer.gpu);
                canvas.set_marks(&s.renderer.gpu, &s.app.marks(), 1.5);
                s.ui.invalidate();
                s.settle();
                let context = format!("{what} {name} {hand:?}");
                s.check_targets_min_48(&context);
                let targets = s.ui.targets();
                let names = [
                    "handles move",
                    "handles distort",
                    "handles warp",
                    "flip",
                    "flip over",
                    "turn",
                    "reset move",
                    "abandon",
                    "confirm",
                ];
                for wanted in names {
                    let found = targets.iter().find(|(name, ..)| name == wanted);
                    let (_, min, max) = found.unwrap_or_else(|| panic!("{context}: no {wanted}"));
                    let fits = min.cmpge(Vec2::ZERO).all()
                        && max.x <= size.0 as f32
                        && max.y <= size.1 as f32;
                    assert!(fits, "{context}: {wanted} is off the screen");
                    for (other, b_min, b_max) in &targets {
                        let apart = max.cmple(b_min + 0.5) | b_max.cmple(min + 0.5);
                        // The buttons at the side reach far down on such screens.
                        let fine = apart.any() || other == wanted || size.1 < 400 || size.0 < 400;
                        assert!(fine, "{context}: {wanted} is under {other}");
                    }
                }
                if hand == Hand::Right {
                    s.shot(&format!("tablet-{what}-{name}"));
                }
            };
            show(&mut s, "move");
            if size.0 < 400 {
                // The picture is below the buttons, unless one moves the view.
                continue;
            }
            for (handles, name, grab, by) in [
                (Handles::Distort, "distort", 1, Vec2::new(-20.0, 40.0)),
                (Handles::Warp, "warp", 6, Vec2::new(15.0, -30.0)),
            ] {
                s.tap(&format!("handles {name}"));
                assert_eq!(s.app.moving().unwrap().handles(), handles);
                let marks = s.app.marks().into_iter().filter(|m| m.from == m.to);
                let at = marks.step_by(2).nth(grab).unwrap().from;
                let before = s.app.moving().unwrap().placed();
                let from = s.app.view.to_screen(at) + Vec2::new(2.0, 2.0);
                s.app.finger_paint = app_shell::FingerPaint::Always;
                s.now_ms += 1000;
                for (phase, pos) in [
                    (Phase::Down, from),
                    (Phase::Move, from + by * 0.5),
                    (Phase::Move, from + by),
                    (Phase::Up, from + by),
                ] {
                    s.now_ms += 300;
                    s.touch(Tool::Finger, 1, phase, pos, s.now_ms);
                }
                assert_ne!(s.app.moving().unwrap().placed(), before, "{name}");
                s.app.take_ops();
                show(&mut s, name);
            }
            for button in ["flip", "flip over", "turn"] {
                let before = s.app.moving().unwrap().placed();
                s.tap(button);
                assert_ne!(s.app.moving().unwrap().placed(), before);
            }
            s.tap("reset move");
            assert_eq!(s.app.moving().unwrap().placed(), start.placed());
            assert_eq!(s.tap("abandon"), [CanvasOp::PutBack]);
        }
    }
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
    /// Swipe the panel until all of something can be reached, as it can be further down than
    /// there is room for.
    fn scroll_to(&mut self, name: &str) {
        let height = self.size.1 as f32;
        for _ in 0..20 {
            let at = self.ui.find(name).unwrap_or_else(|| panic!("no {name}"));
            if at.y < height - 45.0 {
                return;
            }
            let (top, low) = (height * 0.5, height * 0.75);
            self.now_ms += 500;
            for (i, y) in [low, low - 30.0, top].into_iter().enumerate() {
                let phase = if i == 0 { Phase::Down } else { Phase::Move };
                self.now_ms += 16;
                self.touch(Tool::Finger, 1, phase, Vec2::new(at.x, y), self.now_ms);
            }
            self.now_ms += 200;
            self.touch(
                Tool::Finger,
                1,
                Phase::Up,
                Vec2::new(at.x, top),
                self.now_ms,
            );
            self.settle();
        }
        panic!(
            "{name} is out of reach at {:?}: {:?}",
            self.size,
            self.ui.find(name)
        );
    }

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
                CanvasOp::FrameSelection => {
                    self.app.frame(canvas.selection().map(|s| s.bounds()));
                }
                CanvasOp::Adjust => {
                    let ready = canvas.begin_adjust(gpu).map_err(|_| "nothing");
                    self.app.adjust_ready(ready);
                }
                CanvasOp::EndAdjust(adjustment) => {
                    canvas.set_adjust(adjustment.unwrap_or_default(), false);
                    canvas.end_adjust(gpu, adjustment.is_some());
                }
                CanvasOp::Gradient => {
                    let ready = canvas.begin_gradient(gpu).map_err(|_| "nowhere");
                    self.app.gradient_ready(ready);
                }
                CanvasOp::EndGradient(gradient) => {
                    gradient.iter().for_each(|g| canvas.set_gradient(g.clone()));
                    canvas.end_gradient(gpu, gradient.is_some());
                }
                _ => {}
            }
            canvas.flush_stroke(gpu);
        }
        if let Some(adjusting) = self.app.adjusting() {
            canvas.set_adjust(adjusting.adjustment, adjusting.original);
        }
        if let Some(gradient) = self.app.gradient_fill() {
            canvas.set_gradient(gradient);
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
            s.tap("canvas section");
            s.settle();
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
fn colours_can_be_adjusted_on_every_screen() {
    for (size, name) in [
        ((1280, 800), "wide"),
        ((800, 1280), "upright"),
        ((1280, 560), "low"),
        ((640, 360), "tiny"),
        ((480, 900), "narrow"),
    ] {
        for hand in [Hand::Right, Hand::Left] {
            let mut s = Screen::new(size, Some(hand));
            let middle = Vec2::new(size.0 as f32, size.1 as f32) * 0.5;
            s.app.active_brush_mut().size = 60.0;
            s.app.set_rgb([0.8, 0.3, 0.2]);
            let far = Vec2::new(60.0, 30.0);
            s.drag(&[middle - far, middle, middle + far]);
            s.work();
            s.app.act(app_shell::Action::UseTool(ToolMode::Adjust));
            assert_eq!(s.work(), [CanvasOp::Adjust]);
            let fits = |s: &Screen, what: &str| {
                let context = format!("adjust {what} {name} {hand:?}");
                s.check_targets_min_48(&context);
                let targets = s.ui.targets();
                let ours = |name: &str| {
                    let others = ["compare", "abandon", "confirm", "black and white"];
                    let ends = [" slider", " tab", " colours"];
                    others.contains(&name) || ends.iter().any(|end| name.ends_with(end))
                };
                for (i, (a, a_min, a_max)) in targets.iter().enumerate() {
                    let fits = a_min.cmpge(Vec2::ZERO).all()
                        && a_max.x <= size.0 as f32
                        && a_max.y <= size.1 as f32;
                    // On low screens, the settings of layers are scrolled to.
                    let scrolled = size.1 < 600 && !ours(a);
                    assert!(fits || scrolled, "{context}: {a} is off the screen");
                    for (b, b_min, b_max) in &targets[..i] {
                        let apart = a_max.cmple(b_min + 0.5) | b_max.cmple(a_min + 0.5);
                        let fine = apart.any() || !(ours(a) || ours(b));
                        assert!(fine, "{context}: {a} is under {b}");
                    }
                }
            };
            fits(&s, "alone");

            // One after the other, with a finger. The canvas stays where it is.
            let view = s.app.view;
            for (i, dial) in ["hue", "saturation", "brightness", "contrast", "warmth"]
                .into_iter()
                .enumerate()
            {
                if s.ui.find(&format!("{dial} tab")).is_some() {
                    s.tap(&format!("{dial} tab"));
                }
                let slider = s.ui.find(&format!("{dial} slider")).unwrap();
                s.now_ms += 500;
                let to = slider + Vec2::new(12.0 * (i + 1) as f32, 40.0);
                for (phase, pos) in [(Phase::Down, slider), (Phase::Move, to), (Phase::Up, to)] {
                    s.now_ms += 16;
                    assert!(s.touch(Tool::Finger, 1, phase, pos, s.now_ms));
                }
            }
            let a = s.app.adjusting().unwrap().adjustment;
            let values = [a.hue, a.saturation, a.brightness, a.contrast, a.warmth];
            assert!(values[1..].is_sorted_by(|a, b| a < b), "{values:?}");
            assert!(values.iter().all(|v| *v > 0.0 && v.fract() == 0.0));
            assert_eq!(s.app.view, view);
            s.work();
            if hand == Hand::Right {
                s.shot(&format!("tablet-adjust-{name}"));
            }

            // As it was, for as long as it is held.
            let compare = s.ui.find("compare").unwrap();
            s.now_ms += 500;
            s.touch(Tool::Finger, 1, Phase::Down, compare, s.now_ms);
            assert!(s.app.adjusting().unwrap().original);
            s.touch(Tool::Finger, 1, Phase::Up, compare, s.now_ms + 1500);
            s.now_ms += 1500;
            assert!(!s.app.adjusting().unwrap().original);

            s.tap("black and white");
            assert_eq!(s.app.adjusting().unwrap().adjustment.saturation, -100.0);
            s.tap("black and white");
            assert_eq!(s.app.adjusting().unwrap().adjustment.saturation, 0.0);
            s.tap("reset colours");
            assert!(s.app.adjusting().unwrap().adjustment.is_neutral());
            s.tap("invert colours");
            let negative = s.app.adjusting().unwrap().adjustment;
            assert!(negative.invert);

            // Beside an open panel.
            if size.0 > 600 {
                s.tap("layers");
                s.run();
                s.run();
                fits(&s, "beside layers");
                if hand == Hand::Right {
                    s.shot(&format!("tablet-adjust-{name}-layers"));
                }
                s.tap("close panel");
                s.run();
            }
            assert_eq!(s.tap("confirm"), [CanvasOp::EndAdjust(Some(negative))]);
            assert_eq!(s.app.mode(), ToolMode::Paint);
            // Undo does the same as Cancel, even in an artwork that was just opened.
            s.undo_steps = 0;
            for button in ["abandon", "undo"] {
                s.app.act(app_shell::Action::UseTool(ToolMode::Adjust));
                s.app.take_ops();
                s.app.adjust_ready(Ok(()));
                s.run();
                s.run();
                assert_eq!(s.tap(button), [CanvasOp::EndAdjust(None)]);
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

#[test]
fn the_canvas_can_be_cropped_and_resized() {
    let sizes = [
        ((1280, 800), ""),
        ((800, 1280), "-upright"),
        ((900, 480), "-low"),
    ];
    for (size, suffix) in sizes {
        for hand in [Hand::Right, Hand::Left] {
            let show = |s: &mut Screen, what: &str| {
                let what = format!("{what} {size:?} {hand:?}");
                s.check_targets_min_48(&what);
                for (name, min, max) in s.ui.targets() {
                    let fits = min.min_element() >= 0.0
                        && max.x <= size.0 as f32
                        && max.y <= size.1 as f32;
                    assert!(fits, "{what}: {name} is off the screen");
                }
            };
            let shot = |s: &mut Screen, what: &str| {
                if hand == Hand::Right {
                    s.shot(&format!("tablet-{what}{suffix}"));
                }
            };
            let mut s = Screen::new(size, Some(hand));
            s.app.active_brush_mut().size = 90.0;
            let middle = Vec2::new(size.0 as f32, size.1 as f32) * 0.5;
            s.drag(&[
                middle + Vec2::new(-120.0, -100.0),
                middle + Vec2::new(0.0, 60.0),
                middle + Vec2::new(120.0, -100.0),
            ]);
            s.work();
            s.ui.clear_notice();
            s.tap("tools");
            s.scroll_to("canvas section");
            s.tap("canvas section");
            s.settle();
            s.scroll_to("crop canvas");
            shot(&mut s, "tools-canvas");
            s.tap("crop canvas");
            assert_eq!(s.app.mode(), ToolMode::Crop);
            assert_eq!(s.ui.find("crop canvas"), None, "the panel closes");
            s.work();
            show(&mut s, "crop");
            // All handles can be reached beside the buttons.
            let handles = [0.0, 512.0, 1024.0].map(|y| [0.0, 512.0, 1024.0].map(|x| (x, y)));
            for (x, y) in handles.into_iter().flatten() {
                let pos = s.app.view.to_screen(Vec2::new(x, y));
                s.now_ms += 500;
                let taken = s.touch(Tool::Finger, 1, Phase::Down, pos, s.now_ms);
                assert!(!taken && s.app.is_drawing(), "{size:?}: {x} {y}");
                s.touch(Tool::Finger, 1, Phase::Up, pos, s.now_ms + 20);
            }

            // Smaller on one side, and larger on another.
            let to_screen = |s: &Screen, x, y| s.app.view.to_screen(Vec2::new(x, y));
            let (from, to) = (to_screen(&s, 0.0, 500.0), to_screen(&s, 300.0, 500.0));
            s.drag(&[from, to]);
            let (from, to) = (to_screen(&s, 1024.0, 512.0), to_screen(&s, 1150.0, 512.0));
            s.drag(&[from, to]);
            assert!(s.app.crop().unwrap().adds_room());
            s.work();
            show(&mut s, "crop");
            shot(&mut s, "crop");
            s.tap("crop 16:9");
            let CanvasSize { width, height } = s.app.crop().unwrap().size();
            assert_eq!((width, height), (1024, 576));
            s.tap("crop square");
            s.tap("crop reset");
            assert!(!s.app.crop().unwrap().is_changed());
            assert!(s.tap("abandon").is_empty() && s.app.crop().is_none());

            // With something selected.
            let around = [(200.0, 300.0), (700.0, 300.0), (500.0, 640.0)];
            let around = around.map(|(x, y)| to_screen(&s, x, y));
            s.app.set_mode(ToolMode::Lasso);
            s.drag(&around);
            s.work();
            s.app.set_mode(ToolMode::Crop);
            s.work();
            let chosen = s.app.crop().unwrap().size();
            assert!(chosen.width.abs_diff(500) < 5 && chosen.height.abs_diff(340) < 5);
            show(&mut s, "crop-selected");
            shot(&mut s, "crop-selected");
            s.tap("crop reset");
            assert_eq!(s.tap("crop selection"), [CanvasOp::FrameSelection]);
            s.app.set_mode(ToolMode::Crop);
            s.app
                .crop_mut()
                .unwrap()
                .set_shape(app_shell::CropShape::Sides(1, 1));
            s.app
                .crop_mut()
                .unwrap()
                .set_frame([glam::IVec2::new(-20, 0), glam::IVec2::new(80, 50)]);
            assert_eq!(
                s.tap("confirm"),
                [CanvasOp::Crop {
                    origin: glam::IVec2::new(-20, 0),
                    size: CanvasSize::new(100, 50),
                }]
            );

            s.work();
            s.app.asks_for_size = true;
            s.run();
            show(&mut s, "resize");
            s.tap("size 200");
            show(&mut s, "resize");
            shot(&mut s, "resize");
            assert_eq!(
                s.tap("resize"),
                [CanvasOp::Resize(CanvasSize::new(2048, 2048))]
            );
            assert_eq!(s.ui.find("resize"), None);
            // Back closes it.
            s.app.asks_for_size = true;
            s.run();
            assert!(s.ui.go_back());
            s.run();
            assert_eq!(s.ui.find("resize"), None);
        }
    }
}

#[test]
fn the_tool_bar_and_panels_leave_each_other_room() {
    let sizes = [(1280, 800), (800, 1280), (900, 480), (600, 960), (420, 900)];
    for size in sizes {
        for hand in [Hand::Right, Hand::Left] {
            for tool in [
                ToolMode::Lasso,
                ToolMode::Liquify,
                ToolMode::Crop,
                ToolMode::Move,
            ] {
                let mut s = Screen::new(size, Some(hand));
                let all = Selection::all(CanvasSize::new(1024, 1024));
                s.renderer.canvas.select(&s.renderer.gpu, Some(all));
                s.app.set_mode(tool);
                s.work();
                s.work();
                let ours = |name: &str| {
                    let ends = [" selected", " selection", "invert", "abandon", "confirm"];
                    let starts = ["crop ", "liquify ", "select ", "deselect", "handles "];
                    ends.iter().any(|end| name.ends_with(end))
                        || starts.iter().any(|start| name.starts_with(start))
                };
                let bar = |s: &Screen| {
                    let targets = s.ui.targets().into_iter();
                    let targets = targets.filter(|(name, ..)| ours(name));
                    targets
                        .map(|(_, min, max)| (min, max))
                        .reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)))
                };
                let alone = bar(&s);
                assert!(alone.is_some());
                s.tap("layers");
                let context = format!("{tool:?} {size:?} {hand:?}");
                s.check_targets_min_48(&context);
                let panel = s.ui.find("layer row").unwrap();
                if let Some((min, max)) = bar(&s) {
                    // All of it, not only its buttons.
                    let (left, right) = (panel.x - 186.0, panel.x + 186.0);
                    let clear = min.x - 9.0 >= right || max.x + 9.0 <= left || min.y > 820.0;
                    assert!(clear, "{context}: {min} {max}");
                    let middle = Vec2::new((min.x + max.x) * 0.5, min.y - 5.0);
                    for x in [min.x - 20.0, max.x + 20.0] {
                        let beside = Vec2::new(x, middle.y + 20.0);
                        let now = s.now_ms + 500;
                        s.now_ms = now;
                        let on_screen = x > 0.0 && x < size.0 as f32;
                        let taken = on_screen && s.touch(Tool::Finger, 1, Phase::Down, beside, now);
                        s.touch(Tool::Finger, 1, Phase::Cancel, beside, now + 10);
                        let in_panel = min.y <= 820.0 && (left..=right).contains(&x);
                        assert!(!taken || in_panel, "{context}: empty room at {beside}");
                    }
                } else {
                    assert!(size.0 < 800, "{context}: no bar");
                }
                s.tap("close panel");
                assert_eq!(bar(&s), alone, "{context}");
            }
        }
    }
}

#[test]
fn undo_gives_up_a_crop_of_a_new_canvas() {
    let mut s = Screen::new((1280, 800), Some(Hand::Right));
    s.undo_steps = 0;
    s.app.set_mode(ToolMode::Crop);
    s.run();
    assert!(s.tap("undo").is_empty());
    assert!(s.app.crop().is_none());
}

#[test]
fn the_buttons_of_the_tray_fit_small_windows() {
    for width in [1280, 940, 930, 810, 700] {
        let mut s = Screen::new((width, 600), None);
        s.ui = AppUi::new(Interface::Desktop);
        let folder = sample_gallery("tray");
        let gallery = Gallery::open(&folder.0, |_, _| {}).unwrap();
        s.gallery = Some(GalleryState {
            gallery,
            pictures: channel().1,
            outstanding: 0,
        });
        s.run();
        for name in ["gallery", "menu", "undo", "tools", "color", "layers"] {
            let (_, min, max) = (s.ui.targets().into_iter())
                .find(|(n, ..)| n == name)
                .unwrap();
            let fits = min.x >= 0.0 && max.x <= width as f32;
            assert!(fits, "{width}: {name} from {} to {}", min.x, max.x);
        }
    }
}

#[test]
fn guides_can_be_used_on_every_screen() {
    use app_shell::GuideKind;
    for (size, name) in [
        ((1280, 800), "wide"),
        ((800, 1280), "upright"),
        ((1280, 560), "low"),
        ((640, 360), "tiny"),
        ((480, 900), "narrow"),
    ] {
        for hand in [Hand::Right, Hand::Left] {
            let context = format!("guides {name} {hand:?}");
            let shot = |s: &mut Screen, what: &str| {
                s.check_targets_min_48(&context);
                if hand == Hand::Right {
                    s.shot(&format!("tablet-guides-{what}-{name}"));
                }
            };
            let fits = |s: &Screen, names: &[&str]| {
                let targets = s.ui.targets();
                for name in names {
                    let (_, min, max) = targets
                        .iter()
                        .find(|(n, ..)| n == name)
                        .unwrap_or_else(|| panic!("{context}: no {name}"));
                    let inside = min.min_element() >= 0.0
                        && max.x <= size.0 as f32
                        && max.y <= size.1 as f32;
                    assert!(inside, "{context}: {name} is off the screen");
                }
            };
            let mut s = Screen::new(size, Some(hand));
            s.ui.clear_notice();
            s.tap("tools");
            shot(&mut s, "folded");
            s.scroll_to("guides section");
            s.tap("guides section");
            s.settle();
            for (button, kind) in [
                ("guide grid", GuideKind::Grid),
                ("guide perspective", GuideKind::Perspective),
            ] {
                s.scroll_to(button);
                s.tap(button);
                assert_eq!(s.app.guides.kind, kind);
                s.settle();
                s.work();
                shot(
                    &mut s,
                    if kind == GuideKind::Grid {
                        "grid"
                    } else {
                        "panel"
                    },
                );
            }
            s.tap_scrolled("guide snap");
            assert!(!s.app.guides.snaps());
            s.tap("guide snap");
            s.tap_scrolled("move guide");
            assert!(s.app.is_moving_guide());
            assert_eq!(s.ui.find("move guide"), None, "the panel closes");
            s.settle();
            s.work();
            fits(&s, &["bar reset guide", "abandon", "confirm"]);
            shot(&mut s, "moving");
            let at = s.app.view.to_screen(Vec2::splat(512.0));
            // Pens do not paint now, wherever they are.
            let middle = Vec2::new(size.0 as f32, size.1 as f32) * 0.5;
            let before = s.app.guides;
            s.drag(&[at, at + Vec2::new(0.0, 30.0)]);
            assert_ne!(s.app.guides, before, "{context} {at}");
            assert!(s.work().is_empty());
            s.tap("confirm");
            s.settle();
            s.work();
            fits(&s, &["bar snap", "bar move guide", "bar guide off"]);
            s.app.active_brush_mut().size = 14.0;
            s.drag(&[
                middle,
                middle + Vec2::new(50.0, 3.0),
                middle + Vec2::new(90.0, -9.0),
            ]);
            assert!(matches!(s.work()[0], CanvasOp::Begin(_)));
            shot(&mut s, "bar");
            s.app.has_selection = true;
            s.run();
            s.run();
            fits(&s, &["bar snap", "bar guide off", "deselect"]);
            shot(&mut s, "selection");
            s.app.set_mode(ToolMode::Smudge);
            s.run();
            s.run();
            fits(&s, &["bar snap", "bar guide off", "deselect"]);
            shot(&mut s, "smudge");
            s.tap("bar guide off");
            assert!(!s.app.guides.is_on());
        }
    }
}

/// 400 by 300 pixels: red to the left and blue to the right.
fn show_reference(s: &mut Screen) {
    let rgba: Vec<u8> = (0..400 * 300)
        .flat_map(|i| {
            if i % 400 < 200 {
                [255, 0, 0, 255]
            } else {
                [0, 0, 255, 255]
            }
        })
        .collect();
    s.ui.show_reference(400, 300, &rgba);
    s.run();
    s.run();
}

/// As its top left and bottom right corner.
fn place(s: &Screen, name: &str) -> (Vec2, Vec2) {
    let mut targets = s.ui.targets().into_iter();
    let found = targets.find(|(n, ..)| n == name);
    let (_, min, max) = found.unwrap_or_else(|| panic!("no {name}"));
    (min, max)
}

#[test]
fn the_reference_picture_fits_every_screen() {
    let sizes = [(1280, 800), (800, 1280), (900, 480), (600, 960), (420, 900)];
    for size in sizes {
        for hand in [Hand::Right, Hand::Left] {
            let context = format!("{size:?} {hand:?}");
            let mut s = Screen::new(size, Some(hand));
            let others = s.ui.targets();
            show_reference(&mut s);
            s.check_targets_min_48(&context);
            let ours = |name: &str| name.contains("reference");
            let (min, _) = place(&s, "reference bar");
            let (_, max) = place(&s, "reference picture");
            let min = min - 7.0;
            let max = max + 7.0;
            assert!(min.x >= 0.0 && min.y >= 0.0, "{context}: {min}");
            assert!(max.x <= size.0 as f32 && max.y <= size.1 as f32);
            for (name, lo, hi) in others.iter().filter(|(name, ..)| !ours(name)) {
                let apart = lo.x >= max.x || hi.x <= min.x || lo.y >= max.y || hi.y <= min.y;
                assert!(apart, "{context}: covers {name}");
            }
            if hand == Hand::Right {
                s.shot(&format!("tablet-reference-{}x{}", size.0, size.1));
            }
        }
    }
}

#[test]
fn the_reference_picture_is_used_with_fingers_and_pen() {
    let mut s = Screen::new((1280, 800), Some(Hand::Right));
    show_reference(&mut s);
    let drag = |s: &mut Screen, from: Vec2, by: Vec2| {
        let now = s.now_ms + 500;
        assert!(s.touch(Tool::Finger, 1, Phase::Down, from, now));
        assert!(s.touch(Tool::Finger, 1, Phase::Move, from + by, now + 20));
        assert!(s.touch(Tool::Finger, 1, Phase::Up, from + by, now + 40));
        s.run();
        assert!(s.app.take_ops().is_empty());
    };
    let view = s.app.view;
    let (before, _) = place(&s, "reference bar");
    let bar = s.ui.find("reference bar").unwrap();
    drag(&mut s, bar, Vec2::new(-300.0, 200.0));
    let (after, _) = place(&s, "reference bar");
    assert_eq!(after - before, Vec2::new(-300.0, 200.0));
    let corner = s.ui.find("reference corner").unwrap();
    let (_, before) = place(&s, "reference picture");
    drag(&mut s, corner, Vec2::new(90.0, 70.0));
    let (_, after) = place(&s, "reference picture");
    assert_eq!(after - before, Vec2::new(90.0, 70.0));

    // Two fingers on it zoom the picture, not the canvas.
    let middle = s.ui.find("reference picture").unwrap();
    let now = s.now_ms + 500;
    let side = Vec2::new(20.0, 0.0);
    assert!(s.touch(Tool::Finger, 1, Phase::Down, middle - side, now));
    assert!(s.touch(Tool::Finger, 2, Phase::Down, middle + side, now + 5));
    assert!(s.touch(Tool::Finger, 1, Phase::Move, middle - side * 3.0, now + 20));
    assert!(s.touch(Tool::Finger, 2, Phase::Move, middle + side * 3.0, now + 25));
    s.shot("tablet-reference-zoomed");
    assert!(s.touch(Tool::Finger, 1, Phase::Up, middle - side * 3.0, now + 40));
    assert!(s.touch(Tool::Finger, 2, Phase::Up, middle + side * 3.0, now + 45));
    assert_eq!(s.app.view, view);
    assert!(!s.ui.is_holding());

    // A tap only picks a colour if that was asked for.
    let color = s.app.color();
    let left = middle - Vec2::new(60.0, 0.0);
    drag(&mut s, left, Vec2::ZERO);
    assert_eq!(s.app.color(), color);
    s.tap("pick from reference");
    drag(&mut s, left, Vec2::ZERO);
    let red = s.app.color();
    assert!(red[0] > 0.99 && red[2] < 0.01, "{red:?}");
    s.tap("mirror reference");
    s.now_ms += 500;
    let now = s.now_ms;
    assert!(s.touch(Tool::Pen, 9, Phase::Down, left, now));
    assert!(s.touch(Tool::Pen, 9, Phase::Up, left, now + 30));
    s.run();
    let blue = s.app.color();
    assert!(blue[2] > 0.99 && blue[0] < 0.01, "{blue:?}");
    s.now_ms += 2000;
    s.shot("tablet-reference-picking");

    // Turning the tablet keeps all of it on the screen, and turning it back all as it was.
    let before = place(&s, "reference picture");
    s.app.set_viewport(Vec2::new(800.0, 600.0), 1.0);
    s.run();
    s.run();
    let (_, max) = place(&s, "reference picture");
    assert!(max.x <= 800.0 && max.y <= 600.0);
    s.app.set_viewport(Vec2::new(1280.0, 800.0), 1.0);
    s.run();
    s.run();
    assert_eq!(place(&s, "reference picture"), before);

    s.tap("close reference");
    s.run();
    assert!(s.ui.find("reference bar").is_none());
    assert!(!s.touch(Tool::Pen, 9, Phase::Hover, middle, s.now_ms + 10));
}

#[test]
fn a_palm_on_the_reference_picture_does_not_matter() {
    let mut s = Screen::new((1280, 800), Some(Hand::Right));
    show_reference(&mut s);
    let before = place(&s, "reference bar");
    let bar = s.ui.find("reference bar").unwrap();
    // The hand comes down first, and then the pen.
    let now = s.now_ms + 500;
    assert!(s.touch(Tool::Finger, 1, Phase::Down, bar, now));
    assert!(s.touch(Tool::Finger, 1, Phase::Move, bar - 40.0, now + 10));
    let start = Vec2::new(600.0, 500.0);
    assert!(!s.touch(Tool::Pen, 9, Phase::Down, start, now + 50));
    assert!(s.app.is_drawing());
    assert!(s.touch(Tool::Finger, 1, Phase::Move, bar + 90.0, now + 60));
    s.run();
    assert_eq!(place(&s, "reference bar"), before);
    // The stroke goes on over the window, and ends there.
    let picture = s.ui.find("reference picture").unwrap();
    assert!(!s.touch(Tool::Pen, 9, Phase::Move, picture, now + 80));
    assert!(s.app.is_drawing());
    assert!(!s.touch(Tool::Pen, 9, Phase::Up, picture, now + 100));
    assert!(!s.app.is_drawing());
    let ops = s.app.take_ops();
    assert_eq!(ops.last(), Some(&CanvasOp::End));
    // Right after the pen it is still the palm.
    assert!(s.touch(Tool::Finger, 1, Phase::Up, bar, now + 110));
    assert!(s.touch(Tool::Finger, 2, Phase::Down, bar, now + 150));
    s.touch(Tool::Finger, 2, Phase::Move, bar - 60.0, now + 170);
    s.touch(Tool::Finger, 2, Phase::Up, bar - 60.0, now + 180);
    s.run();
    assert_eq!(place(&s, "reference bar"), before);
}

#[test]
fn the_clipboard_is_within_reach() {
    for (size, suffix) in [
        ((1280, 800), ""),
        ((800, 1280), "-upright"),
        ((900, 480), "-low"),
    ] {
        let mut s = Screen::new(size, Some(Hand::Right));
        s.app.can_share = true;
        s.tap("menu");
        s.run();
        s.check_targets_min_48("menu");
        s.shot(&format!("tablet-menu-clipboard{suffix}"));
        for (name, request) in [
            ("paste", FileRequest::Paste),
            ("copy", FileRequest::Copy(Copying::Layer)),
            ("cut", FileRequest::Copy(Copying::Cut)),
            ("copy all", FileRequest::Copy(Copying::All)),
            ("export photoshop", FileRequest::ExportPhotoshop),
        ] {
            if name == "export photoshop" && suffix == "-low" {
                // It takes a swipe to get there.
                continue;
            }
            if s.ui.find(name).is_none() {
                s.tap("menu");
                s.run();
            }
            s.tap(name);
            assert_eq!(s.app.take_file_requests(), [request], "{name}");
        }
        let all = Selection::all(CanvasSize::new(1024, 1024));
        s.renderer.canvas.select(&s.renderer.gpu, Some(all));
        s.app.set_mode(ToolMode::Lasso);
        s.work();
        s.work();
        s.check_targets_min_48("selected");
        s.shot(&format!("tablet-selected-clipboard{suffix}"));
        s.tap("clipboard cut selected");
        let requests = s.app.take_file_requests();
        assert_eq!(requests, [FileRequest::Copy(Copying::Cut)]);
    }
}

#[test]
fn long_messages_fit() {
    for (size, suffix) in [
        ((1280, 800), ""),
        ((800, 1280), "-upright"),
        ((900, 480), "-low"),
    ] {
        let mut s = Screen::new(size, Some(Hand::Right));
        s.ui.notify(
            "Opened as a new artwork. Left out: 12 adjustment layers, 2 fill layers, layer \
             effects, vector masks, soft edges of masks and paint beyond the edges. Text and \
             linked pictures are paint now. Colours may look a little different",
        );
        s.run();
        s.shot(&format!("tablet-long-message{suffix}"));
    }
}

const SCREENS: [((u32, u32), &str); 6] = [
    ((1280, 800), "wide"),
    ((800, 1280), "upright"),
    ((1280, 560), "low"),
    ((640, 360), "tiny"),
    ((480, 900), "narrow"),
    ((360, 780), "phone"),
];

impl Screen {
    /// Everything is large enough, and what is not in a list that scrolls is on the screen.
    fn check(&mut self, context: &str, scrolls: &[&str]) {
        self.settle();
        self.check_targets_min_48(context);
        for (name, min, max) in self.ui.targets() {
            let listed = scrolls.iter().any(|part| name.contains(part));
            let fits = min.x >= 0.0
                && min.y >= 0.0
                && max.x <= self.size.0 as f32
                && max.y <= self.size.1 as f32;
            assert!(fits || listed, "{context}: {name} is off the screen");
        }
    }

    /// Swipe a list, whose ends are these two, until something in it can be pressed.
    fn bring(&mut self, name: &str, top: f32, bottom: f32) {
        // Beside everything that can be dragged itself.
        let x = self.ui.find("close panel").unwrap().x + 4.0;
        let middle = (top + bottom) * 0.5;
        for _ in 0..60 {
            let at = self.ui.find(name).unwrap_or_else(|| panic!("no {name}")).y;
            if (top + 24.0..=bottom - 24.0).contains(&at) {
                return;
            }
            let way = (middle - at).clamp(-(bottom - top) * 0.45, (bottom - top) * 0.45);
            self.now_ms += 500;
            for part in [0.0, 0.5, 1.0, 1.0] {
                let phase = if part == 0.0 {
                    Phase::Down
                } else {
                    Phase::Move
                };
                self.now_ms += 16;
                let pos = Vec2::new(x, middle + way * part);
                self.touch(Tool::Finger, 1, phase, pos, self.now_ms);
            }
            self.now_ms += 200;
            let pos = Vec2::new(x, middle + way);
            self.touch(Tool::Finger, 1, Phase::Up, pos, self.now_ms);
            self.settle();
        }
        panic!("{name} is out of reach at {:?}", self.size);
    }

    /// Something in a panel that scrolls as a whole.
    fn tap_scrolled(&mut self, name: &str) {
        let top = self.ui.find("close panel").unwrap().y + 34.0;
        let bottom = (self.size.1 as f32 - 24.0).min(top + 640.0);
        self.bring(name, top, bottom);
        self.tap(name);
        self.settle();
    }

    /// Something in the list of brushes.
    fn tap_listed(&mut self, name: &str) {
        if self.size.1 < 400 {
            // There, everything scrolls together.
            return self.tap_scrolled(name);
        }
        let above = ["find brush", "new brush", "choose tab"];
        let above = above.iter().filter_map(|name| self.ui.find(name));
        let bottom = self.ui.find("import").unwrap().y - 28.0;
        let bottom = bottom.min(self.size.1 as f32 - 24.0);
        let top = above.map(|p| p.y).filter(|y| *y < bottom - 60.0);
        let title = self.ui.find("close panel").unwrap().y;
        let top = top.fold(title, f32::max) + 28.0;
        self.bring(name, top, bottom);
        self.tap(name);
        self.settle();
    }
}

#[test]
fn gradients_work_on_every_screen() {
    let scrolls = ["gradient", "stop", "colour"];
    for (size, name) in SCREENS {
        for hand in [Hand::Right, Hand::Left] {
            let mut s = Screen::new(size, Some(hand));
            let context = |what: &str| format!("{what} {name} {hand:?}");
            let shot = |s: &mut Screen, what: &str| {
                if hand == Hand::Right {
                    s.shot(&format!("tablet-gradient-{what}-{name}"));
                }
            };
            let at = |x: f32, y: f32| Vec2::new(size.0 as f32 * 0.5 + x, size.1 as f32 * 0.4 + y);
            s.app.set_rgb([0.85, 0.3, 0.2]);
            s.app.set_mode(ToolMode::Gradient);
            s.work();
            s.check(&context("hint"), &[]);
            shot(&mut s, "hint");
            assert!(s.ui.find("confirm").is_none());
            s.tap("gradient round");
            s.drag(&[at(-60.0, -20.0), at(0.0, 0.0), at(70.0, 30.0)]);
            assert_eq!(s.work(), [CanvasOp::Gradient]);
            assert!(s.renderer.canvas.is_filling());
            s.check(&context("undecided"), &[]);
            shot(&mut s, "bar");

            // With a selection as well, there is one more row.
            s.app.has_selection = true;
            s.ui.invalidate();
            s.check(&context("selection"), &[]);
            s.app.has_selection = false;
            s.ui.invalidate();
            s.settle();

            let before = s.app.shelf.gradients.strength;
            let slider = s.ui.find("gradient strength").unwrap();
            s.now_ms += 500;
            s.touch(Tool::Finger, 1, Phase::Down, slider, s.now_ms);
            s.touch(Tool::Finger, 1, Phase::Up, slider, s.now_ms + 30);
            assert!(s.app.shelf.gradients.strength < before);

            s.tap("gradient colours");
            s.check(&context("colours"), &scrolls);
            shot(&mut s, "colours");
            s.tap_scrolled("gradient sunset");
            assert_eq!(s.app.shelf.gradients.chosen, "Sunset");
            assert_eq!(s.work(), []);
            s.tap_scrolled("copy gradient");
            assert_eq!(s.app.shelf.gradients.own.len(), 1);
            s.check(&context("own"), &scrolls);
            s.tap_scrolled("gradient stops");
            assert_eq!(s.app.shelf.gradients.own[0].stops.len(), 5);
            s.work();
            shot(&mut s, "own");
            s.tap_scrolled("remove stop");
            assert_eq!(s.app.shelf.gradients.own[0].stops.len(), 4);
            // Changing the line leaves the panel open where there is room for both.
            if name == "wide" {
                let [_, to] = s.app.gradient().unwrap();
                let to = s.app.view.to_screen(to);
                let end = to + Vec2::new(if hand == Hand::Right { 60.0 } else { -60.0 }, 40.0);
                let line = s.app.gradient();
                if s.ui.find("confirm").is_some() && !s.is_covered(to) {
                    s.drag(&[to, end]);
                    assert_ne!(s.app.gradient(), line);
                    assert!(s.ui.find("close panel").is_some(), "{hand:?}");
                }
            }
            s.tap("close panel");
            s.check(&context("again"), &[]);
            let kept = s.tap("confirm");
            assert!(matches!(kept[..], [CanvasOp::EndGradient(Some(_))]));
            assert!(!s.app.is_drawing() && s.app.gradient().is_none());
            // Undo gives up one that is not decided yet, even if there is nothing else to undo.
            s.undo_steps = 0;
            s.drag(&[at(-60.0, -20.0), at(70.0, 30.0)]);
            s.work();
            assert_eq!(s.tap("undo"), [CanvasOp::EndGradient(None)]);
        }
    }
}

impl Screen {
    fn is_covered(&mut self, pos: Vec2) -> bool {
        self.now_ms += 500;
        let taken = self.touch(Tool::Finger, 7, Phase::Down, pos, self.now_ms);
        self.touch(Tool::Finger, 7, Phase::Cancel, pos, self.now_ms + 5);
        taken
    }

    fn write(&mut self, text: &str) {
        for text in text.chars() {
            let press = app_shell::KeyPress {
                text: Some(text),
                ..Default::default()
            };
            assert!(self.ui.key(&press), "nothing takes {text}");
            self.settle();
        }
    }
}

fn brushes(names: &str, count: usize) -> Vec<brush_engine::Brush> {
    let brush = |i| brush_engine::Brush {
        name: format!("{names} {i}"),
        size: 10.0 + 7.0 * i as f32,
        scatter: (i % 3) as f32,
        ..Default::default()
    };
    (0..count).map(brush).collect()
}

#[test]
fn brushes_are_sorted_on_every_screen() {
    let scrolls = [
        "brush",
        "folder",
        "find",
        "import",
        " tab",
        "chosen",
        "tip",
        "Thin",
        "Flow",
        "Spacing",
        "Hardness",
        "Round",
        "Angle",
        "Grain",
        "Scatter",
        "Count",
        "Size",
        "Turning",
        "Strength",
        "Stabilizer",
        "Mixing",
        "Runs dry",
        "Wet",
    ];
    for (size, name) in SCREENS {
        for hand in [Hand::Right, Hand::Left] {
            let mut s = Screen::new(size, Some(hand));
            let context = |what: &str| format!("{what} {name} {hand:?}");
            let shot = |s: &mut Screen, what: &str| {
                if hand == Hand::Right {
                    s.shot(&format!("tablet-folders-{what}-{name}"));
                }
            };
            let presets = s.app.shelf.brushes().len();
            s.app.shelf.add_to_folder(brushes("Leaf", 8), "Nature");
            s.app
                .shelf
                .add_to_folder(brushes("Cloud", 9), "Sky and weather");
            let first = s.app.shelf.brushes()[0].0;
            s.app.shelf.choose_id(first);
            s.tap("brush");
            s.check(&context("list"), &scrolls);
            shot(&mut s, "list");
            // There are more than twenty.
            s.tap_listed("brush star");
            assert!(s.app.shelf.is_favourite(first));
            assert!(s.ui.find("favourite brushes").is_some());
            // Everything folded, so that all headings can be reached.
            for heading in ["favourite brushes", "recent brushes", "loose brushes"] {
                if s.ui.find(heading).is_some() {
                    s.tap_listed(heading);
                }
            }
            assert!(!s.app.shelf.is_open(app_shell::Group::Favourites));
            s.tap_listed("brush folder 1");
            shot(&mut s, "folded");
            s.tap_listed("folder menu 1");
            s.check(&context("menu"), &scrolls);
            shot(&mut s, "menu");
            s.tap("rename folder");
            s.settle();
            s.check(&context("name"), &scrolls);
            s.write("!");
            shot(&mut s, "name");
            assert_eq!(s.app.shelf.groups().folders[0].name, "Nature!");
            s.ui.go_back();
            s.settle();
            s.tap_listed("folder menu 1");
            s.tap("remove folder and brushes");
            s.settle();
            assert_eq!(s.app.shelf.groups().folders.len(), 2, "it asks first");
            s.tap("remove folder and brushes");
            s.settle();
            assert_eq!(s.app.shelf.groups().folders.len(), 1);
            assert_eq!(s.app.shelf.brushes().len(), presets + 9);

            // The chosen one into a new folder.
            s.tap_scrolled("adjust tab");
            s.check(&context("adjust"), &scrolls);
            s.tap_scrolled("folder of brush");
            s.check(&context("move"), &scrolls);
            shot(&mut s, "move");
            s.tap("new folder");
            s.settle();
            shot(&mut s, "new");
            s.check(&context("new"), &scrolls);
            assert_eq!(s.app.shelf.groups().folder_of(first), Some(1));
            // Painting with one makes it a recent one; the panel closes.
            s.app.set_mode(ToolMode::Erase);
            s.settle();
            s.tap_scrolled("choose tab");
            s.check(&context("eraser"), &scrolls);
            assert_eq!(s.app.shelf.brushes().len(), presets + 9);
        }
    }
}

#[test]
fn several_brushes_can_be_moved_on_the_page() {
    let folder = sample_gallery("several");
    for (size, name) in [((1280, 800), "wide"), ((800, 1280), "upright")] {
        let mut s = Screen::with_gallery(&folder.0, size, Hand::Right);
        s.app.shelf.add(brushes("Leaf", 12));
        let first = s.app.shelf.brushes()[0].0;
        s.app.shelf.choose_id(first);
        s.tap_gallery("Brushes");
        s.tap_gallery("Select");
        s.check_targets_min_48("select");
        s.tap_gallery("Ink");
        s.tap_gallery("Pencil");
        s.tap_gallery("Airbrush");
        s.tap_gallery("Airbrush");
        s.shot(&format!("tablet-page-several-{name}"));
        s.tap_gallery("several favourites");
        s.check_targets_min_48("favourites");
        s.tap_gallery("move several");
        s.shot(&format!("tablet-page-move-{name}"));
        s.tap_gallery("new folder");
        s.write("?");
        let folders = &s.app.shelf.groups().folders;
        assert_eq!(
            (folders[0].name.as_str(), folders[0].brushes.len()),
            ("?", 2)
        );
        assert_eq!(s.app.shelf.groups().favourites.len(), 2);
        assert!(s.ui.find("done with several").is_none());
        s.check_targets_min_48("folders on the page");
        s.shot(&format!("tablet-page-folders-{name}"));
        assert_eq!(s.app.shelf.id(), first, "it is still the same brush");
    }
}

#[test]
fn a_new_folder_for_found_brushes_can_be_named_at_once() {
    let folder = sample_gallery("found");
    let mut s = Screen::with_gallery(&folder.0, (1280, 800), Hand::Right);
    s.tap_gallery("Brushes");
    s.tap_gallery("Round tip");
    s.tap_gallery("Select");
    s.tap_gallery("Ink");
    s.tap_gallery("move several");
    s.tap_gallery("new folder");
    assert!(s.ui.find("folder name").is_some());
    s.write("?");
    assert_eq!(s.app.shelf.groups().folders[0].name, "?");
}

#[test]
fn brushes_that_are_gone_are_not_selected_any_more() {
    let folder = sample_gallery("several-gone");
    let mut s = Screen::with_gallery(&folder.0, (1280, 800), Hand::Right);
    s.app.shelf.add_to_folder(brushes("Leaf", 3), "Nature");
    // All of them have to fit on one screen.
    let more: Vec<_> = s.app.shelf.brushes()[6..]
        .iter()
        .map(|(id, _)| *id)
        .collect();
    let more: Vec<_> = more.into_iter().take(5).collect();
    s.app.shelf.remove_all(&more);
    let first = s.app.shelf.brushes()[0].0;
    s.app.shelf.choose_id(first);
    s.tap_gallery("Brushes");
    s.tap_gallery("Select");
    s.tap_gallery("Leaf 0");
    s.tap_gallery("Ink");
    s.tap_gallery("folder menu 1");
    s.tap_gallery("remove folder and brushes");
    s.tap_gallery("remove folder and brushes");
    assert!(s.app.shelf.groups().folders.is_empty());
    s.settle();
    s.tap_gallery("several favourites");
    assert_eq!(s.app.shelf.groups().favourites, [first]);
}

#[test]
fn a_folder_is_not_renamed_forever() {
    // Everything that takes the panel away while the name is being typed.
    type Leave = fn(&mut Screen);
    let ways: [(&str, Leave); 3] = [
        ("close", |s| drop(s.tap("close panel"))),
        ("back", |s| {
            for _ in 0..3 {
                s.ui.go_back();
                s.settle();
            }
        }),
        ("another panel", |s| drop(s.tap("layers"))),
    ];
    for (what, leave) in ways {
        let mut s = Screen::new((1280, 800), Some(Hand::Right));
        s.app.shelf.add_to_folder(brushes("Leaf", 3), "Nature");
        s.tap("brush");
        s.settle();
        s.tap_listed("folder menu 1");
        s.tap("rename folder");
        s.settle();
        s.write("!");
        leave(&mut s);
        s.settle();
        assert!(s.ui.find("folder menu 1").is_none(), "{what}: still open");
        s.tap("brush");
        s.settle();
        assert!(s.ui.find("folder menu 1").is_some(), "{what}");
        assert!(s.ui.find("folder name").is_none(), "{what}");
        assert_eq!(s.app.shelf.groups().folders[0].name, "Nature!");
    }
}
