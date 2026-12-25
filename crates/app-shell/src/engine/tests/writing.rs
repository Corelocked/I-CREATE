//! Texts from the first letter to the file, with the interface in front of the canvas.

use super::*;
use crate::fonts::tests::font;
use crate::{EditKey, Hand, KeyPress, TabletSettings};

mod interface;

const CANVAS: CanvasSize = CanvasSize {
    width: 1000,
    height: 800,
};

fn screen(folder: &Folder, interface: Interface, size: (u32, u32), hand: Hand) -> Engine {
    let mut e = engine(folder, false);
    e.config.brushes = Some(folder.0.join("brushes"));
    e.config.interface = interface;
    e.ui = AppUi::new(interface);
    e.ui.set_tablet_settings(TabletSettings {
        hand: Some(hand),
        ..Default::default()
    });
    let budget = e.config.budget;
    let renderer = e.renderer.as_mut().unwrap();
    renderer.canvas = GpuCanvas::new(&renderer.gpu, CANVAS, budget);
    e.document.saved = Some(renderer.canvas.revision());
    e.app.set_canvas(CANVAS);
    let size = Vec2::new(size.0 as f32, size.1 as f32);
    e.app.set_viewport(size, 1.0);
    e.settle();
    e
}

fn desktop(folder: &Folder) -> Engine {
    screen(folder, Interface::Desktop, (1280, 800), Hand::Right)
}

impl Engine {
    /// What a frame does, without anything to draw on.
    fn step(&mut self) {
        let renderer = self.renderer.as_mut().unwrap();
        let memory = renderer.canvas.memory_use();
        let info = UiInfo {
            layers: renderer.canvas.layers(),
            undo_steps: memory.undo_steps,
            redo_steps: memory.redo_steps,
            document: "Untitled",
            gallery: None,
            unsaved: true,
            stats: None,
        };
        if let Some(notice) = self.app.take_notice() {
            self.ui.notify(notice);
        }
        let frame = self.ui.run(&mut self.app, &info, 1.0);
        let size = self.app.viewport();
        renderer.update_ui((size.x as u32, size.y as u32), frame);
        self.serve_fonts();
        self.update_canvas(Duration::ZERO);
        for request in self.app.take_file_requests() {
            self.ask(request);
        }
    }

    /// Until everything is drawn as it should be.
    fn settle(&mut self) {
        loop {
            self.step();
            let wait = Duration::from_millis(250);
            match self.receiver.recv_timeout(wait) {
                Ok(message) => self.handle(message).unwrap(),
                Err(_) if self.ui.needs_run() => {}
                Err(_) => return,
            }
        }
    }

    fn until(&mut self, done: impl Fn(&Self) -> bool) {
        while !done(self) {
            let wait = Duration::from_secs(20);
            let message = self.receiver.recv_timeout(wait).expect("it never comes");
            self.handle(message).unwrap();
        }
    }

    fn send(&mut self, tool: Tool, phase: Phase, pos: Vec2) {
        // Long after everything else.
        let now = self.app.pen.last_seen.unwrap_or_default() + Duration::from_secs(1);
        self.input(InputEvent::Pointer(InputSample {
            pointer_id: 1,
            tool,
            phase,
            button: PointerButton::Primary,
            pos,
            pressure: 1.0,
            tilt: 0.0,
            azimuth: 0.0,
            timestamp: now,
        }));
    }

    fn press(&mut self, points: &[Vec2]) {
        self.send(Tool::Mouse, Phase::Down, points[0]);
        for point in points {
            self.send(Tool::Mouse, Phase::Move, *point);
        }
        self.send(Tool::Mouse, Phase::Up, *points.last().unwrap());
        self.settle();
    }

    fn on_screen(&self, x: f32, y: f32) -> Vec2 {
        self.app.view.to_screen(Vec2::new(x, y))
    }

    fn tap_canvas(&mut self, x: f32, y: f32) {
        let pos = self.on_screen(x, y);
        self.press(&[pos]);
    }

    fn click(&mut self, name: &str) {
        let pos = self.ui.find(name);
        let Some(pos) = pos else {
            self.picture_of("text-failed");
            panic!("no {name}");
        };
        self.press(&[pos]);
    }

    fn key(&mut self, press: KeyPress) {
        self.input(InputEvent::Key(press));
        self.step();
    }

    fn type_text(&mut self, text: &str) {
        for c in text.chars() {
            self.key(match c {
                '\n' => KeyPress {
                    key: Some(EditKey::Enter),
                    ..Default::default()
                },
                c => KeyPress {
                    text: Some(c),
                    ..Default::default()
                },
            });
        }
        self.settle();
    }

    pub(super) fn canvas(&self) -> &GpuCanvas {
        &self.renderer.as_ref().unwrap().canvas
    }

