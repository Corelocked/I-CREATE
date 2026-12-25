//! Everything that can be going on at the same time, and in each other's way.

use super::photoshop::assert_close;
use super::*;
use crate::{
    Copying, EditKey, GradientChoice, GuideKind, Handles, KeyPress, OwnBrush, Pasted, SymmetryKind,
    TextAnswer,
};
use core_engine::{Spot, ViewTransform};

const EVERY_TOOL: [ToolMode; 16] = [
    ToolMode::Gradient,
    ToolMode::Text,
    ToolMode::Paint,
    ToolMode::Erase,
    ToolMode::Smudge,
    ToolMode::Liquify,
    ToolMode::Adjust,
    ToolMode::Pick,
    ToolMode::Lasso,
    ToolMode::Wand,
    ToolMode::Fill,
    ToolMode::LassoFill,
    ToolMode::Move,
    ToolMode::Move,
    ToolMode::Line,
    ToolMode::Crop,
];

struct Random(u64);

impl Random {
    fn below(&mut self, below: usize) -> usize {
        self.0 = (self.0)
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((self.0 >> 33) % below as u64) as usize
    }

    fn place(&mut self) -> (f32, f32) {
        (self.below(300) as f32, self.below(200) as f32)
    }
}

impl Engine {
    fn layer_op(&mut self, op: LayerOp) {
        self.app.layer(op);
        self.update_canvas(Duration::ZERO);
    }

    fn press_key(&mut self, key: EditKey) {
        self.input(InputEvent::Key(KeyPress {
            key: Some(key),
            ..KeyPress::default()
        }));
        self.update_canvas(Duration::ZERO);
    }

    /// What the app thinks and what the canvas does are the same, and there is never more than
    /// one thing to decide.
    fn expect_agreement(&self, at: &str) {
        let canvas = self.canvas();
        let app = &self.app;
        assert_eq!(app.moving().is_some(), canvas.is_moving(), "{at}: moving");
        let adjusting = app.adjusting().is_some();
        assert_eq!(adjusting, canvas.is_adjusting(), "{at}: adjusting");
        assert_eq!(app.canvas, canvas.size(), "{at}");
        assert_eq!(app.surface, canvas.layers().surface(), "{at}");
        let undecided = [
            app.moving().is_some(),
            adjusting,
            app.crop().is_some(),
            app.is_moving_guide(),
            app.gradient().is_some(),
            app.texting().is_some(),
        ];
        let count = undecided.iter().filter(|u| **u).count();
        assert!(count <= 1, "{at}: {undecided:?}");
        let mode = app.mode();
        if mode != ToolMode::Pick {
            assert_eq!(mode == ToolMode::Move, undecided[0], "{at}: {mode:?}");
            assert_eq!(mode == ToolMode::Adjust, undecided[1], "{at}: {mode:?}");
            assert_eq!(mode == ToolMode::Crop, undecided[2], "{at}: {mode:?}");
        }
        assert_eq!(app.can_abandon(), count > 0, "{at}");
        assert_eq!(app.gradient().is_some(), canvas.is_filling(), "{at}");
        assert!(app.texting().is_some() || !canvas.is_texting(), "{at}");
        if app.text_question().is_some() {
            assert_eq!(count, 0, "{at}: asks while {undecided:?}");
            assert!(
                app.is_on_text() && !app.in_gallery,
                "{at}: asks about nothing"
            );
        }
        if app.is_undecided() {
            assert!(!self.can_record() && self.autosave_due().is_none(), "{at}");
        }
    }

    /// Nothing that is not decided yet is decided by looking.
    fn settled_pixels(&mut self) -> Option<Vec<u8>> {
        (!self.app.is_undecided()).then(|| self.pixels())
    }

    fn drag_handles(&mut self, random: &mut Random) {
        let handles = [Handles::Move, Handles::Distort, Handles::Warp][random.below(3)];
        if let Some(moving) = self.app.moving_mut() {
            moving.set_handles(handles);
        }
        self.drag(&[random.place(), random.place()]);
    }

