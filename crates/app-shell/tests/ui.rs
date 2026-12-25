//! The interface on top of a real canvas, rendered offscreen and driven by pointer samples.
//! Saves images for a human to look at.

use app_shell::{
    Action, App, AppUi, CanvasOp, Copying, EditKey, FileRequest, Handles, InputEvent, KeyPress,
    LayerOp, Leave, Placement, SelectionOp, StatsInfo, Summary, ToolMode, UiInfo,
};
use core_engine::{CanvasSize, InputSample, LayerStack, Phase, PointerButton, Spot, Tool};
use glam::Vec2;
use gpu_renderer::{GpuContext, LoadedPicture, Renderer, TileBudget, wgpu};
use std::time::Duration;

const SIZE: (u32, u32) = (1280, 800);

struct Screen {
    app: App,
    ui: AppUi,
    renderer: Renderer,
    layers: LayerStack,
    stats: bool,
}

fn sample(phase: Phase, pos: Vec2) -> InputSample {
    InputSample {
        pointer_id: 1,
        tool: Tool::Mouse,
        phase,
        button: PointerButton::Primary,
        pos,
        pressure: 1.0,
        tilt: 0.0,
        azimuth: 0.0,
        timestamp: Duration::ZERO,
    }
}

impl Screen {
    fn new() -> Self {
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
        app.set_viewport(Vec2::new(1280.0, 800.0), 1.0);
        let mut screen = Self {
            app,
            ui: AppUi::default(),
            renderer: Renderer::new(gpu, canvas, budget),
            layers: LayerStack::default(),
            stats: false,
        };
        screen.run();
        screen
    }

    fn run(&mut self) {
        let gpu = self.renderer.gpu.describe();
        let info = UiInfo {
            layers: &self.layers,
            undo_steps: 3,
            redo_steps: 0,
            document: "Untitled",
            unsaved: true,
            gallery: None,
            stats: self.stats.then(|| StatsInfo {
                gpu: &gpu,
                present_mode: "offscreen",
                refresh_hz: 120.0,
                memory: self.renderer.canvas.memory_use(),
                summary: Summary::default(),
            }),
        };
        let frame = self.ui.run(&mut self.app, &info, 1.0);
        self.renderer.update_ui(SIZE, frame);
    }

    /// Returns whether the interface kept the sample for itself.
    fn pointer(&mut self, phase: Phase, pos: Vec2) -> bool {
        self.with_tool(Tool::Mouse, phase, pos)
    }

    fn with_tool(&mut self, tool: Tool, phase: Phase, pos: Vec2) -> bool {
        let taken = self.ui.pointer(
            &InputSample {
                tool,
                ..sample(phase, pos)
            },
            false,
        );
        if self.ui.needs_run() {
            self.run();
        }
        taken
    }

    /// Unfold a part of the tools panel.
    fn unfold(&mut self, name: &str) {
        self.click(name);
        self.run();
    }

    fn click(&mut self, name: &str) -> Vec<CanvasOp> {
        let pos = self.ui.find(name).unwrap_or_else(|| panic!("no {name}"));
        assert!(self.pointer(Phase::Down, pos), "{name} is not clickable");
        assert!(self.pointer(Phase::Up, pos));
        self.app.take_ops()
    }

    fn shot(&mut self, name: &str) -> Vec<u8> {
        let view = self.app.view;
        let pixels = self.renderer.render_to_pixels(SIZE, &view, true);
        let path = format!("{}/{name}.png", env!("CARGO_TARGET_TMPDIR"));
        let file = std::io::BufWriter::new(std::fs::File::create(&path).unwrap());
        let mut encoder = png::Encoder::new(file, SIZE.0, SIZE.1);
        encoder.set_color(png::ColorType::Rgba);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&pixels).unwrap();
        println!("wrote {path}");
        pixels
    }

    /// How much of the screen the interface covers.
    fn covered(&mut self, name: &str) -> usize {
        let view = self.app.view;
        let without = self.renderer.render_to_pixels(SIZE, &view, false);
        let with = self.shot(name);
        let pairs = with.chunks(4).zip(without.chunks(4));
        pairs.filter(|(a, b)| a != b).count()
    }
}

#[test]
fn the_tray_controls_the_app_and_leaves_the_canvas_alone() {
    let mut s = Screen::new();
    let covered = s.covered("tray");
    assert!((20_000..80_000).contains(&covered), "covers {covered} px");
    assert!(!s.pointer(Phase::Down, Vec2::new(640.0, 500.0)));
    assert!(!s.pointer(Phase::Up, Vec2::new(640.0, 500.0)));

    assert_eq!(s.click("undo"), [CanvasOp::Undo]);
    assert_eq!(s.click("redo"), [], "there is nothing to redo");
    s.click("eraser");
    assert_eq!(s.app.mode(), ToolMode::Erase);
    s.click("picker");
    assert_eq!(s.app.mode(), ToolMode::Pick);
    s.click("brush");
    assert_eq!(s.app.mode(), ToolMode::Paint);

    // A press that starts on the interface stays there, even over the canvas.
    let tray = s.ui.find("undo").unwrap();
    assert!(s.pointer(Phase::Down, tray));
    assert!(s.pointer(Phase::Move, Vec2::new(640.0, 500.0)));
    assert!(s.pointer(Phase::Up, Vec2::new(640.0, 500.0)));
    assert_eq!(s.app.take_ops(), [], "released outside of the button");
}