    /// Of the active layer.
    fn text(&self) -> Option<Arc<TextBlock>> {
        self.canvas().layers().active().text.clone()
    }

    fn picture_of(&mut self, name: &str) {
        let size = self.app.viewport();
        let size = (size.x as u32, size.y as u32);
        let view = self.app.view;
        let renderer = self.renderer.as_mut().unwrap();
        let pixels = renderer.render_to_pixels(size, &view, true);
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/tmp");
        std::fs::create_dir_all(folder).unwrap();
        let file = std::fs::File::create(format!("{folder}/{name}.png")).unwrap();
        let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), size.0, size.1);
        encoder.set_color(png::ColorType::Rgba);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&pixels).unwrap();
    }

    fn check_targets(&self, context: &str) {
        let screen = self.app.viewport();
        for (name, min, max) in self.ui.targets() {
            let size = max - min;
            assert!(
                size.x >= 47.5 && size.y >= 47.5,
                "{context}: {name} is {size} large"
            );
            // On low screens, some have to be scrolled to.
            let scrolls = screen.y < 600.0 && min.y >= 0.0 && max.x <= screen.x;
            assert!(
                scrolls || min.min_element() >= 0.0 && max.cmple(screen + 0.5).all(),
                "{context}: {name} is outside: {min} to {max}"
            );
        }
    }
}

fn tool() -> InputEvent {
    InputEvent::Action(Action::UseTool(ToolMode::Text))
}

#[test]
fn a_text_is_written_changed_and_taken_back() {
    let folder = folder("write");
    let mut e = desktop(&folder);
    e.input(tool());
    e.settle();
    assert!(e.ui.find("text hint").is_some());
    e.tap_canvas(300.0, 300.0);
    assert!(e.app.texting().is_some() && e.app.is_undecided());
    assert_eq!(
        e.canvas().layers().layers().len(),
        1,
        "nothing is there yet"
    );
    // Letters are shortcuts too, but not now.
    e.type_text("Hola be\nseñor");
    assert_eq!(e.app.mode(), ToolMode::Text);
    let layers = e.canvas().layers();
    assert_eq!(layers.layers().len(), 2);
    assert_eq!(layers.active().name, "Hola be");
    assert!(e.canvas().is_texting() && e.undo_steps() == 0);
    e.picture_of("text-desktop");
    let written = e.pixels_in_the_air();
    assert!(written.chunks(4).filter(|p| p[0] < 100).count() > 500);
    // Everything about the way it looks.
    for name in ["text bold", "text italic", "text middle"] {
        e.click(name);
    }
    let block = e.app.texting().unwrap().block.clone();
    assert!(block.bold && block.italic);
    assert_eq!(block.align, core_engine::TextAlign::Center);
    e.app.set_text_outline(0.1);
    e.app.set_rgb([0.8, 0.1, 0.1]);
    e.ui.invalidate();
    e.settle();
    e.click("text outline colour");
    e.picture_of("text-desktop-outline");
    e.app.set_rgb([0.1, 0.1, 0.8]);
    e.click("text done");
    let text = e.text().unwrap();
    assert_eq!(text.content, "Hola be\nseñor");
    assert!(text.color[0] > 0.75 && text.outline.unwrap().color[2] > 0.75);
    assert!(e.app.texting().is_none() && !e.app.is_undecided());
    assert!(e.app.color()[0] > 0.75, "the colour of the letters stays");
    assert_eq!(e.undo_steps(), 1);
    let done = e.pixels_in_the_air();

    // Change it, but not after all.
    e.app.set_rgb([0.0, 0.5, 0.0]);
    let middle = text
        .place()
        .transform_point2(text.frame()[0].midpoint(text.frame()[1]));
    e.tap_canvas(middle.x, middle.y);
    assert_eq!(e.app.texting().unwrap().block, *text);
    assert!(e.app.color()[0] > 0.75);
    assert!(e.undo_steps() == 1 && e.pixels_in_the_air() == done);
    e.tap_canvas(middle.x, middle.y);
    e.type_text(" x");
    assert!(e.pixels_in_the_air() != done);
    e.click("text cancel");
    assert!(e.pixels_in_the_air() == done && e.text() == Some(text.clone()));
    let color = e.app.color();
    assert!(color[0] < 0.01 && color[1] > 0.4, "{color:?}");
    // Undo while writing takes back what was written since.
    e.tap_canvas(middle.x, middle.y);
    e.tap_canvas(middle.x, middle.y);
    e.type_text("!");
    e.app.act(Action::Undo);
    e.settle();
    assert!(e.app.texting().is_none() && e.pixels_in_the_air() == done);
    e.app.act(Action::Redo);
    e.settle();
    assert_eq!(e.text().unwrap().content, "Hola be\nseñor!");
    e.app.act(Action::Undo);
    e.app.act(Action::Undo);
    e.settle();
    assert_eq!(e.canvas().layers().layers().len(), 1);
    assert!(
        e.canvas()
            .layers()
            .layers()
            .iter()
            .all(|l| l.text.is_none())
    );
}