    fn erase_with_the_pen(&mut self, points: [(f32, f32); 2]) {
        for (phase, (x, y)) in [
            (Phase::Down, points[0]),
            (Phase::Move, points[1]),
            (Phase::Up, points[1]),
        ] {
            self.app.handle(InputEvent::Pointer(InputSample {
                pointer_id: 7,
                tool: Tool::Eraser,
                phase,
                button: PointerButton::Primary,
                pos: Vec2::new(x, y),
                pressure: 0.7,
                tilt: 0.0,
                azimuth: 0.0,
                timestamp: Duration::ZERO,
            }));
            self.update_canvas(Duration::ZERO);
        }
    }

    /// Start a text, or change the one that is being written.
    fn write(&mut self, random: &mut Random) -> String {
        self.act(Action::UseTool(ToolMode::Text));
        if self.app.texting().is_none() {
            let at = random.place();
            self.drag(&[at, at]);
        }
        let Some(texting) = self.app.texting_mut() else {
            return "no text".into();
        };
        let block = &mut texting.block;
        let what = random.below(10);
        match what {
            0 => block.content.clear(),
            1 => block.bold = !block.bold,
            2 => block.size = 20.0 + random.below(60) as f32,
            3 => block.angle = random.below(6) as f32,
            4 => block.letter_spacing = 0.1,
            _ => block.content += ["Fox", "\n", " \u{f1}g", "W"][random.below(4)],
        }
        if what == 5 {
            self.app.set_text_outline(0.1);
        }
        self.update_canvas(Duration::ZERO);
        // Or it is not drawn yet when the next thing happens.
        if random.below(3) > 0 {
            self.wait_for_texts();
        }
        format!("write {what}")
    }

    fn answer(&mut self, random: &mut Random) -> String {
        let answers = [
            TextAnswer::NewLayer,
            TextAnswer::ToPaint,
            TextAnswer::Cancel,
        ];
        let answer = answers[random.below(3)];
        let asked = self.app.answer_text(answer);
        self.update_canvas(Duration::ZERO);
        format!("{answer:?} {asked}")
    }

    fn wait_for_texts(&mut self) {
        while self.writing.is_waiting() {
            let wait = Duration::from_secs(20);
            let message = self.receiver.recv_timeout(wait).expect("it never comes");
            self.handle(message).unwrap();
            self.update_canvas(Duration::ZERO);
        }
    }

    /// Out as a Photoshop file and in again, whatever is going on.
    fn through_photoshop(&mut self, path: &Path, compare: bool) {
        self.export_psd(path);
        let before = self.settled_pixels();
        self.file_command(FileCommand::Open(path.into()));
        self.wait_for(|e| e.photoshop.as_ref().is_none_or(|r| r.ready.is_some()));
        self.leave_for_photoshop();
        if self.photoshop.is_some() {
            // The guide or the crop is still being decided.
            assert!(self.app.can_abandon());
            self.act(Action::Abandon);
            self.leave_for_photoshop();
        }
        while self.saver.is_busy() {
            self.pump_saver();
            std::thread::sleep(Duration::from_millis(1));
        }
        let notice = self.ui.notice_text().unwrap_or_default().to_owned();
        assert!(notice.starts_with("Opened as a new artwork"), "{notice:?}");
        assert_eq!(self.undo_steps(), 0);
        if compare && let Some(before) = before {
            assert_close(&before, &self.pixels());
        }
    }