#[test]
fn panels_open_and_close() {
    let mut s = Screen::new();
    s.stats = true;
    s.run();
    let closed = s.covered("stats");
    for (button, name) in [
        ("menu", "files"),
        ("brush", "brushes"),
        ("color", "colors"),
        ("layers", "layers"),
    ] {
        if name == "layers" {
            let (first, second) = (s.layers.active().id, s.layers.add().unwrap());
            let top = s.layers.add().unwrap();
            let layer = s.layers.get_mut(second).unwrap();
            (layer.clip, layer.opacity) = (true, 0.4);
            layer.blend = core_engine::BlendMode::Multiply;
            s.layers.get_mut(first).unwrap().lock_alpha = true;
            s.layers.get_mut(top).unwrap().visible = false;
        }
        s.click(button);
        let open = s.covered(name);
        assert!(open > closed + 30_000, "{name} covers {open} px");
        s.click(button);
        assert!(s.covered("closed") < closed + 5_000, "{name} stays open");
    }
}

#[test]
fn the_layer_panel_asks_for_changes() {
    let mut s = Screen::new();
    let below = s.layers.active().id;
    s.layers.add();
    s.click("layers");
    let layer = |op| [CanvasOp::Layer(op)];
    assert_eq!(s.click("add layer"), layer(LayerOp::Add));
    assert_eq!(s.click("merge"), layer(LayerOp::MergeDown));
    let bottom = Spot {
        parent: None,
        at: 0,
    };
    let top = s.layers.active().id;
    assert_eq!(s.click("down"), layer(LayerOp::Move(top, bottom)));
    assert_eq!(s.click("up"), [], "it is at the top already");
    s.layers.select(below);
    s.ui.invalidate();
    s.run();
    assert_eq!(s.click("merge"), [], "there is nothing below");

    // A dragged slider is many changes, but one step.
    let slider = s.ui.find("layer opacity").unwrap();
    s.pointer(Phase::Down, slider);
    for x in [-10.0, -20.0, -30.0] {
        s.pointer(Phase::Move, slider + Vec2::new(x, 0.0));
        for op in s.app.take_ops() {
            match op {
                CanvasOp::Layer(LayerOp::Update(new)) => {
                    s.layers.get_mut(new.id).unwrap().clone_from(&new)
                }
                other => panic!("{other:?} during the drag"),
            }
        }
    }
    assert!(s.layers.active().opacity < 0.5);
    s.pointer(Phase::Up, slider);
    let ops = s.app.take_ops();
    assert_eq!(ops.last(), Some(&CanvasOp::Layer(LayerOp::Commit)));
}

#[test]
fn a_picture_can_be_added_and_placed() {
    let mut s = Screen::new();
    s.click("menu");
    s.click("add picture");
    assert_eq!(s.app.take_file_requests(), [FileRequest::AddPicture]);
    assert!(
        s.ui.find("add picture").is_none(),
        "the panel is still open"
    );
    s.click("layers");
    s.click("picture layer");
    assert_eq!(s.app.take_file_requests(), [FileRequest::AddPicture]);

    let (width, height) = (1600u32, 1200u32);
    let pixels: Vec<u8> = (0..width * height)
        .flat_map(|i| {
            let (x, y) = (i % width, i / width);
            [(x / 8) as u8, (y / 6) as u8, 160, 255]
        })
        .collect();
    let picture = LoadedPicture::new(&s.renderer.gpu, width, height, &pixels).unwrap();
    let start = Placement::fitted(Vec2::new(1600.0, 1200.0), 1.0, CanvasSize::new(1024, 1024));
    let canvas = &mut s.renderer.canvas;
    canvas
        .begin_picture(&s.renderer.gpu, &picture, "Holiday", start.change())
        .unwrap();
    s.app.place_picture(start);
    s.layers = canvas.layers().clone();
    canvas.flush_move(&s.renderer.gpu);
    let marks = s.app.marks();
    canvas.set_marks(&s.renderer.gpu, &marks, 1.5);
    s.ui.invalidate();
    s.run();
    s.shot("picture-placing");
    s.click("layers");
    s.click("handles distort");
    let handles = |s: &Screen| {
        let marks = s.app.marks().into_iter().filter(|m| m.from == m.to);
        // Each has two, one on top of the other.
        let places: Vec<_> = marks.step_by(2).map(|m| m.from).collect();
        places
    };
    assert_eq!(handles(&s).len(), 8);
    let start = s.app.moving().unwrap().placed();
    for (handles_for, corner, by) in [
        (Handles::Distort, 1, Vec2::new(-90.0, 110.0)),
        (Handles::Warp, 5, Vec2::new(50.0, 60.0)),
    ] {
        let name = format!("{handles_for:?}").to_lowercase();
        s.click(&format!("handles {name}"));
        assert_eq!(s.app.moving().unwrap().handles(), handles_for);
        let from = s.app.view.to_screen(handles(&s)[corner]);
        for (phase, pos) in [
            (Phase::Down, from),
            (Phase::Move, from + by),
            (Phase::Up, from + by),
        ] {
            assert!(!s.pointer(phase, pos), "the interface is in the way");
            s.app.handle(InputEvent::Pointer(sample(phase, pos)));
        }
        let to = s.app.view.to_screen(handles(&s)[corner]);
        assert!(to.distance(from + by) < 0.5, "{to}");
        let canvas = &mut s.renderer.canvas;
        canvas.set_move(s.app.moving().unwrap().placed());
        canvas.flush_move(&s.renderer.gpu);
        canvas.set_marks(&s.renderer.gpu, &s.app.marks(), 1.5);
        s.ui.invalidate();
        s.run();
        s.shot(&format!("picture-{name}"));
    }
    s.click("flip");
    s.click("turn");
    assert_ne!(s.app.moving().unwrap().placed(), start);
    s.click("reset move");
    assert_eq!(s.app.moving().unwrap().placed(), start);
    s.click("handles move");
    assert_eq!(s.app.moving().unwrap().handles(), Handles::Move);
    assert_eq!(s.click("confirm"), [CanvasOp::Place]);
}