#[test]
fn nothing_is_left_of_a_text_without_words() {
    let folder = folder("empty");
    let mut e = desktop(&folder);
    e.input(tool());
    e.settle();
    e.tap_canvas(500.0, 300.0);
    // Somewhere else, before anything is written.
    e.tap_canvas(600.0, 500.0);
    assert!((e.app.texting().unwrap().block.pos.x - 600.0).abs() < 2.0);
    e.type_text("a");
    assert_eq!(e.canvas().layers().layers().len(), 2);
    e.key(KeyPress {
        key: Some(EditKey::Backspace),
        ..Default::default()
    });
    e.settle();
    e.click("text done");
    assert_eq!(e.canvas().layers().layers().len(), 1);
    assert_eq!(e.undo_steps(), 0);

    // Taking away the words of one that was there leaves a layer without any.
    e.tap_canvas(600.0, 500.0);
    e.type_text("ab");
    e.click("text done");
    e.app.open_text();
    e.settle();
    e.app.texting_mut().unwrap().block.content.clear();
    e.click("text done");
    assert!(e.text().is_none() && e.canvas().layers().layers().len() == 2);
    assert!(e.pixels().chunks(4).all(|p| p == [255; 4]));
    e.app.act(Action::Undo);
    e.settle();
    assert_eq!(e.text().unwrap().content, "ab");
}

#[test]
fn a_text_is_moved_and_scaled_with_its_frame() {
    let folder = folder("frame");
    let mut e = desktop(&folder);
    e.input(tool());
    e.settle();
    e.tap_canvas(400.0, 300.0);
    e.type_text("Fox");
    e.click("text done");
    let before = e.text().unwrap();
    e.input(InputEvent::Action(Action::UseTool(ToolMode::Paint)));
    // The tool for moving leaves letters sharp.
    e.input(InputEvent::Action(Action::UseTool(ToolMode::Move)));
    e.settle();
    assert!(e.app.mode() == ToolMode::Text && e.app.texting().is_some());
    let [lo, hi] = before.frame().map(|p| p + before.pos);
    let middle = lo.midpoint(hi);
    let from = e.on_screen(middle.x, middle.y);
    e.press(&[from, from + 20.0, from + 60.0]);
    let moved = e.app.texting().unwrap().block.clone();
    let way = moved.pos - before.pos;
    assert!(
        way.distance(Vec2::splat(60.0 / e.app.view.zoom)) < 2.0,
        "{way}"
    );
    let corner = moved.frame()[1] + moved.pos;
    let from = e.on_screen(corner.x, corner.y);
    e.press(&[from, from + 50.0, from + 150.0]);
    let large = e.app.texting().unwrap().block.clone();
    assert!(large.size > before.size * 1.5, "{}", large.size);
    e.picture_of("text-desktop-scaled");
    e.app.act(Action::Confirm);
    e.settle();
    assert_eq!(e.text().unwrap().size, large.size);
    // Exactly as if it had been written like that.
    let pixels = e.pixels_in_the_air();
    e.app.open_text();
    e.settle();
    e.app.texting_mut().unwrap().block.color = [0.5; 3];
    e.settle();
    e.app.act(Action::Abandon);
    e.settle();
    assert!(e.pixels_in_the_air() == pixels);
    // Tapping beside it puts it down and starts another one.
    e.app.open_text();
    e.settle();
    e.tap_canvas(200.0, 700.0);
    assert!(e.app.texting().unwrap().layer.is_none());
}