    fn random_step(&mut self, png: &[u8], random: &mut Random) -> String {
        let any_layer = |e: &Self, random: &mut Random| {
            let layers = e.canvas().layers().layers();
            layers[random.below(layers.len())].id
        };
        if self.app.text_question().is_some() && random.below(3) == 0 {
            return self.answer(random);
        }
        match random.below(58) {
            0..=2 => {
                self.drag(&[random.place(), random.place(), random.place()]);
                "drag".into()
            }
            3..=8 => {
                let tool = EVERY_TOOL[random.below(EVERY_TOOL.len())];
                self.act(Action::UseTool(tool));
                if self.app.moving().is_some() {
                    self.drag_handles(random);
                }
                if let Some(adjusting) = self.app.adjusting_mut() {
                    adjusting.adjustment.invert = true;
                }
                if let Some(crop) = self.app.crop_mut() {
                    let (x, y) = random.place();
                    let lo = glam::ivec2(x as i32 / 4, y as i32 / 4);
                    crop.set_frame([lo, lo + glam::ivec2(280, 190)]);
                }
                self.update_canvas(Duration::ZERO);
                format!("{tool:?}")
            }
            9 | 10 => {
                self.drag_handles(random);
                "handles".into()
            }
            11 => {
                let action = [Action::Confirm, Action::Abandon][random.below(2)];
                self.act(action);
                format!("{action:?}")
            }
            12 => {
                let key = [EditKey::Enter, EditKey::Escape][random.below(2)];
                self.press_key(key);
                format!("{key:?}")
            }
            13 | 14 => {
                let action = [Action::Undo, Action::Redo][random.below(2)];
                self.act(action);
                format!("{action:?}")
            }
            15..=20 => {
                let vertical = random.below(2) == 0;
                let layer = any_layer(self, random);
                let folder = self.canvas().layers().get(any_layer(self, random));
                let parent = folder.filter(|l| l.is_folder()).map(|l| l.id);
                let at = random.below(self.canvas().layers().layers().len() + 1);
                let op = match random.below(14) {
                    0 => LayerOp::Add,
                    1 => LayerOp::Duplicate,
                    2 => LayerOp::AddFolder,
                    3 | 4 => LayerOp::AddMask,
                    5 => LayerOp::InvertMask,
                    6 => LayerOp::ApplyMask,
                    7 => LayerOp::SelectMask(layer),
                    8 => LayerOp::MergeDown,
                    9 => LayerOp::Flip { vertical },
                    10 | 11 => LayerOp::Move(layer, Spot { parent, at }),
                    12 => LayerOp::OpenFolder(layer, vertical),
                    _ => LayerOp::Select(layer),
                };
                let name = format!("{op:?}");
                self.layer_op(op);
                name
            }
            21 | 22 => {
                let kinds = [GuideKind::Ruler, GuideKind::Perspective, GuideKind::Off];
                let kind = kinds[random.below(3)];
                self.app.set_guide(kind);
                self.app.move_guide();
                self.update_canvas(Duration::ZERO);
                format!("{kind:?}")
            }
            23 => {
                let sizes = [(300, 200), (250, 270), (600, 400)];
                let (width, height) = sizes[random.below(3)];
                self.app.resize(CanvasSize::new(width, height));
                self.update_canvas(Duration::ZERO);
                format!("resize {width}")
            }
            24 => {
                let op = [SelectionOp::Invert, SelectionOp::Erase, SelectionOp::Cut];
                let op = op[random.below(3)];
                self.act(Action::Selection(op));
                format!("{op:?}")
            }
            25 | 26 => {
                let what = [Copying::Layer, Copying::Cut, Copying::All][random.below(3)];
                self.ask(FileRequest::Copy(what));
                self.wait_for(|e| !e.sharing.copying);
                format!("copy {what:?}")
            }
            27 | 28 => {
                let picture = Pasted::Png(Arc::new(png.to_vec()));
                self.file_command(FileCommand::Pasted(Ok(picture)));
                self.wait_for_picture();
                "paste".into()
            }
            29 => {
                self.file_command(FileCommand::Back);
                self.finish_jobs();
                self.update_canvas(Duration::ZERO);
                "back".into()
            }
            30 => {
                self.ask(FileRequest::Save);
                "save".into()
            }
            31 => {
                self.handle(Message::Pause).unwrap();
                "pause".into()
            }
            32 => {
                self.destroy_surface();
                "no window".into()
            }
            33..=39 => self.write(random),
            40..=42 => {
                let choices = [
                    GradientChoice::Fading,
                    GradientChoice::BlackWhite,
                    GradientChoice::Ready(random.below(10)),
                ];
                let gradients = &mut self.app.shelf.gradients;
                crate::gradients::choose(gradients, choices[random.below(3)]);
                gradients.reversed = random.below(2) == 0;
                if random.below(2) == 0 {
                    gradients.kind = "round".into();
                }
                self.act(Action::UseTool(ToolMode::Gradient));
                self.drag(&[random.place(), random.place()]);
                "gradient".into()
            }
            43..=45 => {
                // Wet and dual ones among them.
                let index = random.below(self.app.shelf.brushes().len());
                if random.below(3) == 0 {
                    self.app.shelf.choose_own(OwnBrush::Eraser, Some(index));
                    self.act(Action::UseEraser);
                } else {
                    self.app.choose_brush(index);
                }
                self.update_canvas(Duration::ZERO);
                self.drag(&[random.place(), random.place(), random.place()]);
                format!("brush {index}")
            }
            46 | 47 => {
                self.erase_with_the_pen([random.place(), random.place()]);
                "pen's eraser".into()
            }
            48..=50 => self.answer(random),
            51 => {
                let kinds = [SymmetryKind::Off, SymmetryKind::Four, SymmetryKind::Around];
                self.app.symmetry.kind = kinds[random.below(3)];
                format!("{:?}", self.app.symmetry.kind)
            }
            52 => "photoshop".into(),
            53 => {
                self.ask(FileRequest::ShowOverview);
                "overview".into()
            }
            _ => self.interrupted_stroke(png, random),
        }
    }

