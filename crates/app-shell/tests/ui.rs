//! The interface on top of a real canvas, rendered offscreen and driven by pointer samples.
//! Saves images for a human to look at.

use app_shell::{
    Action, App, AppUi, CanvasOp, EditKey, FileRequest, KeyPress, LayerOp, Leave, SelectionOp,
    StatsInfo, Summary, ToolMode, UiInfo,
};
use core_engine::{CanvasSize, InputSample, LayerStack, Phase, PointerButton, Tool};
use glam::Vec2;
use gpu_renderer::{GpuContext, Renderer, TileBudget, wgpu};
use std::time::Duration;

const SIZE: (u32, u32) = (1280, 800);

struct Screen {
    app: App,
    ui: AppUi,
    renderer: Renderer,
    layers: LayerStack,
    stats: bool,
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
                pointer_id: 1,
                tool,
                phase,
                button: PointerButton::Primary,
                pos,
                pressure: 1.0,
                tilt: 0.0,
                azimuth: 0.0,
                timestamp: Duration::ZERO,
            },
            false,
        );
        if self.ui.needs_run() {
            self.run();
        }
        taken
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
    assert_eq!(s.click("down"), layer(LayerOp::MoveTo(0)));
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
    assert_eq!(s.app.shelf.brushes().len(), 76);
    s.click("remove brush");
    assert_eq!(s.app.shelf.brushes().len(), 75);
    s.click("remove brush");
    s.click("copy brush");
    s.click("remove brush");
    assert_eq!(s.app.shelf.brushes().len(), 76, "not asked again");

    s.click("color");
    s.run();
    s.shot("palettes");
}

/// Draws every preset with the mouse, mostly for a human to look at.
#[test]
fn every_preset_draws() {
    let mut s = Screen::new();
    let count = s.app.shelf.brushes().len();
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
                    150.0 + 110.0 * index as f32 + 25.0 * (t * 9.0).sin(),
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
