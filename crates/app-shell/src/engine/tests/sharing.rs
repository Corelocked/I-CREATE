//! The platform is only pretended here: tests must not touch the real clipboard.

use super::*;
use crate::{Clipping, Copying, NOTHING_TO_PASTE, Pasted};

/// Collects what the platform is asked for.
fn asked(e: &mut Engine) -> Receiver<ShellRequest> {
    let (sender, asked) = channel();
    e.config.on_request = Box::new(move |request| sender.send(request).unwrap());
    asked
}

impl Engine {
    /// Until the platform has got the copy.
    fn copied_picture(&mut self, asked: &Receiver<ShellRequest>, action: Action) -> Arc<Clipping> {
        self.act(action);
        for request in self.app.take_file_requests() {
            self.ask(request);
        }
        self.wait_for(|e| !e.sharing.copying);
        match asked.try_recv() {
            Ok(ShellRequest::Copy(clipping)) => clipping,
            other => panic!("{other:?}, {:?}", self.ui.notice_text()),
        }
    }

    pub(super) fn wait_for(&mut self, done: impl Fn(&Self) -> bool) {
        while !done(self) {
            let wait = Duration::from_secs(20);
            let message = self.receiver.recv_timeout(wait).expect("it never comes");
            self.handle(message).unwrap();
        }
    }

    fn paste_png(&mut self, png: &[u8]) {
        let picture = Pasted::Png(Arc::new(png.to_vec()));
        self.file_command(FileCommand::Pasted(Ok(picture)));
        self.wait_for_picture();
    }

    /// With the pixels of the active layer, wherever they are.
    fn layer(&mut self) -> Option<gpu_renderer::Cutout> {
        let renderer = self.renderer.as_mut().unwrap();
        renderer.canvas.cutout(&renderer.gpu)
    }

    fn select(&mut self, points: &[(f32, f32)]) {
        self.act(Action::UseTool(ToolMode::Lasso));
        self.drag(points);
        assert!(self.app.has_selection);
    }
}

const LAYER: Action = Action::Copy(Copying::Layer);
const CUT: Action = Action::Copy(Copying::Cut);

#[test]
fn what_is_copied_comes_back_at_the_same_place() {
    let folder = folder("copy");
    let mut e = engine(&folder, true);
    let asked = asked(&mut e);
    e.new_canvas();
    e.draw_line();
    let (line, steps) = (e.pixels(), e.undo_steps());
    let whole = e.layer().unwrap();
    let copy = e.copied_picture(&asked, LAYER);
    assert_eq!((copy.width, copy.height), (whole.width, whole.height));
    assert_eq!((e.pixels(), e.undo_steps()), (line.clone(), steps));
    e.file_command(FileCommand::Copied(Ok(())));
    assert_eq!(e.ui.notice_text(), Some("Copied"));

    e.act(Action::Paste);
    let requests = e.app.take_file_requests();
    assert_eq!(requests, [FileRequest::Paste]);
    requests.into_iter().for_each(|r| e.ask(r));
    assert_eq!(asked.try_recv(), Ok(ShellRequest::Paste));
    e.paste_png(&copy.png);
    assert!(e.app.moving().is_some());
    assert_eq!(e.layer_names(), ["Layer 1", "Pasted"]);
    e.act(Action::Confirm);
    assert_eq!(e.undo_steps(), steps + 1);
    assert_eq!(e.layer(), Some(whole));

    // Only what is selected, and it is one step to take it away.
    e.act(Action::Undo);
    e.select(&[(150.0, 50.0), (260.0, 50.0), (260.0, 150.0), (150.0, 150.0)]);
    let (steps, before) = (e.undo_steps(), e.layer().unwrap());
    assert_eq!(before.origin.x, 150);
    let cut = e.copied_picture(&asked, CUT);
    assert_eq!((cut.width, cut.height), (before.width, before.height));
    assert_eq!((e.undo_steps(), e.layer()), (steps + 1, None));
    e.paste_png(&cut.png);
    e.act(Action::Confirm);
    e.act(Action::Selection(SelectionOp::Nothing));
    assert_eq!(e.layer(), Some(before));
    assert_eq!(e.pixels(), line);

    // On a canvas where it does not fit there, it lands in the middle.
    e.ask(FileRequest::Leave(Leave::New(NewCanvas {
        size: CanvasSize::new(120, 120),
        ..small("", true)
    })));
    e.paste_png(&cut.png);
    e.act(Action::Confirm);
    let middle = e.layer().unwrap();
    assert!((middle.origin.x + middle.width as i32 / 2 - 60).abs() <= 1);
    assert_eq!(middle.width, cut.width);
}