    /// Something happens while the pen is on the canvas.
    fn interrupted_stroke(&mut self, png: &[u8], random: &mut Random) -> String {
        let tool = [Tool::Pen, Tool::Pen, Tool::Eraser, Tool::Mouse][random.below(4)];
        let (from, to) = (random.place(), random.place());
        self.hold_down(tool, Phase::Down, from);
        self.hold_down(tool, Phase::Move, random.place());
        let what = random.below(10);
        match what {
            0 => self.handle(Message::Pause).unwrap(),
            1 => _ = self.destroy_surface(),
            2 => self.handle(Message::ReleasePointers).unwrap(),
            3 => {
                self.file_command(FileCommand::Back);
                self.finish_jobs();
            }
            4 => self.press_key([EditKey::Enter, EditKey::Escape][random.below(2)]),
            5 | 6 => {
                let tool = EVERY_TOOL[random.below(EVERY_TOOL.len())];
                self.input(InputEvent::Action(Action::UseTool(tool)));
            }
            7 => {
                let picture = Pasted::Png(Arc::new(png.to_vec()));
                self.file_command(FileCommand::Pasted(Ok(picture)));
            }
            8 => {
                let action = [Action::Undo, Action::Redo, Action::Paste][random.below(3)];
                self.input(InputEvent::Action(action));
            }
            _ => self.hold_down(Tool::Finger, Phase::Down, to),
        }
        self.update_canvas(Duration::ZERO);
        self.hold_down(tool, Phase::Move, to);
        let ends = [Phase::Up, Phase::Up, Phase::Cancel][random.below(3)];
        self.hold_down(tool, ends, to);
        self.hold_down(Tool::Finger, Phase::Up, to);
        self.wait_for_picture();
        format!("{tool:?} interrupted by {what}")
    }

    fn hold_down(&mut self, tool: Tool, phase: Phase, (x, y): (f32, f32)) {
        self.input(InputEvent::Pointer(InputSample {
            pointer_id: 20 + tool as u64,
            tool,
            phase,
            button: PointerButton::Primary,
            pos: Vec2::new(x, y),
            pressure: 0.7,
            tilt: 0.0,
            azimuth: 0.0,
            timestamp: Duration::ZERO,
        }));
        self.update_canvas(Duration::ZERO);
    }
}

/// For more of them: `ICREATE_SEEDS=16..400 cargo test -p app-shell whatever_happens`
#[test]
fn whatever_happens_next_the_app_and_the_canvas_agree() {
    let folder = folder("meeting");
    let png = std::fs::read(blue_picture(&folder, "a.png", 90, 70)).unwrap();
    let seeds = std::env::var("ICREATE_SEEDS").ok();
    let seeds = seeds.and_then(|seeds| {
        let (from, to) = seeds.split_once("..")?;
        Some(from.parse().ok()?..to.parse().ok()?)
    });
    let failed: Vec<u64> = (seeds.unwrap_or(0..16))
        .filter(|seed| {
            let play = std::panic::AssertUnwindSafe(|| play(&folder, &png, *seed));
            std::panic::catch_unwind(play).is_err()
        })
        .collect();
    assert!(failed.is_empty(), "seeds {failed:?}");
}