#[test]
fn unsaved_changes_are_asked_about() {
    let mut s = Screen::new();
    s.click("menu");
    s.click("open");
    assert_eq!(s.app.take_file_requests(), [FileRequest::ChooseFile]);
    let leave = Leave::Open("a.icreate".into());
    assert!(s.ui.find("open").is_none(), "the panel is still open");
    for (answer, expected) in [
        ("save changes", vec![FileRequest::SaveThen(leave.clone())]),
        ("discard changes", vec![FileRequest::Discard(leave.clone())]),
        ("cancel", vec![]),
    ] {
        s.ui.ask_before(leave.clone());
        s.run();
        s.shot("question");
        s.click(answer);
        assert_eq!(s.app.take_file_requests(), expected);
        assert!(s.ui.find(answer).is_none(), "the question is still there");
    }
}

#[test]
fn sizes_can_be_typed() {
    let mut s = Screen::new();
    s.click("menu");
    s.click("new canvas");
    s.shot("new-canvas");
    let digit = |c| KeyPress {
        text: Some(c),
        action: Some(Action::ActualSize),
        ..Default::default()
    };
    let undo = KeyPress {
        action: Some(Action::Undo),
        ..Default::default()
    };
    assert!(s.ui.key(&undo), "nothing reaches the artwork behind it");
    assert!(s.ui.key(&digit('1')));
    s.click("width");
    for c in "1000".chars() {
        assert!(s.ui.key(&digit(c)));
        s.run();
    }
    let key = |key| KeyPress {
        key: Some(key),
        ..Default::default()
    };
    assert!(s.ui.key(&key(EditKey::Tab)));
    s.run();
    for c in "7005".chars() {
        assert!(s.ui.key(&digit(c)));
    }
    assert!(s.ui.key(&key(EditKey::Backspace)));
    s.run();
    assert!(s.ui.key(&key(EditKey::Enter)));
    s.run();
    s.click("create");
    assert!(!s.ui.key(&digit('1')), "shortcuts work again");
    assert!(!s.ui.key(&undo));
    let size = CanvasSize::new(1000, 700);
    let asked = s.app.take_file_requests();
    let [FileRequest::Leave(Leave::New(new))] = &asked[..] else {
        panic!("{asked:?}")
    };
    assert_eq!(new.size, size);
    assert!(
        !s.pointer(Phase::Down, Vec2::new(900.0, 600.0)),
        "still open"
    );
    s.pointer(Phase::Up, Vec2::new(900.0, 600.0));

    s.click("menu");
    s.click("new canvas");
    assert!(s.ui.key(&key(EditKey::Escape)));
    s.run();
    assert!(!s.ui.new_canvas.is_open());
}

#[test]
fn a_press_on_the_canvas_only_closes_a_menu() {
    let mut s = Screen::new();
    s.click("layers");
    let canvas = Vec2::new(300.0, 600.0);
    let closed = s.covered("menu-closed");
    s.click("blend");
    let open = s.covered("menu-open");
    assert!(open > closed + 10_000);
    assert!(s.pointer(Phase::Down, canvas), "this would leave a dot");
    s.pointer(Phase::Move, canvas + Vec2::new(50.0, 0.0));
    s.pointer(Phase::Up, canvas);
    assert!(s.covered("menu-closed-again") < closed + 1_000);
    assert!(!s.pointer(Phase::Down, canvas), "drawing has to work now");
}

#[test]
fn rejected_touches_press_nothing() {
    let mut s = Screen::new();
    s.click("layers");
    let clear = s.ui.find("clear").unwrap();
    for tool in [Tool::Finger, Tool::Pen] {
        assert!(s.with_tool(tool, Phase::Down, clear));
        assert!(s.with_tool(tool, Phase::Cancel, clear));
        assert_eq!(s.app.take_ops(), []);
        // Losing the window's focus is the same.
        assert!(s.with_tool(tool, Phase::Down, clear));
        s.ui.release_pointers();
        s.run();
        assert_eq!(s.app.take_ops(), []);
        assert!(!s.ui.is_holding());
        s.with_tool(tool, Phase::Down, clear);
        s.with_tool(tool, Phase::Up, clear);
        assert_eq!(s.app.take_ops(), [CanvasOp::Layer(LayerOp::Clear)]);
    }
    // A slider stays where it was let go.
    let slider = s.ui.find("layer opacity").unwrap();
    s.with_tool(Tool::Finger, Phase::Down, slider);
    s.with_tool(Tool::Finger, Phase::Move, slider - Vec2::new(30.0, 0.0));
    let ops = s.app.take_ops();
    let Some(CanvasOp::Layer(LayerOp::Update(layer))) = ops.last() else {
        panic!("{ops:?}");
    };
    let id = layer.id;
    s.layers.get_mut(id).unwrap().clone_from(layer);
    s.with_tool(Tool::Finger, Phase::Cancel, slider);
    for op in s.app.take_ops() {
        if let CanvasOp::Layer(LayerOp::Update(new)) = op {
            assert_eq!(&new, s.layers.active());
        }
    }
}