#[test]
fn copying_all_takes_the_whole_picture() {
    let folder = folder("copy-all");
    let mut e = engine(&folder, true);
    let asked = asked(&mut e);
    e.new_canvas();
    let copy = e.copied_picture(&asked, Action::Copy(Copying::All));
    assert_eq!((copy.width, copy.height), (300, 200));
    assert!(copy.rgba == [255; 300 * 200 * 4]);
    // Cutting without a selection empties the layer.
    e.draw_line();
    let steps = e.undo_steps();
    e.copied_picture(&asked, CUT);
    assert_eq!((e.paint(), e.undo_steps()), (0, steps + 1));
    // Then there is nothing left.
    for (action, notice) in [
        (LAYER, "There is no paint to copy on this layer"),
        (CUT, "There is no paint to copy on this layer"),
    ] {
        e.act(action);
        let requests = e.app.take_file_requests();
        requests.into_iter().for_each(|r| e.ask(r));
        assert!(!e.sharing.copying);
        assert_eq!(e.ui.notice_text(), Some(notice));
    }
    e.act(Action::Undo);
    let mut layer = e
        .renderer
        .as_ref()
        .unwrap()
        .canvas
        .layers()
        .active()
        .clone();
    layer.visible = false;
    e.app.layer(LayerOp::Update(layer));
    e.app.layer(LayerOp::Commit);
    e.update_canvas(Duration::ZERO);
    let steps = e.undo_steps();
    e.ask(FileRequest::Copy(Copying::Cut));
    assert_eq!(e.ui.notice_text(), Some("This layer is hidden"));
    assert_eq!(e.undo_steps(), steps);
    assert!(asked.try_recv().is_err());
}

#[test]
fn pasting_works_whatever_is_going_on() {
    let folder = folder("paste-states");
    let mut e = engine(&folder, true);
    let _asked = asked(&mut e);
    let photo = blue_picture(&folder, "a.png", 50, 50);
    let png = std::fs::read(&photo).unwrap();
    type Begin = fn(&mut Engine, &Path);
    let busy: [(&str, Begin); 7] = [
        ("moving", |e, _| e.act(Action::UseTool(ToolMode::Move))),
        ("a photo", |e, path| e.add(path)),
        ("adjusting", |e, _| {
            e.act(Action::UseTool(ToolMode::Adjust));
            e.app.adjusting_mut().unwrap().adjustment.invert = true;
        }),
        ("a gradient", |e, _| {
            e.act(Action::UseTool(ToolMode::Gradient));
            e.drag(&[(20.0, 20.0), (120.0, 110.0)]);
        }),
        ("cropping", |e, _| e.act(Action::UseTool(ToolMode::Crop))),
        ("liquify", |e, _| {
            e.act(Action::UseTool(ToolMode::Liquify));
            e.drag(&[(100.0, 100.0), (120.0, 110.0)]);
        }),
        ("a selection", |e, _| {
            e.select(&[(10.0, 10.0), (60.0, 10.0), (60.0, 60.0)]);
        }),
    ];
    for (what, begin) in busy {
        e.new_canvas();
        e.draw_line();
        begin(&mut e, &photo);
        let count = e.layer_names().len();
        // First the shortcut, then the answer.
        e.act(Action::Paste);
        let requests = e.app.take_file_requests();
        requests.into_iter().for_each(|r| e.ask(r));
        e.paste_png(&png);
        assert!(e.app.moving().is_some(), "{what}");
        assert!(e.app.adjusting().is_none() && e.app.crop().is_none());
        assert!(e.app.gradient().is_none(), "{what}");
        assert_eq!(e.layer_names().len(), count + 1, "{what}");
        let steps = e.undo_steps();
        e.act(Action::Abandon);
        assert_eq!(e.layer_names().len(), count, "{what}");
        assert_eq!(e.undo_steps(), steps, "{what}");
        e.paste_png(&png);
        e.act(Action::Confirm);
        assert_eq!(e.undo_steps(), steps + 1, "{what}");
        assert!(e.can_record() && e.autosave_due().is_some(), "{what}");
    }
}