/// Undo may well end at another text, which nobody asked about.
#[test]
fn a_question_is_never_about_another_text() {
    let folder = folder("another-text");
    let mut e = engine(&folder, true);
    e.new_canvas();
    for (y, words) in [(50.0, "Fox"), (120.0, "Hare")] {
        e.act(Action::UseTool(ToolMode::Text));
        e.act(Action::Confirm);
        e.drag(&[(100.0, y), (100.0, y)]);
        e.app.texting_mut().unwrap().block.content = words.into();
        e.update_canvas(Duration::ZERO);
        e.wait_for_texts();
        e.act(Action::Confirm);
    }
    assert_eq!(e.canvas().layers().layers().len(), 3);
    e.act(Action::UseTool(ToolMode::Paint));
    e.drag(&[(10.0, 10.0), (90.0, 90.0)]);
    assert!(e.app.text_question().is_some());
    // Now Hare is gone, and Fox is what would be painted on.
    e.act(Action::Undo);
    assert!(e.app.is_on_text());
    assert!(e.app.text_question().is_none());
}

fn play(folder: &Folder, png: &[u8], seed: u64) {
    let mut random = Random(seed * 7919 + 3);
    let mut e = engine(folder, true);
    if seed % 2 == 1 {
        e.config.interface = Interface::Tablet;
    }
    e.config.budget = TileBudget {
        gpu_tiles: if seed % 4 == 3 { 24 } else { 400 },
        undo_gpu_tiles: 16,
        undo_ram_bytes: 256 << 20,
    };
    e.new_canvas();
    e.app.set_viewport(Vec2::new(500.0, 400.0), 1.0);
    e.app.set_rgb([0.8, 0.1, 0.1]);
    e.draw_line();
    e.ui.open = Some(crate::ui::Panel::Layers);
    let mut states = vec![None; e.undo_steps()];
    states.push(Some(e.pixels()));
    let mut log = Vec::new();
    for _ in 0..60 {
        let (before, undecided) = (e.undo_steps(), e.app.is_undecided());
        let is_new_text = e.app.texting().is_some_and(|t| t.is_changed());
        let step = e.random_step(png, &mut random);
        log.push(step);
        let at = format!("seed {seed}, {log:?}");
        e.expect_agreement(&at);
        if log.last().is_some_and(|step| step == "photoshop") {
            // With little memory, it becomes a single layer.
            e.through_photoshop(&folder.0.join("a.psd"), seed % 4 != 3);
            e.arrived = None;
            e.expect_agreement(&at);
            states.clear();
        }
        if e.app.in_gallery {
            assert!(!e.app.is_undecided() && !e.is_unsaved(), "{at}");
            e.leave_gallery();
            e.arrived = None;
        }
        // It may have ended something, and then be undone again.
        let now = e.undo_steps();
        let undoes = matches!(log.last().unwrap().as_str(), "Undo" | "Redo");
        if (now > before || is_new_text) && (undecided || !undoes) {
            states.truncate(before + 1);
        }
        states.resize(states.len().max(now + 1), None);
        // Otherwise the next thing happens while letters are still blurred.
        let waits = random.below(4) > 0;
        if waits {
            e.wait_for_texts();
            e.expect_agreement(&at);
        }
        let pixels = e.settled_pixels().filter(|_| waits);
        if let Some(pixels) = pixels {
            if seed % 4 != 3 {
                e.start_fonts();
                e.expect_words_and_paint_together(&at);
            }
            assert_eq!(e.undo_steps(), now, "{at}: looking is no step");
            match &states[now] {
                Some(wanted) => {
                    // Layer settings are the only steps without one, and they were seen.
                    assert!(*wanted == pixels, "{at}: step {now} is different");
                }
                None => states[now] = Some(pixels),
            }
        }
        if random.below(6) == 0 {
            e.ui.invalidate();
            e.dirty = true;
            layer_frames(&mut e);
            e.expect_agreement(&at);
        }
    }
    let at = format!("seed {seed}, {log:?}");
    e.app.leave_guide(true);
    e.app.leave_crop();
    e.app.place();
    e.update_canvas(Duration::ZERO);
    e.wait_for_texts();
    let last = e.pixels();
    let (steps, layers) = (e.undo_steps(), e.canvas().layers().clone());
    while e.undo_steps() > 0 {
        let left = e.undo_steps();
        e.act(Action::Undo);
        assert_eq!(e.undo_steps(), left - 1, "{at}: stuck");
        if let Some(Some(wanted)) = states.get(left - 1) {
            assert!(e.pixels() == *wanted, "{at}: undone to {}", left - 1);
        }
    }
    while e.undo_steps() < steps {
        let now = e.undo_steps();
        e.ui.clear_notice();
        e.act(Action::Redo);
        if e.undo_steps() == now {
            // Tiles that layers shared may need more room after they were in RAM.
            assert!(seed % 4 == 3, "{at}: stuck");
            assert!(e.ui.notice_text().is_some(), "{at}: nothing was said");
            // And even now it can be saved.
            e.finish_saving();
            assert!(!e.is_unsaved(), "{at}");
            return;
        }
    }
    assert!(e.pixels() == last, "{at}: done again");
    assert!(e.canvas().layers().same_content(&layers), "{at}");
    // And all of it is in the file.
    let guides = e.app.guides;
    e.finish_saving();
    let path = e.document.path.clone().unwrap();
    drop(e);
    let mut e = engine(folder, true);
    e.ask(FileRequest::Leave(Leave::Open(path)));
    assert!(e.pixels() == last, "{at}: opened again");
    assert!(e.canvas().layers().same_content(&layers), "{at}");
    assert_eq!(e.app.guides, guides, "{at}");
    assert!(!e.is_unsaved(), "{at}");
    if seed % 4 != 3 {
        e.start_fonts();
        e.expect_words_and_paint_together(&at);
    }
}