#[test]
fn painting_on_a_text_asks_first() {
    let folder = folder("asks");
    let mut e = desktop(&folder);
    e.input(tool());
    e.settle();
    e.tap_canvas(500.0, 300.0);
    e.type_text("Fox");
    e.click("text done");
    let written = e.pixels_in_the_air();
    e.input(InputEvent::Action(Action::UseTool(ToolMode::Paint)));
    let (a, b) = (e.on_screen(500.0, 600.0), e.on_screen(700.0, 600.0));
    e.press(&[a, b]);
    assert!(e.app.text_question().is_some_and(|q| q.can_add));
    e.picture_of("text-desktop-question");
    assert!(e.pixels_in_the_air() == written);
    // Pressing somewhere else is no answer, but closes it.
    e.press(&[a, b]);
    assert!(e.app.text_question().is_none() && e.pixels_in_the_air() == written);
    e.press(&[a, b]);
    e.click("text new layer");
    assert_eq!(e.canvas().layers().layers().len(), 3);
    e.press(&[a, b]);
    assert!(e.pixels_in_the_air() != written);
    for _ in 0..2 {
        e.app.act(Action::Undo);
    }
    e.settle();
    // The eraser has no use for a new layer.
    e.input(InputEvent::Action(Action::UseTool(ToolMode::Erase)));
    e.press(&[a, b]);
    assert!(e.app.text_question().is_some_and(|q| !q.can_add));
    e.click("text to paint");
    assert!(e.text().is_none() && e.pixels_in_the_air() == written);
    e.app.act(Action::Undo);
    e.settle();
    assert_eq!(e.text().unwrap().content, "Fox");
    // The colours go on to be adjusted.
    e.input(InputEvent::Action(Action::UseTool(ToolMode::Adjust)));
    e.settle();
    e.click("text to paint");
    assert!(e.app.adjusting().is_some());
    e.app.act(Action::Abandon);
    e.app.act(Action::Undo);
    e.settle();
    // What cannot ask says what happened.
    e.input(InputEvent::Action(Action::Selection(SelectionOp::All)));
    e.settle();
    e.input(InputEvent::Action(Action::Selection(SelectionOp::Erase)));
    e.step();
    assert!(e.text().is_none());
    assert_eq!(e.ui.notice_text(), Some(crate::engine::writing::TEXT_LOST));
}

#[test]
fn texts_follow_the_canvas_and_stay_sharp() {
    let folder = folder("follow");
    let mut e = desktop(&folder);
    e.input(tool());
    e.settle();
    e.tap_canvas(500.0, 300.0);
    e.type_text("Fox and hare");
    e.click("text done");
    let before = e.text().unwrap();
    e.app.resize(CanvasSize::new(2000, 1600));
    e.settle();
    let text = e.text().unwrap();
    assert!((text.size - before.size * 2.0).abs() < 0.1);
    assert_eq!(e.undo_steps(), 2);
    // The same pixels as if it had been written there.
    let sharp = e.pixels_in_the_air();
    e.app.open_text();
    e.settle();
    e.app.texting_mut().unwrap().block.letter_spacing = 0.2;
    e.settle();
    assert!(e.pixels_in_the_air() != sharp);
    e.app.texting_mut().unwrap().block.letter_spacing = 0.0;
    e.settle();
    assert!(e.pixels_in_the_air() == sharp);
    e.app.act(Action::Abandon);
    e.app.act(Action::Undo);
    e.settle();
    assert_eq!(e.text().unwrap(), before);
    e.app.layer(LayerOp::Flip { vertical: false });
    e.settle();
    let flipped = e.text().unwrap();
    assert!(flipped.stretch.x < 0.0);
    let pixels = e.pixels_in_the_air();
    e.app.open_text();
    e.settle();
    assert!(e.pixels_in_the_air() == pixels);
}

#[test]
fn texts_are_saved_and_can_be_changed_later() {
    let folder = folder("saved");
    let mut e = desktop(&folder);
    e.input(tool());
    e.settle();
    e.tap_canvas(500.0, 300.0);
    e.type_text("Fox");
    // The program is put away in the middle of it.
    e.handle(Message::Pause).unwrap();
    assert!(e.app.texting().is_none());
    let pixels = e.pixels_in_the_air();
    let text = e.text().unwrap();
    drop(e);
    let mut e = desktop(&folder);
    e.restore_session();
    assert_eq!(e.text(), Some(text));
    assert!(e.pixels_in_the_air() == pixels);
    e.app.open_text();
    e.settle();
    assert!(e.app.texting().is_some() && !e.canvas().is_texting());
    e.app.texting_mut().unwrap().block.content.push('y');
    e.settle();
    assert!(e.pixels_in_the_air() != pixels);
    // Back finishes it.
    e.file_command(FileCommand::Back);
    assert!(e.app.texting().is_none());
    assert_eq!(e.text().unwrap().content, "Foxy");
}