#[test]
fn a_stroke_goes_on_while_the_clipboard_answers() {
    let folder = folder("paste-stroke");
    let mut e = engine(&folder, true);
    let png = std::fs::read(blue_picture(&folder, "a.png", 50, 50)).unwrap();
    e.new_canvas();
    let pointer = |e: &mut Engine, phase, x| {
        e.app.handle(super::mouse(phase, x, 100.0));
        e.update_canvas(Duration::ZERO);
    };
    pointer(&mut e, Phase::Down, 20.0);
    pointer(&mut e, Phase::Move, 60.0);
    // Not in the middle of it.
    e.act(Action::Paste);
    e.act(LAYER);
    assert!(e.app.take_file_requests().is_empty());
    e.file_command(FileCommand::Copied(Ok(())));
    e.paste_png(&png);
    assert!(e.app.is_drawing() && e.adding.is_some());
    pointer(&mut e, Phase::Up, 90.0);
    e.place_picture();
    e.update_canvas(Duration::ZERO);
    assert!(e.app.moving().is_some());
    assert_eq!(e.layer_names().len(), 2);
}

#[test]
fn kind_words_if_there_is_nothing_to_paste() {
    let folder = folder("paste-nothing");
    let mut e = engine(&folder, true);
    let asked = asked(&mut e);
    // The gallery has no layers.
    e.ask(FileRequest::Paste);
    assert!(asked.try_recv().is_err());
    e.new_canvas();
    e.file_command(FileCommand::Pasted(Err(NOTHING_TO_PASTE.into())));
    assert_eq!(e.ui.notice_text(), Some(NOTHING_TO_PASTE));
    for bad in [&b""[..], b"\x89PNG\r\n\x1a\n", b"hello"] {
        e.paste_png(bad);
        let notice = e.ui.notice_text().unwrap();
        assert!(
            notice.starts_with("Could not add the picture: "),
            "{notice}"
        );
        assert!(e.app.moving().is_none() && !e.is_unsaved());
    }
    while e.layer_names().len() < LayerStack::MAX_LAYERS {
        e.app.layer(LayerOp::Add);
        e.update_canvas(Duration::ZERO);
    }
    e.ask(FileRequest::Paste);
    assert_eq!(e.ui.notice_text(), Some(TOO_MANY_LAYERS));
    assert!(asked.try_recv().is_err());
}

#[test]
fn a_hasty_paste_waits_for_the_copy() {
    let folder = folder("hasty");
    let mut e = engine(&folder, true);
    let asked = asked(&mut e);
    e.new_canvas();
    e.draw_line();
    e.ask(FileRequest::Copy(Copying::Layer));
    e.ask(FileRequest::Paste);
    e.ask(FileRequest::Copy(Copying::Layer));
    assert!(asked.try_recv().is_err());
    e.wait_for(|e| !e.sharing.copying);
    assert!(matches!(asked.try_recv(), Ok(ShellRequest::Copy(_))));
    assert_eq!(asked.try_recv(), Ok(ShellRequest::Paste));
    assert!(asked.try_recv().is_err());
}

#[test]
fn devices_with_an_outbox_get_files_to_share() {
    let folder = folder("share-out");
    let mut e = engine(&folder, true);
    let asked = asked(&mut e);
    let outbox = folder.0.join("out");
    e.config.outbox = Some(outbox.clone());
    e.ask(FileRequest::Leave(Leave::New(small("Fox", true))));
    e.draw_line();
    e.ask(FileRequest::Copy(Copying::Layer));
    e.wait_for(|e| !e.sharing.copying);
    let Ok(ShellRequest::CopyFile(copy)) = asked.try_recv() else {
        panic!("no file")
    };
    assert!(copy.starts_with(&outbox));
    let png = std::fs::read(&copy).unwrap();
    assert!(crate::clipping::place(&png).is_some());
    e.file_command(FileCommand::Pasted(Ok(Pasted::File(copy))));
    e.wait_for_picture();
    e.act(Action::Confirm);
    assert_eq!(e.layer_names(), ["Layer 1", "Picture"]);

    e.ask(FileRequest::Share);
    let file = outbox.join("Fox.png");
    assert!(file.is_file());
    assert_eq!(asked.try_recv(), Ok(ShellRequest::Share(file)));
}