#[test]
fn a_finger_scrolls_the_layer_list() {
    let mut s = Screen::new();
    while s.layers.add().is_some() {}
    s.click("layers");
    let row = s.ui.find("layer opacity").unwrap() + Vec2::new(0.0, 200.0);
    let before = s.shot("list");
    s.with_tool(Tool::Finger, Phase::Down, row);
    for i in 1..=8 {
        s.with_tool(
            Tool::Finger,
            Phase::Move,
            row - Vec2::new(0.0, 20.0 * i as f32),
        );
    }
    s.with_tool(Tool::Finger, Phase::Up, row - Vec2::new(0.0, 160.0));
    s.run();
    let after = s.shot("list-scrolled");
    let changed = before
        .chunks(4)
        .zip(after.chunks(4))
        .filter(|(a, b)| a != b);
    assert!(changed.count() > 2_000, "nothing moved");
    assert_eq!(s.app.take_ops(), [], "a swipe is not a click");
}

#[test]
fn a_finger_scrolls_the_brush_settings_without_changing_them() {
    let mut s = Screen::new();
    s.click("brush");
    s.run();
    let before = s.app.active_brush_mut().clone();
    let swipe = |s: &mut Screen, by: Vec2| {
        let at = s.ui.find("Spacing").unwrap();
        s.with_tool(Tool::Finger, Phase::Down, at);
        for i in 1..=10 {
            s.with_tool(Tool::Finger, Phase::Move, at + by * i as f32);
        }
        s.with_tool(Tool::Finger, Phase::Up, at + by * 10.0);
        s.run();
        s.ui.find("Spacing").unwrap() - at
    };
    let moved = swipe(&mut s, Vec2::new(1.0, -8.0));
    assert!((-90.0..-70.0).contains(&moved.y), "{moved}");
    assert_eq!(*s.app.active_brush_mut(), before);

    let moved = swipe(&mut s, Vec2::new(4.0, 1.0));
    assert_eq!(moved, Vec2::ZERO);
    assert!(s.app.active_brush_mut().spacing > 1.2);

    // A tap goes straight there.
    s.click("Spacing");
    assert!((s.app.active_brush_mut().spacing - 1.005).abs() < 0.02);
    s.shot("brush-settings");
}

#[test]
fn many_brushes_and_palettes_fit() {
    let mut s = Screen::new();
    let imported = (0..70).map(|i| brush_engine::Brush {
        name: format!("Imported brush with quite a long name {i}"),
        missing_tip: (i % 3 == 0).then(|| "elsewhere".into()),
        ..Default::default()
    });
    let presets = s.app.shelf.brushes().len();
    assert_eq!(s.app.shelf.add(imported.collect()), 70);
    s.app.shelf.palettes.push(brush_io::Palette {
        name: "Imported palette".into(),
        colors: (0..90).map(|i| [i * 2, 90, 255 - i * 2]).collect(),
    });
    s.click("brush");
    for _ in 0..3 {
        s.run();
    }
    s.shot("many-brushes");
    s.click("choose tip");
    s.click("import");
    let asked = s.app.take_file_requests();
    assert_eq!(asked, [FileRequest::ChooseTip, FileRequest::Import]);

    s.click("remove brush");
    assert_eq!(s.app.shelf.brushes().len(), presets + 70);
    s.click("remove brush");
    assert_eq!(s.app.shelf.brushes().len(), presets + 69);
    s.click("remove brush");
    s.click("copy brush");
    s.click("remove brush");
    let left = s.app.shelf.brushes().len();
    assert_eq!(left, presets + 70, "not asked again");

    s.click("color");
    s.run();
    s.shot("palettes");
}

/// Draws every preset with the mouse, mostly for a human to look at.
#[test]
fn every_preset_draws() {
    let mut s = Screen::new();
    let count = s.app.shelf.brushes().len();
    let apart = 660.0 / count as f32;
    let mut before = s.shot("presets");
    for index in 0..count {
        s.app.choose_brush(index);
        for i in 0..=60u64 {
            let t = i as f32 / 60.0;
            let phase = match i {
                0 => Phase::Down,
                60 => Phase::Up,
                _ => Phase::Move,
            };
            s.app.handle(app_shell::InputEvent::Pointer(InputSample {
                pointer_id: 1,
                tool: Tool::Mouse,
                phase,
                button: PointerButton::Primary,
                pos: Vec2::new(
                    330.0 + 620.0 * t,
                    150.0 + apart * index as f32 + 25.0 * (t * 9.0).sin(),
                ),
                pressure: 1.0,
                tilt: 0.0,
                azimuth: 0.0,
                timestamp: Duration::from_millis(i * 8),
            }));
        }
        let (gpu, canvas) = (&s.renderer.gpu, &mut s.renderer.canvas);
        for op in s.app.take_ops() {
            match op {
                CanvasOp::Begin(paint) => canvas.begin_stroke(gpu, paint),
                CanvasOp::Dabs(dabs) => canvas.add_dabs(&dabs),
                CanvasOp::End => canvas.end_stroke(gpu),
                other => panic!("{other:?}"),
            }
        }
        let after = s.shot("presets");
        let pairs = before.chunks(4).zip(after.chunks(4));
        let changed = pairs.filter(|(a, b)| a != b).count();
        assert!(changed > 1500, "brush {index} changed {changed} px");
        before = after;
    }
}