#[test]
fn own_fonts_are_added_used_and_removed() {
    let folder = folder("own");
    let mut e = desktop(&folder);
    let (sender, asked) = channel();
    e.config.on_request = Box::new(move |request| sender.send(request).unwrap());
    let files = [("one", "Quillon"), ("two.ttf", "Feather")].map(|(file, name)| {
        let path = folder.0.join(file);
        std::fs::write(&path, font(name)).unwrap();
        path
    });
    e.input(tool());
    e.settle();
    e.tap_canvas(500.0, 300.0);
    e.type_text("Fox");
    e.click("text font");
    e.click("import fonts");
    assert_eq!(asked.try_recv(), Ok(ShellRequest::ChooseFonts));
    e.file_command(FileCommand::ImportFonts(vec![files[0].clone()]));
    e.until(|e| e.ui.text.fonts().iter().any(|entry| entry.own));
    e.until(|e| e.ui.notice_text() == Some("Added the font Quillon"));
    e.settle();
    let texting = e.app.texting().unwrap();
    assert_eq!(texting.block.font.family, "Quillon");
    assert_eq!(texting.block.content, "Fox");
    e.picture_of("text-desktop-fonts");
    // The other one while nothing is written, and with an archive that is none.
    let broken = folder.0.join("fonts.zip");
    std::fs::write(&broken, b"PK\x03\x04 nothing").unwrap();
    e.app.act(Action::Confirm);
    e.settle();
    let pixels = e.pixels_in_the_air();
    let paths = vec![files[1].clone(), broken, files[0].clone()];
    e.file_command(FileCommand::ImportFonts(paths));
    e.until(|e| e.ui.text.fonts().iter().filter(|entry| entry.own).count() == 2);
    e.until(|e| {
        e.ui.notice_text()
            .is_some_and(|t| t.starts_with("Added the font Feather"))
    });
    let told = e.ui.notice_text().unwrap();
    assert!(told.contains("fonts.zip did not work"), "{told}");

    // Without its font, a text stays as it is, until it is changed.
    e.app.open_text();
    e.settle();
    e.click("text back");
    e.click("text font");
    e.click("search fonts");
    e.type_text("quil");
    e.click("remove font");
    e.picture_of("text-desktop-remove-font");
    e.click("remove font for good");
    assert!(e.ui.text.fonts().iter().all(|f| f.info.family != "Quillon"));
    assert!(e.pixels_in_the_air() == pixels && !e.canvas().is_texting());
    e.click("text back");
    e.picture_of("text-desktop-missing-font");
    e.app
        .texting_mut()
        .unwrap()
        .block
        .content
        .push('\u{10ffff}');
    e.settle();
    // It has to look through all fonts of the system, which can take longer than that.
    e.until(|e| !e.app.texting().unwrap().missing.is_empty());
    let texting = e.app.texting().unwrap();
    assert!(texting.replaced && texting.missing == ['\u{10ffff}']);
    e.app.act(Action::Abandon);
    e.settle();
    assert!(e.pixels_in_the_air() == pixels);
}

#[test]
fn texts_can_be_written_on_every_tablet() {
    for (size, hand, suffix) in [
        ((1280, 800), Hand::Right, ""),
        ((1280, 800), Hand::Left, "-left"),
        ((800, 1280), Hand::Right, "-upright"),
        ((900, 480), Hand::Right, "-low"),
        ((420, 800), Hand::Right, "-narrow"),
    ] {
        let folder = folder(&format!("tablet{suffix}"));
        let mut e = screen(&folder, Interface::Tablet, size, hand);
        e.click("tools");
        e.settle();
        e.click("tool text");
        assert_eq!(e.app.mode(), ToolMode::Text, "{suffix}");
        e.settle();
        e.tap_canvas(300.0, 500.0);
        assert!(e.app.texting().is_some());
        // The keyboard comes by itself, and covers no more than half of the screen.
        let [_, top, _, bottom] = e.ui.text_field().expect("it wants a keyboard");
        assert!(top >= 0.0);
        if size.1 >= 800 {
            assert!(bottom <= size.1 as f32 * 0.4, "{suffix}: {bottom}");
        }
        e.type_text("What does\nthe fox say?");
        e.check_targets(&format!("writing{suffix}"));
        e.picture_of(&format!("text-tablet{suffix}"));
        // Many lines do not make the field any larger.
        let before = e.ui.text_field();
        e.type_text("\n\n\n\nRing-ding!");
        assert_eq!(e.ui.text_field(), before);
        if size.0 >= 800 {
            // What is written is seen beside the editor.
            let block = &e.app.texting().unwrap().block;
            let start = e.on_screen(block.pos.x, block.pos.y);
            let panel = e.ui.rects["text field"];
            assert!(
                start.x > panel.max.x || start.x < panel.min.x,
                "{suffix}: {start}"
            );
        }
        e.click("text font");
        e.check_targets(&format!("fonts{suffix}"));
        e.picture_of(&format!("text-tablet-fonts{suffix}"));
        e.click("other font");
        e.click("text font");
        e.file_command(FileCommand::Back);
        e.settle();
        e.click("text done");
        assert!(e.text().is_some());
        e.picture_of(&format!("text-tablet-done{suffix}"));
        e.click("layers");
        e.settle();
        e.check_targets(&format!("layers{suffix}"));
        e.picture_of(&format!("text-tablet-layers{suffix}"));
        e.click("edit text");
        assert!(e.app.texting().is_some());
        e.app.act(Action::Confirm);
        e.app.set_mode(ToolMode::Paint);
        e.settle();
        if e.ui.find("close panel").is_some() {
            e.click("close panel");
        }
        let (a, b) = (e.on_screen(700.0, 600.0), e.on_screen(700.0, 700.0));
        e.press(&[a, b]);
        assert!(e.app.text_question().is_some(), "{suffix}");
        e.check_targets(&format!("question{suffix}"));
        e.picture_of(&format!("text-tablet-question{suffix}"));
        assert!(!e.ui.go_back() || e.app.text_question().is_some());
        e.file_command(FileCommand::Back);
        assert!(e.app.text_question().is_none());
    }
}

