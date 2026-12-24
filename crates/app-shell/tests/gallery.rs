//! The gallery with artworks on disk, rendered offscreen and driven by pointer samples.
//! Saves images for a human to look at.

use app_shell::{
    App, AppUi, BrushPreviews, FileRequest, Gallery, GalleryInfo, GalleryOp, Leave, PictureKey,
    ToolMode, UiInfo,
};
use core_engine::{CanvasSize, InputSample, LayerStack, Phase, PointerButton, Tool};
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

/// Hills under a sky, different for each `seed`.
fn landscape(width: u32, height: u32, seed: f32) -> Picture {
    let mut rgba = Vec::new();
    for y in 0..height {
        for x in 0..width {
            let (u, v) = (x as f32 / width as f32, y as f32 / height as f32);
            let sun = 1.0 - (Vec2::new(u - 0.65, (v - 0.3) * 0.8).length() * 5.0).min(1.0);
            let mut color = [0.3 + 0.6 * v, 0.35 + 0.2 * v, 0.7 - 0.3 * v];
            color = color.map(|c| c + sun * 0.6);
            for hill in 0..4 {
                let h = hill as f32;
                let top = 0.5 + 0.12 * h + 0.07 * (u * (4.0 + h * 3.0) + seed * 9.0 + h).sin();
                if v > top {
                    let phase = seed * 6.0 + h * 0.5;
                    color =
                        [0.0, 2.0, 4.0].map(|c| (0.55 - h * 0.1) * (1.0 + (phase + c).sin()) * 0.7);
                }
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

fn write(path: &Path, (width, height): (u32, u32), seed: f32) {
    let small = 256.0 / width.max(height) as f32;
    let picture = |scale: f32| {
        let side = |v: u32| (v as f32 * scale) as u32;
        landscape(side(width), side(height), seed)
    };
    let meta = Meta {
        size: CanvasSize::new(width, height),
        layers: LayerStack::default(),
        note: None,
        painted: (seed * 40_000.0) as u64,
    };
    let large = picture(small * 4.0);
    DocumentWriter::create(path, &meta, &picture(small), Some(&large))
        .unwrap()
        .finish()
        .unwrap();
}

struct Screen {
    app: App,
    ui: AppUi,
    renderer: Renderer,
    gallery: Gallery,
    pictures: Receiver<(PictureKey, Option<Picture>)>,
    /// Asked for and not here yet.
    outstanding: usize,
    size: (u32, u32),
    layers: LayerStack,
    previews: BrushPreviews,
    /// The document behind the gallery.
    open: Option<PathBuf>,
}

impl Screen {
    fn new(folder: &Path, size: (u32, u32)) -> Self {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let gpu = GpuContext::new(instance, None).expect("these tests need a GPU adapter");
        let budget = TileBudget {
            gpu_tiles: 16,
            undo_gpu_tiles: 1,
            undo_ram_bytes: 1,
        };
        let canvas = CanvasSize::new(64, 64);
        let (sender, pictures) = channel();
        let gallery = Gallery::open(folder, move |key, picture| {
            let _ = sender.send((key, picture));
        });
        let mut app = App::new(canvas);
        app.set_viewport(Vec2::new(size.0 as f32, size.1 as f32), 1.0);
        app.in_gallery = true;
        let mut screen = Self {
            app,
            ui: AppUi::default(),
            previews: BrushPreviews::new(&gpu),
            open: None,
            renderer: Renderer::new(gpu, canvas, budget),
            gallery: gallery.unwrap(),
            pictures,
            outstanding: 0,
            size,
            layers: LayerStack::default(),
        };
        screen.settle();
        screen
    }

    fn run(&mut self) {
        let info = UiInfo {
            layers: &self.layers,
            undo_steps: 0,
            redo_steps: 0,
            document: "Untitled",
            unsaved: false,
            stats: None,
            gallery: Some(GalleryInfo {
                artworks: &self.gallery.artworks,
                folders: &self.gallery.folders,
                kept: true,
                open: self.open.as_deref(),
            }),
        };
        let frame = self.ui.run(&mut self.app, &info, 1.0);
        self.renderer.update_ui(self.size, frame);
        for (id, brush) in self.ui.take_wanted_strokes() {
            let picture = self.previews.draw(&self.renderer.gpu, &brush).unwrap();
            self.ui.show_stroke(id, brush, &picture);
        }
        let wanted = self.ui.gallery.take_wanted();
        self.outstanding += wanted.len();
        for key in wanted {
            self.gallery.ask_for(key);
        }
    }

    /// Until all pictures are there and nothing moves any more.
    fn settle(&mut self) {
        loop {
            self.run();
            let news = self.outstanding > 0;
            for _ in 0..std::mem::take(&mut self.outstanding) {
                let (key, picture) = self.pictures.recv().unwrap();
                self.ui.show_picture(key, picture);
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

    fn pointer(&mut self, tool: Tool, phase: Phase, pos: Vec2) {
        let sample = InputSample {
            pointer_id: 1,
            tool,
            phase,
            button: PointerButton::Primary,
            pos,
            pressure: 1.0,
            tilt: 0.0,
            azimuth: 0.0,
            timestamp: Duration::ZERO,
        };
        let taken = self.ui.pointer(&sample, false);
        assert!(taken || phase == Phase::Hover, "reached the canvas");
        self.run();
    }

    fn click(&mut self, name: &str) -> Vec<FileRequest> {
        let pos = self.ui.find(name).unwrap_or_else(|| panic!("no {name}"));
        self.pointer(Tool::Mouse, Phase::Down, pos);
        self.pointer(Tool::Mouse, Phase::Up, pos);
        self.settle();
        self.app.take_file_requests()
    }

    /// Do what the engine would do with the requests.
    fn apply(&mut self, requests: Vec<FileRequest>) {
        for request in requests {
            let FileRequest::Gallery(op) = request else {
                panic!("{request:?}")
            };
            self.gallery.apply(&op, None).unwrap();
        }
        self.ui.invalidate();
        self.settle();
    }

    fn swipe(&mut self, by: f32) {
        let middle = Vec2::new(self.size.0 as f32 * 0.4, self.size.1 as f32 * 0.6);
        self.pointer(Tool::Finger, Phase::Down, middle);
        for i in 1..=8 {
            let pos = middle + Vec2::new(0.0, by * i as f32 / 8.0);
            self.pointer(Tool::Finger, Phase::Move, pos);
        }
        self.pointer(Tool::Finger, Phase::Up, middle + Vec2::new(0.0, by));
        self.settle();
        assert_eq!(self.app.take_file_requests(), [], "a swipe is not a click");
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
}

/// Artworks of all shapes. The last one is the latest.
fn artworks(name: &str) -> Folder {
    let name = format!("i-create-{}-view-{name}", std::process::id());
    let folder = Folder(std::env::temp_dir().join(name));
    std::fs::create_dir_all(folder.0.join("Sketches")).unwrap();
    let shapes = [
        (3000, 2000),
        (2000, 3000),
        (2048, 2048),
        (3840, 2160),
        (2480, 3508),
    ];
    let names = [
        "Quiet hills",
        "Tall sky",
        "Tile",
        "Evening",
        "Poster",
        "Morning walk",
    ];
    for i in 0..18 {
        let place = if i % 5 == 0 { "Sketches/" } else { "" };
        let name = format!("{place}{} {}.icreate", names[i % 6], i + 1);
        write(&folder.0.join(name), shapes[i % 5], i as f32 * 0.37);
        // Files written at the same moment have no order.
        std::thread::sleep(Duration::from_millis(5));
    }
    folder
}

#[test]
fn artworks_can_be_found_and_opened() {
    let folder = artworks("open");
    let mut s = Screen::new(&folder.0, (1280, 800));
    s.shot("gallery-top");
    // The latest, a square one, is chosen by itself.
    let open = |name: &str| {
        let path = folder.0.join(format!("{name}.icreate"));
        [FileRequest::Leave(Leave::Open(path))]
    };
    assert_eq!(s.click("continue"), open("Morning walk 18"));
    assert_eq!(s.click("Tall sky 14"), []);
    s.shot("gallery-landscape");
    assert_eq!(s.click("Tall sky 14"), open("Tall sky 14"));
    assert_eq!(s.click("Poster 17"), []);
    s.shot("gallery-portrait");

    s.swipe(-200.0);
    assert!(s.ui.find("Portrait").is_some(), "still on the first page");
    s.shot("gallery-all");
    s.click("Portrait");
    s.shot("gallery-portraits");
    assert!(s.ui.find("Poster 17").is_some() && s.ui.find("Evening 16").is_none());
    s.click("Any shape");
    s.click("tab Sketches");
    s.click("List");
    s.shot("gallery-list");
    assert!(s.ui.find("Tall sky 14").is_none());
    assert_eq!(s.click("Quiet hills 1"), []);
    assert_eq!(s.click("open"), open("Sketches/Quiet hills 1"));
    s.swipe(200.0);
    assert!(s.ui.find("continue").is_some(), "still on the second page");
}

#[test]
fn artworks_can_be_changed() {
    let folder = artworks("change");
    let mut s = Screen::new(&folder.0, (1280, 800));
    s.click("Artworks");
    s.click("Tile 15");
    let path = folder.0.join("Tile 15.icreate");
    let favorite = s.click("favourite");
    assert_eq!(
        favorite,
        [FileRequest::Gallery(GalleryOp::Favorite(
            path.clone(),
            true
        ))]
    );
    s.apply(favorite);
    s.click("options");
    s.shot("gallery-options");
    s.click("menu Rename...");
    s.shot("gallery-rename");
    for letter in " new".chars() {
        let press = app_shell::KeyPress {
            text: Some(letter),
            ..Default::default()
        };
        assert!(s.ui.key(&press), "the name is not being edited");
        s.settle();
    }
    let rename = s.click("confirm");
    let [FileRequest::Gallery(GalleryOp::Rename(from, name))] = &rename[..] else {
        panic!("{rename:?}")
    };
    assert_eq!((from, name.len()), (&path, "Tile 15 new".len()));
    s.apply(rename);

    s.click("options");
    let delete = s.click("menu Delete");
    s.apply(delete);
    s.click("tab Recently deleted");
    let deleted = s.gallery.artworks.iter().find(|a| a.deleted).unwrap();
    let (name, gone) = (deleted.name.clone(), deleted.path.clone());
    s.click(&name);
    // Nobody paints on one of these by accident.
    s.click("Home");
    let open = s.click("continue");
    assert!(matches!(&open[..], [FileRequest::Leave(Leave::Open(path))] if *path != gone));
    s.click("Artworks");
    s.click(&name);
    s.shot("gallery-deleted");
    let back = s.click("bring back");
    s.apply(back);
    assert!(s.gallery.artworks.iter().all(|a| !a.deleted));

    s.click("Home");
    assert_eq!(s.click("new canvas"), []);
    s.shot("gallery-new");
    let new = s.click("create");
    let [FileRequest::Leave(Leave::New(new))] = &new[..] else {
        panic!("{new:?}")
    };
    assert_eq!(new.size, CanvasSize::new(3000, 2000));
    assert!(new.background.visible);
}

#[test]
fn it_also_works_upright_and_empty() {
    let folder = artworks("upright");
    let mut s = Screen::new(&folder.0, (800, 1280));
    s.shot("gallery-upright");
    s.click("all artworks");
    s.shot("gallery-upright-all");
    s.click("Portrait");
    s.click("Poster 17");
    assert_eq!(s.click("open").len(), 1);

    let name = format!("i-create-{}-view-empty", std::process::id());
    let empty = Folder(std::env::temp_dir().join(name));
    let mut s = Screen::new(&empty.0, (1280, 800));
    s.shot("gallery-empty");
    s.click("new canvas");
    assert_eq!(s.click("create").len(), 1);
}

#[test]
fn a_new_canvas_can_be_set_up() {
    let folder = artworks("setup");
    let mut s = Screen::new(&folder.0, (1280, 800));
    s.click("new canvas");
    s.click("Paper");
    s.click("A4");
    s.shot("canvas-paper");
    s.click("Sideways");
    s.click("unit");
    s.click("inches");
    s.click("Cream");
    s.click("artwork name");
    for letter in "Fox".chars() {
        let press = app_shell::KeyPress {
            text: Some(letter),
            ..Default::default()
        };
        assert!(s.ui.key(&press));
        s.settle();
    }
    s.click("keep settings");
    s.shot("canvas-mine");
    let saved = s.ui.new_canvas.take_changes().unwrap();
    assert_eq!(saved.own[0].name, "Fox");
    s.click("no paper");
    s.shot("canvas-clear");
    // Back to what was kept.
    s.click("Fox");
    let new = s.click("create");
    let [FileRequest::Leave(Leave::New(new))] = &new[..] else {
        panic!("{new:?}")
    };
    assert_eq!(new.size, CanvasSize::new(3508, 2480));
    assert_eq!(new.name, "Fox");
    assert!(new.background.visible && new.background.color[2] < 0.95);

    s.gallery
        .set_canvases(s.ui.new_canvas.take_changes().unwrap());
    let again = Gallery::open(&folder.0, |_, _| ()).unwrap();
    assert_eq!(again.canvases().own.len(), 1);
    s.click("new canvas");
    s.click("remove Fox");
    assert!(s.ui.new_canvas.take_changes().unwrap().own.is_empty());

    let mut s = Screen::new(&folder.0, (800, 1280));
    s.click("new canvas");
    s.shot("canvas-upright");
}

/// Something that is not round.
fn star() -> brush_engine::TipImage {
    let mut coverage = Vec::new();
    for i in 0..64 * 64 {
        let (x, y) = ((i % 64) as f32 - 31.5, (i / 64) as f32 - 31.5);
        let reach = 14.0 + 16.0 * (y.atan2(x) * 2.5).cos().abs();
        coverage.push(if x.hypot(y) < reach { 255 } else { 0 });
    }
    brush_engine::TipImage::new(64, 64, &coverage).unwrap()
}

/// Virus scanners and backups can hold on to a file for a while.
#[test]
fn settings_that_are_found_late_are_not_lost() {
    let folder = artworks("late");
    let notes = folder.0.join("gallery.json");
    let mut settings = Gallery::open(&folder.0, |_, _| ())
        .unwrap()
        .canvases()
        .clone();
    settings.own.push(Default::default());
    // Something in its place cannot be read either.
    std::fs::create_dir(&notes).unwrap();
    let mut gallery = Gallery::open(&folder.0, |_, _| ()).unwrap();
    assert!(gallery.canvases().own.is_empty() && gallery.take_found_plans().is_none());
    std::fs::remove_dir(&notes).unwrap();
    let mut other = Gallery::open(&folder.0, |_, _| ()).unwrap();
    other.set_canvases(settings);

    gallery.set_canvases(Default::default());
    assert_eq!(gallery.take_found_plans().unwrap().len(), 1);
    assert!(gallery.take_found_plans().is_none());
}

#[test]
fn brushes_have_a_page_of_their_own() {
    let folder = artworks("brushes");
    let mut s = Screen::new(&folder.0, (1280, 800));
    let count = s.app.shelf.brushes().len();
    let mut imported: Vec<_> = (0..40)
        .map(|i| brush_engine::Brush {
            name: format!("Leaves {i}"),
            missing_tip: (i % 2 == 0).then(|| i.to_string()),
            size: 5.0 + i as f32 * 20.0,
            ..Default::default()
        })
        .collect();
    let star = Some(std::sync::Arc::new(star()));
    imported.push(brush_engine::Brush {
        name: "Stars".into(),
        tip: star,
        spacing: 0.9,
        size: 90.0,
        angle_jitter: 1.0,
        size_jitter: 0.5,
        ..Default::default()
    });
    s.app.shelf.add(imported);
    s.app.shelf.choose(1);
    s.click("Brushes");
    s.shot("brushes-all");
    assert_eq!(s.click("import codes"), [FileRequest::ImportCodes]);
    assert_eq!(s.click("import brushes"), [FileRequest::Import]);
    s.click("Picture tip");
    s.click("Stars");
    s.shot("brushes-star");
    assert_eq!(s.app.shelf.index(), count + 40);
    let spacing = s.app.shelf.brush().spacing;
    s.click("Spacing");
    assert!(s.app.shelf.brush().spacing > spacing);
    s.click("brush name");
    let press = app_shell::KeyPress {
        text: Some('!'),
        ..Default::default()
    };
    assert!(s.ui.key(&press));
    s.settle();
    assert_eq!(s.app.shelf.brush().name, "Stars!");

    // Without a document, there has to be one first.
    s.click("paint with brush");
    assert!(s.ui.new_canvas.is_open());
    s.click("cancel new canvas");
    s.open = Some(folder.0.join("Poster 17.icreate"));
    s.ui.invalidate();
    s.settle();
    let paint = s.click("paint with brush");
    let path = folder.0.join("Poster 17.icreate");
    assert_eq!(paint, [FileRequest::Leave(Leave::Open(path))]);
    s.click("remove brush");
    s.click("remove brush");
    assert_eq!(s.app.shelf.brushes().len(), count + 40);

    // Cleaning up goes on with the next one that can be seen.
    s.click("Tip missing");
    s.click("Leaves 0");
    s.click("remove brush");
    s.click("remove brush");
    assert_eq!(s.app.shelf.brush().name, "Leaves 2");
    s.app.shelf.brush_mut().spacing = 7.0;
    s.app.set_mode(ToolMode::Erase);
    s.ui.invalidate();
    s.settle();
    assert_eq!(s.app.shelf.brush().spacing, 7.0, "only shown, not changed");
    s.click("paint with brush");
    assert_eq!(s.app.mode(), ToolMode::Paint);
    s.click("Home");
    assert!(s.ui.find("continue").is_some() && s.ui.find("brush name").is_none());

    // On the canvas, the list has them too.
    s.app.in_gallery = false;
    s.ui.invalidate();
    s.settle();
    s.click("brush");
    s.shot("brushes-panel");
    assert_eq!(s.click("all brushes"), [FileRequest::ShowBrushes]);

    let mut s = Screen::new(&folder.0, (800, 1280));
    s.click("Brushes");
    s.shot("brushes-upright");
}