/// It is about the text that is there now, and there is never more than one thing to decide.
#[test]
fn a_question_about_a_text_ends_with_whatever_comes_next() {
    let folder = folder("question");
    let png = std::fs::read(blue_picture(&folder, "a.png", 90, 70)).unwrap();
    type Next = fn(&mut Engine, &[u8]);
    let cases: [(&str, Next); 6] = [
        ("undo", |e, _| e.act(Action::Undo)),
        ("another layer", |e, _| e.layer_op(LayerOp::Add)),
        ("writing", |e, _| e.act(Action::UseTool(ToolMode::Text))),
        ("the gallery", |e, _| e.ask(FileRequest::ShowGallery)),
        ("the guide", |e, _| {
            e.app.set_guide(GuideKind::Ruler);
            e.app.move_guide();
        }),
        ("a picture", |e, png| {
            let picture = Pasted::Png(Arc::new(png.to_vec()));
            e.file_command(FileCommand::Pasted(Ok(picture)));
            e.wait_for_picture();
            assert!(e.app.moving().is_some());
        }),
    ];
    for (name, next) in cases {
        let mut e = engine(&folder, true);
        e.new_canvas();
        e.act(Action::UseTool(ToolMode::Text));
        e.drag(&[(100.0, 100.0), (100.0, 100.0)]);
        e.app.texting_mut().unwrap().block.content = "Fox".into();
        // Asks about it at once, and not only after it is put down.
        e.update_canvas(Duration::ZERO);
        e.wait_for_texts();
        e.act(Action::UseTool(ToolMode::Adjust));
        assert!(e.app.text_question().is_some(), "{name}");
        e.expect_agreement(name);
        next(&mut e, &png);
        assert!(e.app.text_question().is_none(), "{name}");
        e.expect_agreement(name);
    }
}

/// The active layer in a folder that is hidden.
fn in_hidden_folder(e: &mut Engine) {
    e.layer_op(LayerOp::AddFolder);
    let layers = e.canvas().layers();
    let (folder, paint) = (layers.active().id, layers.layers()[0].id);
    let spot = Spot {
        parent: Some(folder),
        at: 0,
    };
    e.layer_op(LayerOp::Move(paint, spot));
    e.layer_op(LayerOp::Select(paint));
    let Renderer { gpu, canvas, .. } = e.renderer.as_mut().unwrap();
    canvas.edit_layers(gpu, |layers| {
        layers.get_mut(folder).unwrap().visible = false;
    });
    canvas.commit_edit();
    assert!(e.canvas().layers().active().visible);
    assert!(!e.canvas().layers().is_shown(paint));
}