#[test]
fn tools_and_the_eraser_have_panels() {
    let mut s = Screen::new();
    s.click("tools");
    s.shot("tools-panel");
    s.click("tool box");
    assert_eq!(s.app.mode(), ToolMode::Box);
    assert_eq!(s.ui.find("tool box"), None);
    s.app.has_selection = true;
    s.run();
    s.run();
    s.shot("tools-selected");
    let ops = s.click("invert");
    assert_eq!(ops, [CanvasOp::Selection(SelectionOp::Invert)]);
    let ops = s.click("deselect");
    assert_eq!(ops, [CanvasOp::Selection(SelectionOp::Nothing)]);
    s.app.has_selection = false;

    s.click("eraser");
    assert_eq!(s.app.mode(), ToolMode::Erase);
    s.click("eraser");
    s.run();
    s.shot("eraser-panel");
    assert_eq!(s.ui.find("tip"), None, "that is for the shelf");
}

#[test]
fn smearing_and_symmetry_have_settings() {
    use app_shell::SymmetryKind;
    let mut s = Screen::new();
    s.click("tools");
    s.click("tool smudge");
    assert_eq!(s.app.mode(), ToolMode::Smudge);
    s.run();
    s.shot("smudge");
    s.click("tools");
    assert_eq!(s.ui.find("symmetry around"), None, "folded");
    s.unfold("symmetry section");
    s.click("symmetry around");
    assert_eq!(s.app.symmetry.kind, SymmetryKind::Around);
    s.run();
    s.run();
    let marks = s.app.marks();
    assert!(!marks.is_empty(), "the lines can be seen");
    let gpu = &s.renderer.gpu;
    s.renderer.canvas.set_marks(gpu, &marks, 1.0);
    s.shot("symmetry");
}

#[test]
fn colours_have_sliders() {
    let mut s = Screen::new();
    // Something colourful to look at.
    let layer = s.renderer.canvas.layers().active().id;
    for coord in CanvasSize::new(1024, 1024).tiles() {
        let [left, top] = coord.origin();
        let pixels: Vec<u8> = (0..256 * 256u32)
            .flat_map(|i| {
                let (x, y) = (left + i % 256, top + i / 256);
                let color = core_engine::Hsv {
                    h: x as f32 / 1024.0,
                    s: 1.0 - (y as f32 / 512.0 - 1.0).max(0.0),
                    v: (y as f32 / 512.0).min(1.0),
                };
                let [r, g, b] = color.to_rgb().map(|v| (v * 255.0) as u8);
                [r, g, b, 255]
            })
            .collect();
        let id = core_engine::TileId { layer, coord };
        let Renderer { gpu, canvas, .. } = &mut s.renderer;
        canvas.write_tile(gpu, id, &pixels).unwrap();
    }
    s.click("tools");
    s.shot("tools-panel-adjust");
    assert_eq!(s.click("tool adjust"), [CanvasOp::Adjust]);
    let Renderer { gpu, canvas, .. } = &mut s.renderer;
    canvas.begin_adjust(gpu).unwrap();
    s.app.adjust_ready(Ok(()));
    s.run();
    s.run();
    let before = s.shot("adjust-before");
    let mut last = before;
    for (slider, x) in [("hue", 60.0), ("brightness", 50.0), ("warmth", 90.0)] {
        let pos = s.ui.find(&format!("{slider} slider")).unwrap();
        assert!(s.pointer(Phase::Down, pos));
        assert!(s.pointer(Phase::Move, pos + Vec2::new(x, 0.0)));
        assert!(s.pointer(Phase::Up, pos + Vec2::new(x, 0.0)));
        let adjusting = s.app.adjusting().unwrap();
        s.renderer.canvas.set_adjust(adjusting.adjustment, false);
        let now = s.shot(&format!("adjust-{slider}"));
        let pairs = last.chunks(4).zip(now.chunks(4));
        assert!(pairs.filter(|(a, b)| a != b).count() > 50_000);
        last = now;
    }
    // Near enough to the middle.
    let pos = s.ui.find("hue slider").unwrap();
    s.pointer(Phase::Down, pos + Vec2::new(2.0, 0.0));
    s.pointer(Phase::Up, pos + Vec2::new(2.0, 0.0));
    assert_eq!(s.app.adjusting().unwrap().adjustment.hue, 0.0);
    // To the very end, and not beyond.
    let pos = s.ui.find("contrast slider").unwrap();
    s.pointer(Phase::Down, pos);
    s.pointer(Phase::Move, pos - Vec2::new(900.0, 0.0));
    s.pointer(Phase::Up, pos - Vec2::new(900.0, 0.0));
    assert_eq!(s.app.adjusting().unwrap().adjustment.contrast, -100.0);
    s.click("reset colours");
    assert_eq!(s.click("abandon"), [CanvasOp::EndAdjust(None)]);
    assert_eq!(s.app.mode(), ToolMode::Paint);
}