#[test]
fn pictures_from_other_apps_find_a_canvas() {
    let folder = folder("shared");
    let mut e = engine(&folder, true);
    let path = blue_picture(&folder, "Holiday.png", 90, 40);
    let arrive = |e: &mut Engine| {
        e.wait_for(|e| e.app.moving().is_some() || e.can_place_picture());
        e.wait_for_picture();
        e.finish_jobs();
        assert!(!e.app.in_gallery && e.app.moving().is_some());
        e.act(Action::Confirm);
    };
    // Nothing is open, so it gets a canvas of its size.
    assert!(e.app.in_gallery);
    e.file_command(FileCommand::Shared(path.clone()));
    arrive(&mut e);
    assert_eq!((e.size().width, e.size().height), (90, 40));
    assert_eq!((e.paint(), e.document.name().as_str()), (3600, "Holiday"));
    // Now there is one open, which gets another layer.
    e.file_command(FileCommand::Shared(path.clone()));
    arrive(&mut e);
    assert_eq!(e.layer_names(), ["Layer 1", "Holiday", "Holiday"]);
    // The one before is saved first.
    e.ask(FileRequest::ShowGallery);
    e.file_command(FileCommand::Shared(path.clone()));
    arrive(&mut e);
    assert_eq!(e.layer_names().len(), 2);
    assert_eq!(e.document.name(), "Holiday 2");
    e.save_everything();
    assert_eq!(e.names(), ["Holiday", "Holiday 2"]);

    // Choosing something else meanwhile gives it up.
    e.ask(FileRequest::ShowGallery);
    e.file_command(FileCommand::Shared(path.clone()));
    e.new_canvas();
    assert!(e.adding.is_none());
    assert_eq!(e.layer_names().len(), 1);

    // It may be what started the app.
    let mut e = engine(&folder, true);
    let renderer = e.renderer.take();
    e.file_command(FileCommand::Shared(path));
    assert!(e.adding.is_none());
    e.renderer = renderer;
    e.take_early();
    arrive(&mut e);
    assert_eq!(e.document.name(), "Holiday 3");

    // Files that cannot be read do not make a canvas.
    e.ask(FileRequest::ShowGallery);
    let bad = folder.0.join("bad.jpg");
    std::fs::write(&bad, b"\xff\xd8\xff\xe0 no").unwrap();
    e.file_command(FileCommand::Shared(bad));
    e.wait_for(|e| e.adding.is_none());
    assert!(e.app.in_gallery);
    let notice = e.ui.notice_text().unwrap();
    assert!(notice.starts_with("Could not add bad.jpg: "), "{notice}");
}

#[test]
fn the_reference_picture_stays_with_the_artwork() {
    let folder = folder("reference");
    let mut e = engine(&folder, true);
    let path = blue_picture(&folder, "ref.png", 80, 60);
    let choose = |e: &mut Engine| {
        e.file_command(FileCommand::SetReference(path.clone()));
        e.wait_for(|e| e.sharing.fetching.is_none());
    };
    e.new_canvas();
    choose(&mut e);
    assert!(e.ui.reference.is_open());
    assert!(!e.is_unsaved(), "nothing is painted yet");
    assert_eq!(e.ui.notice_text(), None);
    e.draw_line();
    let pixels = e.pixels();
    let (steps, layers) = (e.undo_steps(), e.layer_names());
    e.save_everything();
    let first = e.document.path.clone().unwrap();
    // Another artwork does not have it.
    e.new_canvas();
    assert!(!e.ui.reference.is_open() && e.saver.reference.is_none());
    e.draw_line();
    e.ask(FileRequest::Leave(Leave::Open(first.clone())));
    e.wait_for(|e| e.sharing.fetching.is_none());
    assert!(e.ui.reference.is_open());
    assert!(!e.is_unsaved(), "it is in the file already");
    assert_eq!(e.pixels(), pixels);
    assert_eq!(e.layer_names(), layers);
    assert!(e.undo_steps() <= steps);
    // Closing it is a change like any other.
    e.ui.reference.close();
    e.keep_reference();
    assert!(e.is_unsaved() && e.autosave_due().is_some());
    e.save_everything();
    assert!(!e.is_unsaved());
    assert_eq!(document_io::read_reference(&first).unwrap(), None);
    choose(&mut e);
    assert!(e.is_unsaved());
    e.save_everything();
    assert!(document_io::read_reference(&first).unwrap().is_some());

    // The session file has it as well.
    let mut e = engine(&folder, false);
    choose(&mut e);
    e.draw_line();
    e.save_everything();
    let mut e = engine(&folder, false);
    e.wait_for(|e| e.sharing.fetching.is_none());
    assert!(e.ui.reference.is_open());
    assert_eq!(e.pixels(), pixels);

    // Whatever is wrong with it, the artwork opens, and keeps what it had.
    let bad = folder.0.join("gallery").join("bad.icreate");
    e.saver.reference = Some(Arc::new(b"nonsense".to_vec()));
    e.ask(FileRequest::Leave(Leave::Quit));
    e.save(Target::Copy(bad.clone()));
    e.finish_jobs();
    e.ask(FileRequest::Discard(Leave::Open(bad)));
    e.wait_for(|e| e.sharing.fetching.is_none());
    assert!(!e.ui.reference.is_open());
    assert_eq!(e.pixels(), pixels);
}