#[test]
fn lines_are_for_the_text_and_not_for_the_search() {
    let folder = folder("lines");
    let mut e = desktop(&folder);
    e.input(tool());
    e.settle();
    e.tap_canvas(500.0, 300.0);
    e.type_text("one\ntwo");
    assert!(e.ui.text_field().is_some() && e.ui.writes_lines());
    let key = |key| {
        InputEvent::Key(KeyPress {
            key: Some(key),
            ..KeyPress::default()
        })
    };
    e.input(key(EditKey::Up));
    e.settle();
    e.type_text("!");
    e.input(key(EditKey::Down));
    e.settle();
    e.type_text("\u{1f600}");
    let content = e.app.texting().unwrap().block.content.clone();
    assert_eq!(content, "one!\ntwo\u{1f600}");
    e.click("text font");
    e.click("search fonts");
    e.type_text("a");
    assert!(e.ui.text_field().is_some() && !e.ui.writes_lines());
}

/// Fonts are chosen in another app there, and what was being written is put away meanwhile.
#[test]
fn a_font_that_was_fetched_is_used_after_coming_back() {
    let folder = folder("fetched");
    let mut e = desktop(&folder);
    let path = folder.0.join("one");
    std::fs::write(&path, font("Quillon")).unwrap();
    e.input(tool());
    e.settle();
    e.tap_canvas(500.0, 300.0);
    e.type_text("Fox");
    e.click("text font");
    e.click("import fonts");
    e.handle(Message::Pause).unwrap();
    assert!(e.app.texting().is_none());
    e.file_command(FileCommand::ImportFonts(vec![path]));
    e.until(|e| e.ui.notice_text() == Some("Added the font Quillon"));
    e.settle();
    let block = &e.app.texting().unwrap().block;
    assert_eq!((&*block.content, &*block.font.family), ("Fox", "Quillon"));

    // With nothing written yet, the next text gets it.
    e.app.act(Action::Abandon);
    e.settle();
    e.app.use_font(core_engine::FontRef {
        family: "Lora".into(),
        ..Default::default()
    });
    e.tap_canvas(200.0, 700.0);
    assert_eq!(e.app.texting().unwrap().block.font.family, "Lora");
}

#[test]
fn undo_takes_nothing_else_back_if_a_text_could_not_be_drawn() {
    let folder = folder("undrawn");
    let mut e = desktop(&folder);
    e.input(tool());
    e.settle();
    e.tap_canvas(500.0, 300.0);
    e.type_text("Fox");
    e.click("text done");
    assert_eq!(e.undo_steps(), 1);
    e.finish_fonts();
    e.writing.broken = true;
    e.tap_canvas(200.0, 700.0);
    e.type_text("Hare");
    e.app.act(Action::Undo);
    e.settle();
    assert_eq!(e.undo_steps(), 1);
    assert_eq!(e.text().unwrap().content, "Fox");
    e.app.act(Action::Undo);
    e.settle();
    assert_eq!(e.undo_steps(), 0);
}

#[test]
fn letters_go_to_the_text_after_pressing_a_button() {
    let folder = folder("button");
    let mut e = desktop(&folder);
    e.input(tool());
    e.settle();
    e.tap_canvas(500.0, 300.0);
    e.type_text("a");
    e.click("text bold");
    // Both a letter and the shortcut of a tool.
    let press = |text, tool| KeyPress {
        text: Some(text),
        action: Some(Action::UseTool(tool)),
        ..Default::default()
    };
    e.key(press('e', ToolMode::Erase));
    e.key(press('b', ToolMode::Paint));
    e.settle();
    assert_eq!(e.app.mode(), ToolMode::Text);
    assert_eq!(e.app.texting().unwrap().block.content, "aeb");
}