#[test]
fn liquify_and_lasso_fill_have_settings() {
    let mut s = Screen::new();
    s.click("tools");
    s.click("tool liquify");
    assert_eq!(s.app.mode(), ToolMode::Liquify);
    s.run();
    s.shot("liquify");
    s.click("liquify grow");
    assert_eq!(s.app.liquify, brush_engine::WarpKind::Grow);
    // The list of brushes is still about those to paint with.
    let size = s.app.active_brush().size;
    s.click("brush");
    assert_eq!(s.app.mode(), ToolMode::Paint);
    assert_ne!(s.app.active_brush().size, size);
    s.click("tools");
    s.click("tool lasso fill");
    s.run();
    s.click("lasso erases");
    assert!(s.app.lasso_erases);
    s.shot("lasso-fill");
}

#[test]
fn the_canvas_can_be_cropped_and_resized() {
    let mut s = Screen::new();
    s.click("tools");
    s.unfold("canvas section");
    s.shot("tools-canvas");
    s.click("crop canvas");
    assert_eq!(s.app.mode(), ToolMode::Crop);
    let frame = [glam::IVec2::new(200, -100), glam::IVec2::new(900, 700)];
    s.app.crop_mut().unwrap().set_frame(frame);
    s.run();
    let marks = s.app.marks();
    s.renderer.canvas.set_marks(&s.renderer.gpu, &marks, 2.0);
    let shot = s.shot("crop");
    let light = |x: f32, y: f32| {
        let at = s.app.view.to_screen(Vec2::new(x, y)).as_uvec2();
        shot[((at.y * SIZE.0 + at.x) * 4) as usize]
    };
    // The picture is white, and dark where it will be gone. All parts are as dark.
    assert_eq!(light(500.0, 300.0), 255);
    let dark = light(100.0, 300.0);
    assert!(dark < 120, "{dark}");
    for (x, y) in [
        (950.0, 300.0),
        (500.0, 800.0),
        (100.0, 900.0),
        (960.0, 100.0),
    ] {
        assert_eq!(light(x, y), dark, "{x} {y}");
    }
    assert!(light(500.0, -20.0) > light(100.0, -20.0), "the new room");
    s.click("crop 4:3");
    let CanvasSize { width, height } = s.app.crop().unwrap().size();
    assert_eq!((width, height), (1024, 768));
    let done = s.click("confirm");
    assert!(matches!(done[..], [CanvasOp::Crop { .. }]), "{done:?}");

    s.click("tools");
    // Still unfolded.
    s.click("resize canvas");
    s.shot("resize");
    let undo = KeyPress {
        action: Some(Action::Undo),
        ..Default::default()
    };
    assert!(s.ui.key(&undo), "nothing reaches the artwork behind it");
    let key = |key| KeyPress {
        key: Some(key),
        ..Default::default()
    };
    s.click("new width");
    for c in "9000".chars() {
        assert!(s.ui.key(&KeyPress {
            text: Some(c),
            ..Default::default()
        }));
        s.run();
    }
    s.ui.key(&key(EditKey::Enter));
    s.run();
    s.run();
    // Typing has ended, but no more than that.
    assert!(s.ui.find("resize").is_some() && s.app.take_ops().is_empty());
    s.shot("resize-large");
    s.click("keep proportions");
    s.click("size 50");
    s.ui.key(&key(EditKey::Enter));
    s.run();
    assert_eq!(
        s.app.take_ops(),
        [CanvasOp::Resize(CanvasSize::new(512, 512))]
    );
    s.click("tools");
    s.click("resize canvas");
    s.ui.key(&key(EditKey::Escape));
    s.run();
    s.run();
    assert_eq!(s.ui.find("resize"), None);
}

#[test]
fn a_typed_size_counts_without_enter() {
    for tool in [Tool::Mouse, Tool::Pen] {
        let mut s = Screen::new();
        s.click("tools");
        s.unfold("canvas section");
        s.click("resize canvas");
        let tap = |s: &mut Screen, name: &str| {
            let pos = s.ui.find(name).unwrap();
            s.with_tool(tool, Phase::Down, pos);
            s.with_tool(tool, Phase::Up, pos);
        };
        tap(&mut s, "new width");
        for c in "500".chars() {
            s.ui.key(&KeyPress {
                text: Some(c),
                ..Default::default()
            });
            s.run();
        }
        tap(&mut s, "resize");
        assert_eq!(
            s.app.take_ops(),
            [CanvasOp::Resize(CanvasSize::new(500, 500))],
            "{tool:?}"
        );
    }
}