#[test]
fn the_overview_follows_the_canvas_and_then_rests() {
    let folder = folder("overview");
    let mut e = engine(&folder, true);
    e.new_canvas();
    assert!(!e.overview_is_due());
    e.ask(FileRequest::ShowOverview);
    let rest = |e: &mut Engine| {
        let mut rounds = 0;
        while e.overview_is_due() {
            e.update_overview();
            std::thread::sleep(Duration::from_millis(1));
            rounds += 1;
            assert!(rounds < 5000, "it never rests");
        }
        rounds
    };
    assert!(rest(&mut e) > 0);
    assert!(e.ui.reference.shows_canvas);
    let steps = e.undo_steps();
    e.draw_line();
    assert!(rest(&mut e) > 0);
    assert_eq!(rest(&mut e), 0);
    assert_eq!(e.undo_steps(), steps + 1);
    // Not while something is in the air, and not behind the gallery.
    e.act(Action::UseTool(ToolMode::Move));
    e.drag(&[(130.0, 100.0), (130.0, 120.0)]);
    assert!(!e.overview_is_due());
    e.act(Action::Confirm);
    assert!(e.overview_is_due());
    e.ask(FileRequest::ShowGallery);
    assert!(!e.overview_is_due());
    // It is not part of the artwork.
    assert!(e.saver.reference.is_none());
    e.ui.reference.close();
    e.keep_reference();
    assert!(!e.ui.reference.is_open() && !e.overview_is_due());
}

#[test]
fn a_reference_picture_chosen_during_a_save_is_saved_as_well() {
    let folder = folder("reference-busy");
    let mut e = engine(&folder, true);
    let path = blue_picture(&folder, "ref.png", 80, 60);
    e.new_canvas();
    e.draw_line();
    e.save_kept();
    assert!(e.saver.is_busy());
    e.file_command(FileCommand::SetReference(path));
    e.wait_for(|e| e.sharing.fetching.is_none());
    e.save_everything();
    assert!(!e.is_unsaved());
    let file = e.document.path.clone().unwrap();
    assert!(document_io::read_reference(&file).unwrap().is_some());
    // The other way round, and leaving at once.
    e.draw_line();
    e.save_kept();
    e.ui.reference.close();
    e.keep_reference();
    e.ask(FileRequest::Leave(Leave::New(small("", true))));
    e.finish_jobs();
    e.finish_jobs();
    assert_eq!(document_io::read_reference(&file).unwrap(), None);
}

#[test]
fn a_reference_picture_that_comes_too_late_leaves_no_message() {
    let folder = folder("reference-late");
    let mut e = engine(&folder, true);
    let path = blue_picture(&folder, "ref.png", 80, 60);
    e.new_canvas();
    e.file_command(FileCommand::SetReference(path));
    assert_eq!(e.ui.notice_text(), Some(READING));
    e.new_canvas();
    assert_eq!(e.ui.notice_text(), None);
    assert!(!e.ui.reference.is_open() && e.saver.reference.is_none());
}

