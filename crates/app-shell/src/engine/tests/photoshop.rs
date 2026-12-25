//! Photoshop files on their way out and back in.

use super::*;
use core_engine::{BlendMode, LayerKind};
use std::fs;

/// The numbers of the layers of what [`paint_everything`] makes.
const LAYERS: usize = 6;

impl Engine {
    /// Until a Photoshop file is on the canvas, or cannot be.
    pub(super) fn open_psd(&mut self, command: FileCommand) {
        self.file_command(command);
        assert!(self.photoshop.is_some(), "{:?}", self.ui.notice_text());
        while (self.photoshop.as_ref()).is_some_and(|r| r.ready.is_none()) {
            let wait = Duration::from_secs(20);
            let message = self.receiver.recv_timeout(wait).expect("it never comes");
            self.handle(message).unwrap();
        }
        // What a frame does.
        self.leave_for_photoshop();
        while self.saver.is_busy() {
            self.pump_saver();
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn flat(&mut self) -> Vec<u8> {
        let renderer = self.renderer.as_mut().unwrap();
        renderer.canvas.flat_pixels(&renderer.gpu).unwrap()
    }

    pub(super) fn export_psd(&mut self, path: &Path) {
        self.file_command(FileCommand::ExportPhotoshop(path.into()));
        self.finish_jobs();
        assert!(path.exists(), "{:?}", self.ui.notice_text());
    }

    /// Folders, masks, clipping and all kinds of settings.
    fn paint_everything(&mut self) {
        let line = |e: &mut Engine, color: [f32; 3], blend: BlendMode| {
            e.app.set_rgb(color);
            e.draw_line();
            let mut layer = e
                .renderer
                .as_ref()
                .unwrap()
                .canvas
                .layers()
                .active()
                .clone();
            (layer.blend, layer.opacity) = (blend, 0.8);
            e.app.layer(LayerOp::Update(layer));
            e.app.layer(LayerOp::Commit);
            e.update_canvas(Duration::ZERO);
        };
        self.app.active_brush_mut().size = 90.0;
        line(self, [0.9, 0.2, 0.1], BlendMode::Normal);
        self.app.layer(LayerOp::AddFolder);
        self.app.layer(LayerOp::Add);
        self.update_canvas(Duration::ZERO);
        self.app.active_brush_mut().size = 60.0;
        line(self, [0.1, 0.8, 0.3], BlendMode::Screen);
        self.app.layer(LayerOp::Add);
        self.update_canvas(Duration::ZERO);
        self.app.active_brush_mut().size = 130.0;
        line(self, [0.2, 0.3, 0.9], BlendMode::Overlay);
        let renderer = self.renderer.as_mut().unwrap();
        let (gpu, canvas) = (&renderer.gpu, &mut renderer.canvas);
        let id = canvas.layers().active().id;
        canvas.edit_layers(gpu, |layers| layers.get_mut(id).unwrap().clip = true);
        canvas.commit_edit();
        let folder = canvas.layers().active().parent.unwrap();
        canvas.add_mask(gpu, folder).unwrap();
        self.app.set_rgb([0.3; 3]);
        self.app.active_brush_mut().size = 30.0;
        self.draw_line();
        self.app.layer(LayerOp::Add);
        self.app.layer(LayerOp::Add);
        self.app.layer(LayerOp::AddFolder);
        self.update_canvas(Duration::ZERO);
        let renderer = self.renderer.as_mut().unwrap();
        assert_eq!(renderer.canvas.layers().layers().len(), LAYERS + 1);
    }
}

pub(super) fn assert_close(a: &[u8], b: &[u8]) {
    assert_eq!(a.len(), b.len());
    let far = a.iter().zip(b).map(|(a, b)| a.abs_diff(*b)).max();
    // Transparent colours have fewer steps, and their mistakes add up.
    assert!(far <= Some(3), "{far:?}");
}

#[test]
fn drawings_look_the_same_after_photoshop() {
    let folder = folder("psd-look");
    let mut e = engine(&folder, true);
    let path = folder.0.join("My fox.psd");
    for (color, visible) in [([1.0; 3], true), ([0.2, 0.5, 0.9], true), ([1.0; 3], false)] {
        e.ask(FileRequest::Leave(Leave::New(NewCanvas {
            background: Background { color, visible },
            ..small("Fox", true)
        })));
        e.paint_everything();
        let before = e.flat();
        let layers = e.renderer.as_ref().unwrap().canvas.layers().clone();
        let steps = e.undo_steps();
        e.export_psd(&path);
        assert!(e.ui.notice_text().unwrap().starts_with("Exported"));
        assert_eq!(e.undo_steps(), steps);
        e.open_psd(FileCommand::Open(path.clone()));
        let new = e.renderer.as_ref().unwrap().canvas.layers().clone();
        assert_eq!(new.background.visible, visible);
        assert_eq!(new.layers().len(), layers.layers().len());
        for (a, b) in layers.layers().iter().zip(new.layers()) {
            assert_eq!((&a.name, a.blend, a.clip), (&b.name, b.blend, b.clip));
            assert_eq!(a.mask.is_some(), b.mask.is_some());
        }
        let folders = new.layers().iter().filter(|l| l.kind != LayerKind::Paint);
        assert_eq!(folders.count(), 2);
        assert_close(&before, &e.flat());
        assert_eq!(e.undo_steps(), 0);
    }
    e.finish_saving();
}

#[test]
fn a_photoshop_file_becomes_an_artwork_and_stays_as_it_is() {
    let folder = folder("psd-open");
    let mut e = engine(&folder, true);
    let outbox = folder.0.join("out");
    e.config.outbox = Some(outbox.clone());
    let asked = asked_for(&mut e);
    e.ask(FileRequest::Leave(Leave::New(small("Fox", true))));
    e.draw_line();
    e.ask(FileRequest::ExportPhotoshop);
    let file = outbox.join("Fox.psd");
    assert_eq!(asked.try_recv(), Ok(ShellRequest::HandOver(file.clone())));
    let path = folder.0.join("From Mia.psd");
    fs::rename(&file, &path).unwrap();
    let bytes = fs::read(&path).unwrap();
    let paint = e.paint();
    e.draw_line();

    // Android only knows that it is no artwork, and the name may say nothing.
    let nameless = folder.0.join("document");
    fs::copy(&path, &nameless).unwrap();
    for (command, name) in [
        (FileCommand::Open(path.clone()), "From Mia"),
        (FileCommand::Import(vec![path.clone()]), "From Mia 2"),
        (FileCommand::Shared(nameless.clone()), "document"),
        (FileCommand::Dropped(vec![nameless.clone()]), "document 2"),
    ] {
        e.ask(FileRequest::ShowGallery);
        e.open_psd(command);
        assert!(!e.app.in_gallery && e.is_kept());
        assert_eq!(e.paint(), paint);
        assert_eq!(e.document.name(), name);
        let text = e.ui.notice_text().unwrap();
        assert!(text.starts_with("Opened as a new artwork"), "{text}");
        // It is saved without being painted on.
        assert!(e.is_unsaved() && e.autosave_due().is_some());
        assert_eq!(
            fs::read_dir(&outbox).unwrap().count(),
            0,
            "something is left"
        );
    }
    e.finish_saving();
    let all = ["Fox", "From Mia", "From Mia 2", "document", "document 2"];
    assert_eq!(e.names(), all);
    assert!(fs::read(&path).unwrap() == bytes);
    // What was open before was saved with all of its lines.
    let fox = folder.0.join("gallery").join("Fox.icreate");
    e.ask(FileRequest::Leave(Leave::Open(fox)));
    assert_eq!(e.renderer.as_ref().unwrap().canvas.tile_count(), 1);
}

fn asked_for(e: &mut Engine) -> Receiver<ShellRequest> {
    let (sender, asked) = channel();
    e.config.on_request = Box::new(move |request| sender.send(request).unwrap());
    asked
}

#[test]
fn photoshop_files_that_cannot_be_opened_change_nothing() {
    let folder = folder("psd-bad");
    let mut e = engine(&folder, true);
    e.config.outbox = Some(folder.0.join("out"));
    e.new_canvas();
    e.draw_line();
    let good = folder.0.join("good.psd");
    e.export_psd(&good);
    let pixels = e.flat();
    let bad = folder.0.join("bad.psd");
    fs::write(&bad, &fs::read(&good).unwrap()[..200]).unwrap();
    e.open_psd(FileCommand::Open(bad));
    let text = e.ui.notice_text().unwrap();
    assert!(text.starts_with("Could not open bad.psd"), "{text}");
    assert!(e.flat() == pixels && e.undo_steps() == 1);

    // Something else is opened while it is being read.
    e.file_command(FileCommand::Open(good.clone()));
    e.new_canvas();
    assert!(e.photoshop.is_none() && e.ui.notice_text() != Some("Reading the Photoshop file..."));
    // The program ends in the middle of it.
    e.file_command(FileCommand::Open(good.clone()));
    e.handle(Message::Shutdown).unwrap();
    drop(e);
    let left = fs::read_dir(folder.0.join("out")).unwrap();
    let left: Vec<_> = left.map(|e| e.unwrap().file_name()).collect();
    assert_eq!(left, ["good.psd"; 0]);

    // Not in the middle of a stroke, or of something that is not decided yet.
    let mut e = engine(&folder, true);
    e.new_canvas();
    e.draw_line();
    e.file_command(FileCommand::Open(good));
    e.act(Action::UseTool(ToolMode::Crop));
    assert!(e.app.crop().is_some());
    while (e.photoshop.as_ref()).is_some_and(|r| r.ready.is_none()) {
        let message = e.receiver.recv_timeout(Duration::from_secs(20)).unwrap();
        e.handle(message).unwrap();
    }
    assert!(!e.can_leave_for_photoshop());
    e.leave_for_photoshop();
    assert!(e.photoshop.is_some() && e.app.crop().is_some());
    e.app.leave_crop();
    e.update_canvas(Duration::ZERO);
    assert!(e.can_leave_for_photoshop());
}

#[test]
fn a_window_without_a_gallery_asks_first() {
    let folder = folder("psd-plain");
    let mut e = engine(&folder, false);
    e.draw_line();
    let path = folder.0.join("a.psd");
    e.export_psd(&path);
    e.file_command(FileCommand::Open(path));
    while e.photoshop.as_ref().unwrap().ready.is_none() {
        let message = e.receiver.recv_timeout(Duration::from_secs(20)).unwrap();
        e.handle(message).unwrap();
    }
    let converted = e.photoshop.as_ref().unwrap().ready.clone().unwrap();
    e.leave_for_photoshop();
    assert!(e.ui.is_asking() && e.document.title.is_none());
    assert!(converted.path.exists());
    e.ask(FileRequest::Discard(Leave::Convert(converted)));
    assert_eq!((e.document.name(), &e.document.path), ("a".into(), &None));
    assert!(e.is_unsaved() && e.undo_steps() == 0);
}

/// Android may have ended the app while the file was chosen.
#[test]
fn a_photoshop_file_may_be_what_starts_the_app() {
    let folder = folder("psd-early");
    let mut e = engine(&folder, true);
    e.new_canvas();
    e.draw_line();
    let path = folder.0.join("Mia.psd");
    e.export_psd(&path);
    e.save_everything();
    e.finish_saving();
    let session = folder.0.join("session.icreate");
    let kept = folder
        .0
        .join("gallery")
        .join(format!("{}.icreate", e.document.name()));
    fs::copy(&kept, &session).unwrap();
    for command in [
        FileCommand::Shared(path.clone()),
        FileCommand::Import(vec![path.clone()]),
    ] {
        let mut e = engine(&folder, true);
        let renderer = e.renderer.take();
        e.file_command(command);
        fs::copy(&kept, &session).unwrap();
        e.config.session = Some(session.clone());
        // What happens once there is a window.
        e.renderer = renderer;
        e.restore_session();
        e.take_early();
        assert!(e.photoshop.is_some());
        while (e.photoshop.as_ref()).is_some_and(|r| r.ready.is_none()) {
            let message = e.receiver.recv_timeout(Duration::from_secs(20)).unwrap();
            e.handle(message).unwrap();
        }
        e.leave_for_photoshop();
        while e.saver.is_busy() {
            e.pump_saver();
        }
        assert!(
            e.document.name().starts_with("Mia"),
            "{}",
            e.document.name()
        );
    }
}

#[test]
fn unusual_photoshop_files_can_be_painted_on() {
    let folder = folder("psd-odd");
    let mut e = engine(&folder, true);
    let path = folder.0.join("a.psd");
    for (width, height) in [(1, 1), (3, 700), (8192, 2)] {
        let size = CanvasSize::new(width, height);
        let mut layers = LayerStack::default();
        let id = layers.active().id;
        layers.get_mut(id).unwrap().name = "\u{1f98a}".repeat(200);
        let picture = [9, 90, 200, 255].repeat((width * height) as usize);
        let mut writer = switch_io::psd::Writer::create(&path, size, layers, &picture).unwrap();
        let coord = core_engine::TileCoord { x: 0, y: 0 };
        let tile = core_engine::TileId { layer: id, coord };
        writer
            .tile(tile, &[9, 90, 200, 255].repeat(256 * 256))
            .unwrap();
        writer.finish().unwrap();
        e.open_psd(FileCommand::Open(path.clone()));
        assert_eq!(e.flat()[..4], [9, 90, 200, 255], "{width} x {height}");
        assert_eq!(e.app.canvas, size);
        e.draw_line();
        e.act(Action::Undo);
        e.save_everything();
        assert_eq!(e.flat()[..4], [9, 90, 200, 255]);
    }
    // Several at once.
    let both = vec![path.clone(), path];
    e.open_psd(FileCommand::Import(both));
    assert_eq!(e.app.canvas, CanvasSize::new(8192, 2));
}

/// A drawing with more paint than the graphics card has room for.
#[test]
fn drawings_with_too_many_layers_for_the_device_become_one() {
    let folder = folder("psd-memory");
    let mut e = engine(&folder, true);
    e.new_canvas();
    let size = CanvasSize::new(1000, 1000);
    let mut layers = LayerStack::default();
    while layers.layers().len() < 5 {
        layers.add();
    }
    let path = folder.0.join("large.psd");
    let picture = [40, 90, 200, 255].repeat(1000 * 1000);
    let mut writer = switch_io::psd::Writer::create(&path, size, layers.clone(), &picture).unwrap();
    for (l, layer) in layers.layers().iter().enumerate() {
        for (i, coord) in size.tiles().enumerate() {
            let mut rgba = vec![0; 256 * 256 * 4];
            rgba[..4].copy_from_slice(&[l as u8, i as u8, 9, 255]);
            let layer = layer.id;
            writer
                .tile(core_engine::TileId { layer, coord }, &rgba)
                .unwrap();
        }
    }
    writer.finish().unwrap();
    e.open_psd(FileCommand::Open(path));
    let text = e.ui.notice_text().unwrap();
    assert!(text.contains("too much memory"), "{text}");
    assert_eq!(e.layer_names(), ["Picture"]);
    assert_eq!(e.flat()[..4], [40, 90, 200, 255]);
}

/// Not a check, but how long a tablet may be busy:
/// `cargo test --release -p app-shell -- --ignored --nocapture how_long_photoshop`
#[test]
#[ignore = "only prints timings"]
fn how_long_photoshop_files_take() {
    let folder = folder("psd-time");
    let mut e = engine(&folder, true);
    e.config.budget.gpu_tiles = 4096;
    e.ask(FileRequest::Leave(Leave::New(NewCanvas {
        size: CanvasSize::new(4096, 4096),
        ..small("Large", true)
    })));
    fill_test_layers(e.renderer.as_mut().unwrap(), 10).unwrap();
    let path = folder.0.join("large.psd");
    let started = Instant::now();
    e.export_photoshop(path.clone());
    let begun = started.elapsed();
    e.finish_jobs();
    let saved = started.elapsed();
    let bytes = fs::metadata(&path).unwrap().len();
    let started = Instant::now();
    e.open_psd(FileCommand::Open(path));
    println!(
        "{begun:?} to begin, {saved:?} to save {} MB, {:?} to open",
        bytes / 1_000_000,
        started.elapsed()
    );
}

/// The timelapse in front of the canvas is the one of the artwork behind it, for example.
#[test]
fn a_photoshop_file_waits_for_an_open_window() {
    let folder = folder("psd-window");
    let mut e = engine(&folder, true);
    e.new_canvas();
    e.draw_line();
    let path = folder.0.join("a.psd");
    e.export_psd(&path);
    let name = e.document.name();
    e.file_command(FileCommand::Open(path));
    e.ask(FileRequest::ShowTimelapse);
    assert!(e.ui.has_window());
    while e.photoshop.as_ref().unwrap().ready.is_none() {
        let message = e.receiver.recv_timeout(Duration::from_secs(20)).unwrap();
        e.handle(message).unwrap();
    }
    e.leave_for_photoshop();
    assert_eq!(e.document.name(), name);
    assert!(e.ui.go_back() && !e.ui.has_window());
    assert!(e.can_leave_for_photoshop());
}