#[test]
fn guides_have_settings_and_can_be_seen() {
    use app_shell::GuideKind;
    let mut s = Screen::new();
    // Light, dark, and a blue like that of the lines.
    let layer = s.renderer.canvas.layers().active().id;
    for coord in CanvasSize::new(1024, 1024).tiles() {
        let color = match coord.x {
            0 | 1 => continue,
            2 => [20, 20, 24, 255],
            _ => [50, 120, 200, 255],
        };
        let pixels = color.repeat(256 * 256);
        let id = core_engine::TileId { layer, coord };
        let Renderer { gpu, canvas, .. } = &mut s.renderer;
        canvas.write_tile(gpu, id, &pixels).unwrap();
    }
    let show = |s: &mut Screen, name: &str| {
        s.run();
        s.run();
        let marks = s.app.marks();
        s.renderer.canvas.set_marks(&s.renderer.gpu, &marks, 1.5);
        s.shot(&format!("guide-{name}"));
    };
    s.click("tools");
    s.unfold("guides section");
    for (name, kind) in [
        ("ruler", GuideKind::Ruler),
        ("circle", GuideKind::Circle),
        ("rays", GuideKind::Rays),
        ("grid", GuideKind::Grid),
        ("perspective", GuideKind::Perspective),
    ] {
        s.click(&format!("guide {name}"));
        assert_eq!(s.app.guides.kind, kind);
        show(&mut s, name);
        if kind == GuideKind::Grid {
            s.click("isometric grid");
            assert!(s.app.guides.isometric);
            let pos = s.ui.find("grid size").unwrap();
            let before = s.app.guides.cell();
            s.pointer(Phase::Down, pos + Vec2::new(30.0, 0.0));
            s.pointer(Phase::Up, pos + Vec2::new(30.0, 0.0));
            assert_ne!(s.app.guides.cell(), before);
            show(&mut s, "isometric");
        }
    }
    for (name, count) in [("one point", 1), ("three points", 3)] {
        s.click(name);
        assert_eq!(s.app.guides.vanishing, count);
        show(&mut s, name);
    }
    s.click("guide snap");
    assert!(!s.app.guides.snaps());
    s.click("move guide");
    assert!(s.app.is_moving_guide());
    s.run();
    assert_eq!(s.ui.find("move guide"), None, "the panel closes");
    show(&mut s, "moving");
    // Something else to place on the canvas.
    s.click("tools");
    s.unfold("symmetry section");
    s.click("symmetry left");
    s.run();
    s.click("symmetry centre");
    assert!(s.app.placing_center && !s.app.is_moving_guide());
    s.click("symmetry off");
    s.run();
    s.click("tools");
    s.run();
    s.click("bar move guide");
    s.run();
    s.click("bar reset guide");
    s.click("confirm");
    assert!(!s.app.is_moving_guide());
    show(&mut s, "bar");
    s.click("bar snap");
    assert!(s.app.guides.snaps());
    s.click("bar move guide");
    s.run();
    s.click("abandon");
    s.run();
    s.click("bar guide off");
    assert!(!s.app.guides.is_on() && s.app.marks().is_empty());
    s.run();
    assert_eq!(s.ui.find("bar snap"), None);
}

#[test]
fn the_clipboard_and_the_reference_picture_work_with_a_mouse() {
    let mut s = Screen::new();
    s.click("menu");
    s.shot("files-clipboard");
    for (name, request) in [
        ("copy", FileRequest::Copy(Copying::Layer)),
        ("cut", FileRequest::Copy(Copying::Cut)),
        ("copy all", FileRequest::Copy(Copying::All)),
        ("paste", FileRequest::Paste),
        ("reference", FileRequest::ChooseReference),
        ("overview", FileRequest::ShowOverview),
        ("export", FileRequest::Export),
        ("export photoshop", FileRequest::ExportPhotoshop),
    ] {
        if s.ui.find(name).is_none() {
            s.click("menu");
        }
        s.click(name);
        assert_eq!(s.app.take_file_requests(), [request], "{name}");
    }
    assert!(s.ui.find("share").is_none(), "only where the system can");

    // Transparent paper and a dark line.
    let rgba: Vec<u8> = (0..300 * 500)
        .flat_map(|i| {
            if (i % 300 + i / 300) % 60 < 6 {
                [20, 30, 60, 255]
            } else {
                [0; 4]
            }
        })
        .collect();
    s.ui.show_reference(300, 500, &rgba);
    s.run();
    s.run();
    s.shot("reference");
    let bar = s.ui.find("reference bar").unwrap();
    assert!(s.pointer(Phase::Down, bar));
    assert!(s.pointer(Phase::Move, bar - 100.0));
    assert!(s.pointer(Phase::Up, bar - 100.0));
    s.run();
    let moved = s.ui.find("reference bar").unwrap();
    assert!((moved - bar + 100.0).length() < 1.0);
    let middle = s.ui.find("reference picture").unwrap();
    assert!(s.ui.wheel(middle, 3.0));
    s.run();
    s.shot("reference-zoomed");
    s.click("close reference");
    s.run();
    assert!(!s.ui.wheel(middle, 3.0));
}