#[test]
fn nothing_is_cut_out_of_a_hidden_folder() {
    let folder = folder("cut-hidden");
    let mut e = engine(&folder, true);
    e.new_canvas();
    e.draw_line();
    in_hidden_folder(&mut e);
    let steps = e.undo_steps();
    e.ask(FileRequest::Copy(Copying::Cut));
    assert_eq!(e.ui.notice_text(), Some("This layer is hidden"));
    assert_eq!(e.undo_steps(), steps);
}

#[test]
fn a_picture_in_a_hidden_folder_says_so() {
    let folder = folder("paste-hidden");
    let png = std::fs::read(blue_picture(&folder, "a.png", 90, 70)).unwrap();
    let mut e = engine(&folder, true);
    e.new_canvas();
    e.draw_line();
    in_hidden_folder(&mut e);
    let picture = Pasted::Png(Arc::new(png));
    e.file_command(FileCommand::Pasted(Ok(picture)));
    e.wait_for_picture();
    assert!(e.app.moving().is_some());
    let notice = e.ui.notice_text().unwrap_or_default();
    assert!(notice.contains("hidden folder"), "{notice:?}");
}

/// Putting it down ends the selection, which must not turn into all of the layer.
#[test]
fn a_cut_while_moving_takes_only_what_is_moved() {
    let folder = folder("cut-moved");
    for what in [Copying::Cut, Copying::Layer] {
        let mut e = engine(&folder, true);
        e.new_canvas();
        e.draw_line();
        e.act(Action::UseTool(ToolMode::Lasso));
        e.drag(&[(150.0, 50.0), (260.0, 50.0), (260.0, 150.0), (150.0, 150.0)]);
        e.act(Action::UseTool(ToolMode::Move));
        e.drag(&[(200.0, 100.0), (200.0, 130.0)]);
        assert!(e.app.moving().is_some());
        e.ask(FileRequest::Copy(what));
        assert!(e.paint() > 0, "the rest of the layer is gone");
        let notice = e.ui.notice_text().unwrap_or_default();
        assert!(notice.contains("Select it again"), "{notice:?}");
        assert!(!e.sharing.copying && !e.app.is_undecided());
    }
}

/// Every frame runs out again, which is no reason for another one.
#[test]
fn missing_memory_is_mentioned_once() {
    let folder = folder("rest-full");
    let mut e = engine(&folder, true);
    // Enough for the paint, but not for showing it.
    e.config.budget = TileBudget {
        gpu_tiles: 13,
        undo_gpu_tiles: 0,
        undo_ram_bytes: 64 << 20,
    };
    e.new_canvas();
    e.app.resize(CanvasSize::new(700, 500));
    e.update_canvas(Duration::ZERO);
    e.app.set_viewport(Vec2::new(700.0, 500.0), 1.0);
    e.app.view = ViewTransform::fit(CanvasSize::new(700, 500), Vec2::new(700.0, 500.0));
    e.app.active_brush_mut().size = 200.0;
    for _ in 0..2 {
        e.layer_op(LayerOp::Add);
        e.drag(&[(50.0, 50.0), (650.0, 60.0), (650.0, 450.0), (50.0, 450.0)]);
    }
    assert_eq!(e.ui.notice_text(), None);
    let frame = |e: &mut Engine| {
        let view = e.app.view;
        let renderer = e.renderer.as_mut().unwrap();
        renderer.render_to_pixels((700, 500), &view, true);
        e.update_canvas(Duration::ZERO);
    };
    frame(&mut e);
    let notice = e.ui.notice_text().unwrap_or_default();
    assert!(notice.contains("Out of graphics memory"), "{notice:?}");
    // Warnings ask for a frame, and bring the interface back.
    e.app.show_ui = false;
    frame(&mut e);
    assert!(!e.app.show_ui, "it was said again");
}