#[test]
fn escape_answers_the_question_about_a_text() {
    let folder = folder("escape");
    let mut e = desktop(&folder);
    e.input(tool());
    e.settle();
    e.tap_canvas(500.0, 300.0);
    e.type_text("Fox");
    e.click("text done");
    e.input(InputEvent::Action(Action::UseTool(ToolMode::Paint)));
    e.tap_canvas(500.0, 600.0);
    assert!(e.app.text_question().is_some());
    e.key(KeyPress {
        key: Some(EditKey::Escape),
        ..Default::default()
    });
    assert!(e.app.text_question().is_none());
    assert_eq!(e.text().unwrap().content, "Fox");
}

impl Engine {
    /// All paint of texts has to be what their words look like.
    pub(super) fn expect_words_and_paint_together(&mut self, context: &str) {
        let renderer = self.renderer.as_mut().unwrap();
        let (gpu, canvas) = (&renderer.gpu, &mut renderer.canvas);
        let size = canvas.size();
        let mut snapshot = canvas.snapshot(gpu);
        let mut seen = std::collections::HashMap::new();
        while snapshot.tiles_left() > 0 {
            seen.extend(canvas.read_snapshot(gpu, &mut snapshot, true));
        }
        canvas.drop_snapshot(snapshot);
        for layer in canvas.layers().layers() {
            let Some(text) = &layer.text else {
                continue;
            };
            let fonts = self.writing.fonts().unwrap();
            let drawn = fonts.draw_now(text.clone(), size).unwrap();
            for (coord, wanted) in drawn.tiles {
                let id = layer.id;
                let found = seen.remove(&core_engine::TileId { layer: id, coord });
                let found = found.unwrap_or_else(|| panic!("{context}: {coord:?} is empty"));
                let off = found.iter().zip(&wanted).map(|(a, b)| a.abs_diff(*b)).max();
                assert!(off.unwrap() <= 3, "{context}: {coord:?} is {off:?} off");
            }
            let left = seen.iter().filter(|(tile, _)| tile.layer == layer.id);
            let mut left = left.flat_map(|(_, pixels)| pixels);
            assert!(left.all(|v| *v <= 3), "{context}: there is more paint");
        }
    }
}

type Interrupt = Box<dyn FnOnce(&mut Engine)>;

#[test]
fn whatever_interrupts_writing_keeps_words_and_paint_together() {
    let folder = folder("interrupts");
    let mut e = desktop(&folder);
    let (sender, _asked) = channel();
    e.config.on_request = Box::new(move |request| drop(sender.send(request)));
    let layer = |op| Box::new(move |e: &mut Engine| e.app.layer(op)) as Interrupt;
    let act = |action| Box::new(move |e: &mut Engine| e.app.act(action)) as Interrupt;
    let cases: Vec<(&str, Interrupt)> = vec![
        ("duplicate", layer(LayerOp::Duplicate)),
        ("flip", layer(LayerOp::Flip { vertical: true })),
        ("mirror", layer(LayerOp::Flip { vertical: false })),
        ("mask", layer(LayerOp::AddMask)),
        ("add", layer(LayerOp::Add)),
        ("folder", layer(LayerOp::AddFolder)),
        (
            "wider",
            Box::new(|e| e.app.resize(CanvasSize::new(1500, 900))),
        ),
        ("copy", act(Action::Copy(crate::Copying::All))),
        ("another tool", act(Action::UseTool(ToolMode::Crop))),
        ("lost surface", Box::new(|e| _ = e.destroy_surface())),
        ("saved", Box::new(|e| e.save_session())),
    ];
    for (name, interrupt) in cases {
        e.app.set_mode(ToolMode::Paint);
        e.app.set_mode(ToolMode::Text);
        e.app.act(Action::Confirm);
        e.settle();
        e.tap_canvas(300.0, 700.0);
        e.type_text("Fox");
        let texting = e.app.texting_mut().unwrap();
        // Nobody has seen this yet.
        texting.block.content = "Foxes".into();
        interrupt(&mut e);
        e.settle();
        e.app.act(Action::Confirm);
        e.settle();
        let mut texts = e.canvas().layers().layers().iter();
        let last = texts.rfind(|l| l.text.is_some()).unwrap();
        assert_eq!(last.text.as_ref().unwrap().content, "Foxes", "{name}");
        e.expect_words_and_paint_together(name);
        while e.undo_steps() > 0 {
            e.app.leave_crop();
            e.app.act(Action::Undo);
            e.settle();
            e.expect_words_and_paint_together(name);
        }
        assert_eq!(e.app.canvas, CANVAS);
        assert_eq!(e.canvas().layers().layers().len(), 1, "{name}");
    }
}