#[test]
fn gradients_have_a_bar_and_a_panel() {
    let mut s = Screen::new();
    s.app.set_rgb([0.2, 0.45, 0.8]);
    s.click("tools");
    s.click("tool gradient");
    assert_eq!(s.app.mode(), ToolMode::Gradient);
    s.run();
    s.shot("gradient-hint");
    for (phase, x) in [
        (Phase::Down, 420.0),
        (Phase::Move, 600.0),
        (Phase::Up, 860.0),
    ] {
        let pos = Vec2::new(x, 300.0 + x * 0.1);
        assert!(!s.pointer(phase, pos));
        s.app
            .handle(app_shell::InputEvent::Pointer(sample(phase, pos)));
    }
    assert_eq!(s.app.take_ops(), [CanvasOp::Gradient]);
    s.renderer.canvas.begin_gradient(&s.renderer.gpu).unwrap();
    let show = |s: &mut Screen, name: &str| {
        s.ui.invalidate();
        s.run();
        s.run();
        let Renderer { gpu, canvas, .. } = &mut s.renderer;
        canvas.set_gradient(s.app.gradient_fill().unwrap());
        canvas.set_marks(gpu, &s.app.marks(), 1.5);
        s.shot(name)
    };
    let mut last = show(&mut s, "gradient-straight");
    for (button, name) in [
        ("gradient mirrored", "gradient-mirrored"),
        ("gradient round", "gradient-round"),
        ("gradient around", "gradient-around"),
        ("gradient reverse", "gradient-reverse"),
        ("gradient colours", "gradient-colours"),
        ("gradient two", "gradient-two"),
        ("gradient rainbow", "gradient-rainbow"),
        ("copy gradient", "gradient-own"),
    ] {
        if s.ui.find(button).unwrap().y > 780.0 {
            // Further down in the list.
            let at = s.ui.find("gradient fading").unwrap();
            for _ in 0..12 {
                s.ui.wheel(at, -3.0);
                s.run();
            }
        }
        if button == "copy gradient" {
            let at = s.ui.find("gradient rainbow").unwrap();
            for _ in 0..12 {
                s.ui.wheel(at, 3.0);
                s.run();
            }
        }
        s.click(button);
        if button == "gradient rainbow" {
            // It gets larger by the settings of two colours being gone.
            s.run();
        }
        let now = show(&mut s, name);
        let pairs = last.chunks(4).zip(now.chunks(4));
        assert!(pairs.filter(|(a, b)| a != b).count() > 2_000, "{name}");
        last = now;
    }
    assert_eq!(s.app.shelf.gradients.own.len(), 1);
    // Drag one of its colours, but not past the next.
    let bar = s.ui.find("gradient stops").unwrap();
    let count = s.app.shelf.gradients.own[0].stops.len();
    s.click("gradient stops");
    let stops = |s: &Screen| s.app.shelf.gradients.own[0].stops.clone();
    let before = stops(&s);
    assert_eq!(before.len(), count, "there is one in the middle already");
    s.pointer(Phase::Down, bar);
    s.pointer(Phase::Move, bar + Vec2::new(12.0, 0.0));
    s.pointer(Phase::Move, bar + Vec2::new(200.0, 0.0));
    s.pointer(Phase::Up, bar + Vec2::new(200.0, 0.0));
    let after = stops(&s);
    assert_ne!(after, before);
    assert!(after.is_sorted_by(|a, b| a.at <= b.at));
    s.click("remove gradient");
    s.click("remove gradient");
    assert!(s.app.shelf.gradients.own.is_empty());
    s.click("gradient colours");
    assert!(s.ui.find("copy gradient").is_none(), "the panel closes");
    s.click("gradient colours");
    // Another tool has no use for it.
    s.click("eraser");
    s.run();
    assert!(s.ui.find("copy gradient").is_none());
}

#[test]
fn hundreds_of_brushes_can_be_sorted_and_found() {
    let mut s = Screen::new();
    for set in 0..5 {
        let brushes = (0..80).map(|i| brush_engine::Brush {
            name: format!("Brush {set}-{i}"),
            ..Default::default()
        });
        let name = format!("Set {set}");
        assert_eq!(s.app.shelf.add_to_folder(brushes.collect(), &name), 80);
    }
    s.app.shelf.choose(2);
    s.click("brush");
    for _ in 0..3 {
        s.run();
    }
    s.shot("folders-panel");
    let started = std::time::Instant::now();
    for _ in 0..20 {
        s.ui.invalidate();
        s.run();
    }
    let each = started.elapsed() / 20;
    println!("{each:?} for each frame with 400 brushes");
    // No more than what can be seen has to be drawn.
    let wanted = s.ui.take_wanted_strokes();
    assert!(wanted.len() < 12, "{}", wanted.len());
    assert!(each < Duration::from_millis(60), "{each:?}");
    s.click("find brush");
    for text in "3-7".chars() {
        let press = app_shell::KeyPress {
            text: Some(text),
            ..Default::default()
        };
        assert!(s.ui.key(&press));
        s.run();
    }
    s.shot("folders-search");
    let place = s.ui.find("folder of brush").unwrap();
    s.click("folder of brush");
    s.run();
    s.shot("folders-move");
    s.click("new folder");
    // The jump of the pointer pulled the list along. It springs back.
    for _ in 0..60 {
        std::thread::sleep(Duration::from_millis(16));
        s.ui.invalidate();
        s.run();
    }
    s.shot("folders-new");
    let now = s.ui.find("folder name").unwrap();
    assert!(
        (now.y - place.y).abs() < 2.0,
        "{now:?} instead of {place:?}"
    );
    assert_eq!(s.app.shelf.groups().folders.len(), 6);
    assert_eq!(s.app.shelf.groups().folder_of(s.app.shelf.id()), Some(5));
}