#[test]
fn a_cut_is_one_step_whatever_is_going_on() {
    let folder = folder("cut-states");
    let mut e = engine(&folder, true);
    let asked = asked(&mut e);
    type Begin = fn(&mut Engine);
    let states: [(&str, Begin); 5] = [
        ("liquify", |e| {
            e.act(Action::UseTool(ToolMode::Liquify));
            e.drag(&[(100.0, 100.0), (120.0, 110.0)]);
        }),
        ("adjusting", |e| {
            e.act(Action::UseTool(ToolMode::Adjust));
            e.app.adjusting_mut().unwrap().adjustment.invert = true;
        }),
        ("a gradient", |e| {
            e.act(Action::UseTool(ToolMode::Gradient));
            e.drag(&[(20.0, 20.0), (120.0, 110.0)]);
        }),
        ("cropping", |e| e.act(Action::UseTool(ToolMode::Crop))),
        ("moving", |e| {
            e.act(Action::UseTool(ToolMode::Move));
            e.drag(&[(130.0, 100.0), (130.0, 120.0)]);
        }),
    ];
    for (what, begin) in states {
        e.new_canvas();
        e.act(Action::UseTool(ToolMode::Paint));
        e.draw_line();
        begin(&mut e);
        e.copied_picture(&asked, CUT);
        assert_eq!(e.paint(), 0, "{what}");
        assert!(e.app.crop().is_none() && !e.app.is_undecided(), "{what}");
        let steps = e.undo_steps();
        e.act(Action::Undo);
        assert_eq!(e.undo_steps(), steps - 1, "{what}");
        assert!(e.paint() > 0, "{what}");
        e.act(Action::Redo);
        assert_eq!(e.paint(), 0, "{what}");
        // Saved in the middle of it.
        e.act(Action::Undo);
        e.save_kept();
        e.copied_picture(&asked, CUT);
        e.save_everything();
        assert!(!e.is_unsaved(), "{what}");
        let path = e.document.path.clone().unwrap();
        e.new_canvas();
        e.ask(FileRequest::Leave(Leave::Open(path)));
        assert_eq!(e.paint(), 0, "{what}");
    }
}

#[test]
fn a_shared_picture_waits_until_the_last_artwork_is_saved() {
    let folder = folder("shared-unsaved");
    let mut e = engine(&folder, true);
    let path = blue_picture(&folder, "Holiday.png", 90, 40);
    e.new_canvas();
    e.draw_line();
    // Still being saved while the picture arrives.
    e.file_request(FileRequest::ShowGallery);
    assert!(e.saver.is_busy());
    e.file_command(FileCommand::Shared(path));
    e.wait_for(|e| e.adding.is_none());
    assert!(e.app.in_gallery && e.is_unsaved());
    e.finish_jobs();
    e.finish_jobs();
    e.wait_for_picture();
    assert!(e.app.moving().is_some());
    e.act(Action::Abandon);
    assert_eq!(e.layer_names(), ["Layer 1"]);
    assert_eq!((e.size().width, e.size().height), (90, 40));
}

#[test]
fn copies_show_what_the_mask_shows_and_folders_are_refused() {
    let folder = folder("copy-masked");
    let mut e = engine(&folder, true);
    let asked = asked(&mut e);
    e.new_canvas();
    e.draw_line();
    let paint = e.layer().unwrap();
    let id = e.renderer.as_ref().unwrap().canvas.layers().active().id;
    {
        let Renderer { gpu, canvas, .. } = e.renderer.as_mut().unwrap();
        canvas.add_mask(gpu, id).unwrap();
        canvas.invert_mask(gpu, id).unwrap();
        canvas.select_layer(gpu, id);
    }
    assert_eq!(e.layer(), None, "all of it is hidden");
    {
        let Renderer { gpu, canvas, .. } = e.renderer.as_mut().unwrap();
        canvas.edit_layers(gpu, |layers| {
            layers.get_mut(id).unwrap().mask.as_mut().unwrap().on = false;
        });
        canvas.commit_edit();
    }
    assert!(e.layer() == Some(paint), "a mask that is off hides nothing");
    let refused = |e: &mut Engine| {
        for action in [LAYER, CUT] {
            e.ui.clear_notice();
            e.act(action);
            for request in e.app.take_file_requests() {
                e.ask(request);
            }
            let surface = e.renderer.as_ref().unwrap().canvas.layers().surface();
            let notice = e.ui.notice_text();
            assert!(
                !e.sharing.copying && notice.is_some(),
                "{action:?} {surface:?} {notice:?}"
            );
        }
        assert!(asked.try_recv().is_err());
    };
    let Renderer { gpu, canvas, .. } = e.renderer.as_mut().unwrap();
    canvas.select_mask(gpu, id);
    refused(&mut e);
    let Renderer { gpu, canvas, .. } = e.renderer.as_mut().unwrap();
    canvas.add_folder(gpu).unwrap();
    refused(&mut e);
}