/// Texts get a layer of their own, whatever is painted on before.
#[test]
fn texts_can_be_started_on_masks_and_folders() {
    let folder = folder("started");
    let mut e = desktop(&folder);
    for op in [LayerOp::AddMask, LayerOp::AddFolder] {
        e.app.set_mode(ToolMode::Paint);
        e.app.layer(op);
        e.settle();
        let before = e.canvas().layers().layers().len();
        e.app.set_mode(ToolMode::Text);
        e.settle();
        e.tap_canvas(300.0, 300.0);
        e.type_text("Fox");
        e.click("text done");
        assert_eq!(e.canvas().layers().layers().len(), before + 1);
        assert_eq!(e.text().unwrap().content, "Fox");
        assert_eq!(e.canvas().layers().surface(), Surface::Paint);
        e.expect_words_and_paint_together("started");
        e.app.act(Action::Undo);
        e.settle();
        assert_eq!(e.canvas().layers().layers().len(), before);
    }
}

/// Sharp letters come a moment later, which must not be too late.
#[test]
fn a_text_that_was_scaled_is_sharp_whatever_comes_right_after() {
    let folder = folder("hurry");
    type Next = fn(&mut Engine);
    let cases: [(&str, Next); 4] = [
        ("pausing", |e| e.handle(Message::Pause).unwrap()),
        ("saving", |e| {
            e.ask(FileRequest::Save);
            e.save_everything();
        }),
        ("painting", |e| {
            e.app.layer(LayerOp::Add);
            e.save_everything();
        }),
        ("undo", |e| {
            e.act(Action::Undo);
            e.act(Action::Redo);
            e.save_everything();
        }),
    ];
    for (name, next) in cases {
        let mut e = desktop(&folder);
        e.input(tool());
        e.settle();
        // Some of it is outside.
        e.tap_canvas(850.0, 300.0);
        e.type_text("Foxes and hares");
        e.click("text done");
        e.app.set_mode(ToolMode::Paint);
        e.app.resize(CanvasSize::new(700, 500));
        e.update_canvas(Duration::ZERO);
        next(&mut e);
        e.finish_saving();
        drop(e);
        let mut e = desktop(&folder);
        e.restore_session();
        e.start_fonts();
        e.expect_words_and_paint_together(name);
        // A window of its own the next time.
        e.config.session = None;
        std::fs::remove_file(folder.0.join("session.icreate")).unwrap();
    }
}

/// Letters can take seconds on a tablet, and the pen must not wait for them.
#[test]
fn painting_goes_on_while_letters_get_sharp() {
    let folder = folder("no-wait");
    let mut e = desktop(&folder);
    e.input(tool());
    e.settle();
    // Some of it is outside.
    e.tap_canvas(850.0, 300.0);
    e.type_text("Foxes and hares");
    e.click("text done");
    let words = e.canvas().layers().active().id;
    e.app.layer(LayerOp::Add);
    e.app.set_mode(ToolMode::Paint);
    e.app.resize(CanvasSize::new(1500, 1200));
    e.update_canvas(Duration::ZERO);
    let steps = e.undo_steps();
    let (a, b) = (e.on_screen(300.0, 600.0), e.on_screen(500.0, 600.0));
    e.send(Tool::Mouse, Phase::Down, a);
    e.send(Tool::Mouse, Phase::Move, b);
    e.update_canvas(Duration::ZERO);
    assert!(e.app.is_drawing() && e.writing.is_waiting(), "it waited");
    // They come in the middle of the stroke, and are shown after it.
    e.until(|e| !e.writing.is_waiting());
    e.send(Tool::Mouse, Phase::Up, b);
    e.update_canvas(Duration::ZERO);
    assert_eq!(e.undo_steps(), steps + 1);
    e.expect_words_and_paint_together("after the stroke");
    let sharp = e.pixels();
    e.act(Action::Undo);
    e.expect_words_and_paint_together("without the stroke");
    e.act(Action::Undo);
    e.expect_words_and_paint_together("before");
    e.act(Action::Redo);
    e.act(Action::Redo);
    assert!(e.pixels() == sharp);
    assert!(e.canvas().layers().get(words).unwrap().text.is_some());
}

/// Android may show the next field in a window that was made in the meantime.
#[test]
fn every_new_field_says_whether_it_has_lines() {
    let folder = folder("new-window");
    let mut e = desktop(&folder);
    let (sender, asked) = channel();
    e.config.on_request = Box::new(move |request| drop(sender.send(request)));
    let (field, moved) = (Some([1.0, 2.0, 3.0, 4.0]), Some([1.0, 5.0, 3.0, 7.0]));
    for _ in 0..2 {
        e.tell_typing(field, true);
        // The same one a bit further down.
        e.tell_typing(moved, true);
        e.tell_typing(None, false);
        let asked: Vec<_> = asked.try_iter().collect();
        let expected = [
            ShellRequest::KeyboardLines(true),
            ShellRequest::Keyboard(field),
            ShellRequest::Keyboard(moved),
            ShellRequest::Keyboard(None),
        ];
        assert_eq!(asked, expected);
    }
}
