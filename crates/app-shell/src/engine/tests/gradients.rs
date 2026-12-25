//! Gradients that are not decided yet, whichever way that ends, and imported sets of brushes.

use super::*;
use crate::{GradientChoice, LayerOp};
use core_engine::{Surface, TILE_SIZE};

const START: [(f32, f32); 3] = [(20.0, 100.0), (150.0, 100.0), (280.0, 100.0)];

impl Engine {
    fn is_filling(&self) -> bool {
        let canvas = &self.renderer.as_ref().unwrap().canvas;
        assert_eq!(canvas.is_filling(), self.app.gradient().is_some());
        canvas.is_filling()
    }

    /// From red to nothing, unless something else was chosen.
    fn start_gradient(&mut self) {
        self.act(Action::UseTool(ToolMode::Gradient));
        assert!(!self.is_filling());
        self.drag(&START);
        assert!(self.is_filling() && self.dirty && self.ui.needs_run());
        self.dirty = false;
        self.update_canvas(Duration::ZERO);
        assert!(!self.dirty, "no frames without a reason");
    }

    fn pixel(&mut self, x: usize, y: usize) -> [u8; 3] {
        let at = (y * 300 + x) * 4;
        self.pixels()[at..at + 3].try_into().unwrap()
    }
}

fn started(folder: &Folder) -> Engine {
    let mut e = engine(folder, true);
    e.new_canvas();
    (e.app.view.zoom, e.app.view.pan) = (1.0, Vec2::ZERO);
    e.app.set_rgb([1.0, 0.0, 0.0]);
    e
}

#[test]
fn a_gradient_is_kept_whichever_way_it_ends() {
    let folder = folder("gradient");
    let mut e = started(&folder);
    let empty = e.pixels();
    e.ask(FileRequest::Save);
    let recorded = film(&mut e).len();

    e.start_gradient();
    // Nothing is recorded or saved until it is decided.
    assert!(!e.can_record() && e.autosave_due().is_none() && !e.is_unsaved());
    e.record();
    e.act(Action::Confirm);
    assert!(!e.is_filling() && e.can_record() && e.is_unsaved());
    assert!(e.autosave_due().is_some());
    assert_eq!(e.app.mode(), ToolMode::Gradient, "for the next one");
    assert_eq!(e.undo_steps(), 1);
    assert_eq!(e.app.recent_colors(), [[1.0, 0.0, 0.0]]);
    let filled = e.pixels();
    assert_eq!(film(&mut e).len(), recorded + 1);
    assert_eq!(e.pixel(10, 50), [255, 0, 0]);
    assert_eq!(e.pixel(290, 50), [255, 255, 255]);
    let [r, g, b] = e.pixel(150, 100);
    assert!(r == 255 && (126..=129).contains(&g) && g == b, "{g} {b}");
    e.act(Action::Undo);
    assert_eq!(e.pixels(), empty);
    e.act(Action::Redo);
    assert_eq!(e.pixels(), filled);
    e.act(Action::Undo);

    for action in [Action::Abandon, Action::Undo] {
        e.start_gradient();
        e.act(action);
        assert!(!e.is_filling());
        assert_eq!((e.pixels() == empty, e.undo_steps()), (true, 0));
    }
    // Redo in the middle of it keeps it, and then there is nothing to redo.
    e.start_gradient();
    e.act(Action::Redo);
    assert_eq!((e.pixels() == filled, e.undo_steps()), (true, 1));
    e.act(Action::Undo);

    // In the same moment: another tool.
    e.start_gradient();
    e.app.act(Action::UseTool(ToolMode::Move));
    e.update_canvas(Duration::ZERO);
    assert!(!e.is_filling() && e.app.moving().is_some());
    e.act(Action::Abandon);
    assert_eq!(e.pixels(), filled);
    e.act(Action::Undo);

    type End = fn(&mut Engine);
    let ends: [(&str, usize, End); 5] = [
        ("a layer", 1, |e| e.app.layer(LayerOp::Add)),
        ("the maker", 0, |e| {
            e.app.open_maker(false);
            e.app.close_maker(false);
        }),
        ("cropping", 0, |e| {
            e.app.act(Action::UseTool(ToolMode::Crop))
        }),
        ("the guide", 0, |e| {
            e.app.set_guide(crate::GuideKind::Rays);
            e.app.move_guide();
        }),
        ("pausing", 0, |e| e.handle(Message::Pause).unwrap()),
    ];
    for (what, steps, end) in ends {
        e.start_gradient();
        end(&mut e);
        e.update_canvas(Duration::ZERO);
        assert!(!e.is_filling(), "{what}");
        assert_eq!(e.undo_steps(), steps + 1, "{what}");
        for _ in 0..steps {
            e.act(Action::Undo);
        }
        assert_eq!(e.pixels(), filled, "{what}");
        e.app.leave_crop();
        e.app.leave_guide(true);
        e.app.set_guide(crate::GuideKind::Off);
        (e.app.view.zoom, e.app.view.pan) = (1.0, Vec2::ZERO);
        e.act(Action::Undo);
        assert_eq!(e.pixels(), empty, "{what}");
    }

    // Leaving keeps it too.
    e.start_gradient();
    e.ask(FileRequest::ShowGallery);
    assert!(!e.is_filling());
    let path = e.document.path.clone().unwrap();
    e.finish_saving();
    drop(e);
    let mut e = engine(&folder, true);
    e.ask(FileRequest::Leave(Leave::Open(path)));
    assert_eq!(e.pixels(), filled);
}

#[test]
fn a_gradient_can_be_changed_until_it_is_kept() {
    let folder = folder("gradient-change");
    let mut e = started(&folder);
    let empty = e.pixels();
    e.act(Action::UseTool(ToolMode::Gradient));
    // Only a tap.
    e.drag(&[(100.0, 100.0), (102.0, 101.0)]);
    assert!(!e.is_filling() && e.undo_steps() == 0);
    e.start_gradient();
    let before = e.app.gradient().unwrap();
    // A handle, all of it, and then another one.
    e.drag(&[(280.0, 100.0), (285.0, 150.0), (280.0, 180.0)]);
    let turned = e.app.gradient().unwrap();
    assert_eq!((turned[0], turned[1]), (before[0], Vec2::new(280.0, 180.0)));
    e.drag(&[(150.0, 140.0), (150.0, 130.0)]);
    let moved = e.app.gradient().unwrap();
    assert_eq!(moved, turned.map(|p| p - Vec2::new(0.0, 10.0)));
    // Taking a tap for a new one would lose all of that.
    e.drag(&[(100.0, 20.0), (101.0, 20.0)]);
    assert_eq!(e.app.gradient(), Some(moved));
    e.drag(&[(100.0, 0.0), (100.0, 100.0), (100.0, 200.0)]);
    // The colours, as if chosen in the panel, show at once.
    e.app.shelf.gradients.chosen = "black and white".into();
    e.update_canvas(Duration::ZERO);
    let shown = e.pixels_in_the_air();
    e.app.shelf.gradients.reversed = true;
    e.update_canvas(Duration::ZERO);
    assert_ne!(e.pixels_in_the_air(), shown);
    assert!(e.is_filling() && e.undo_steps() == 0);
    e.act(Action::Confirm);
    assert_eq!(e.undo_steps(), 1);
    let (top, bottom) = (e.pixel(50, 2)[0], e.pixel(50, 197)[0]);
    assert!(top > 250 && bottom < 5, "{top} {bottom}");
    assert!(e.app.recent_colors().is_empty(), "red was not used");
    e.act(Action::Undo);
    assert_eq!(e.pixels(), empty);

    // Two fingers are not about painting: what the first one began is gone.
    let finger = |e: &mut Engine, id, phase, x, y, ms| {
        e.app.handle(InputEvent::Pointer(InputSample {
            pointer_id: id,
            tool: Tool::Finger,
            phase,
            button: PointerButton::Primary,
            pos: Vec2::new(x, y),
            pressure: 1.0,
            tilt: 0.0,
            azimuth: 0.0,
            timestamp: Duration::from_millis(ms),
        }));
        e.update_canvas(Duration::ZERO);
    };
    finger(&mut e, 1, Phase::Down, 50.0, 50.0, 1000);
    finger(&mut e, 1, Phase::Move, 90.0, 50.0, 1020);
    assert!(e.is_filling());
    finger(&mut e, 2, Phase::Down, 200.0, 50.0, 1040);
    assert!(!e.is_filling());
    finger(&mut e, 1, Phase::Up, 90.0, 50.0, 1060);
    finger(&mut e, 2, Phase::Up, 200.0, 50.0, 1080);
    assert_eq!((e.pixels() == empty, e.undo_steps()), (true, 0));
}

#[test]
fn a_gradient_goes_only_where_it_can() {
    let folder = folder("gradient-where");
    let mut e = started(&folder);
    let layer = |e: &mut Engine, change: fn(&mut core_engine::Layer)| {
        let canvas = &e.renderer.as_ref().unwrap().canvas;
        let mut layer = canvas.layers().active().clone();
        change(&mut layer);
        e.app.layer(LayerOp::Update(layer));
        e.app.layer(LayerOp::Commit);
        e.update_canvas(Duration::ZERO);
    };
    let refused = |e: &mut Engine, what: &str| {
        e.act(Action::UseTool(ToolMode::Gradient));
        e.app.take_notice();
        e.drag(&START);
        assert!(!e.is_filling(), "{what}");
        assert!(e.app.take_notice().is_some(), "{what}");
        assert_eq!(e.app.mode(), ToolMode::Gradient);
    };
    layer(&mut e, |l| l.visible = false);
    refused(&mut e, "hidden");
    layer(&mut e, |l| (l.visible, l.lock_alpha) = (true, true));
    refused(&mut e, "nothing to keep the shape of");
    layer(&mut e, |l| l.lock_alpha = false);
    e.app.layer(LayerOp::AddFolder);
    e.update_canvas(Duration::ZERO);
    refused(&mut e, "a folder");
    e.act(Action::Undo);

    // On a mask, black hides.
    e.app.shelf.gradients.chosen = "black and white".into();
    let id = e.renderer.as_ref().unwrap().canvas.layers().active().id;
    e.app.act(Action::UseTool(ToolMode::Paint));
    e.draw_line();
    e.app.layer(LayerOp::AddMask);
    e.app.layer(LayerOp::SelectMask(id));
    e.update_canvas(Duration::ZERO);
    assert_eq!(e.app.surface, Surface::Mask);
    let line = e.pixels();
    e.start_gradient();
    e.act(Action::Confirm);
    let faded = e.pixels();
    let row = |p: &[u8], x: usize| p[(100 * 300 + x) * 4 + 1];
    assert!(row(&faded, 105) > row(&line, 105) + 60);
    e.act(Action::Undo);
    assert_eq!(e.pixels(), line);
}

#[test]
fn a_full_memory_leaves_everything_as_it_was() {
    let folder = folder("gradient-full");
    let mut e = started(&folder);
    let gpu = e.renderer.as_ref().unwrap().gpu.clone();
    let budget = TileBudget {
        gpu_tiles: 8,
        undo_gpu_tiles: 0,
        undo_ram_bytes: 0,
    };
    let size = CanvasSize::new(TILE_SIZE * 6, TILE_SIZE * 6);
    e.renderer = Some(Renderer::new(gpu, size, budget));
    e.app.set_canvas(size);
    e.act(Action::UseTool(ToolMode::Gradient));
    e.drag(&START);
    assert!(!e.is_filling() && e.undo_steps() == 0);
    let notice = e.app.take_notice().unwrap();
    assert!(notice.contains("memory"), "{notice}");
    assert_eq!(e.renderer.as_ref().unwrap().canvas.tile_count(), 0);
}

#[test]
fn guides_and_choices_are_followed() {
    let folder = folder("gradient-guide");
    let mut e = started(&folder);
    e.app.set_guide(crate::GuideKind::Grid);
    e.app.guides.set_snap(true);
    e.act(Action::UseTool(ToolMode::Gradient));
    e.drag(&[(20.0, 100.0), (150.0, 104.0), (280.0, 108.0)]);
    let [from, to] = e.app.gradient().unwrap();
    assert!((from.y - to.y).abs() < 0.1, "{from} {to}");
    let own = GradientChoice::TwoColors;
    crate::gradients::choose(&mut e.app.shelf.gradients, own);
    e.app.shelf.gradients.second = [0.0, 0.0, 1.0];
    e.act(Action::Confirm);
    assert_eq!(e.pixel(290, 50), [0, 0, 255]);
}

#[test]
fn a_tap_near_the_middle_of_the_rays_is_only_a_tap() {
    let folder = folder("gradient-rays");
    let mut e = started(&folder);
    e.start_gradient();
    // Not where the rays begin.
    e.drag(&[(20.0, 10.0), (280.0, 10.0)]);
    let line = e.app.gradient();
    e.app.set_guide(crate::GuideKind::Rays);
    e.app.guides.set_snap(true);
    let middle = e.app.guides.handles(e.app.canvas)[0];
    let near = middle + Vec2::new(0.0, 5.0);
    let view = e.app.view;
    let at = |p: Vec2| view.to_screen(p).into();
    e.drag(&[at(near), at(near + Vec2::new(0.0, 2.0))]);
    assert_eq!(e.app.gradient(), line);
}

#[test]
fn a_set_of_brushes_comes_in_a_folder() {
    let folder = folder("sets");
    let mut e = engine(&folder, true);
    let write = |name: &str, brushes: &[&str]| {
        let brushes: Vec<_> = (brushes.iter())
            .map(|name| brush_engine::Brush {
                name: (*name).into(),
                ..brush_engine::Brush::default()
            })
            .collect();
        let path = folder
            .0
            .join(format!("{name}.{}", crate::BRUSHES_EXTENSION));
        std::fs::write(&path, brush_io::write_brushes(&brushes).unwrap()).unwrap();
        path
    };
    let before = e.app.shelf.brushes().len();
    let folders = |e: &Engine| -> Vec<(String, usize)> {
        let folders = &e.app.shelf.groups().folders;
        let count = |f: &brush_io::BrushFolder| (f.name.clone(), f.brushes.len());
        folders.iter().map(count).collect()
    };
    let trees = write("Trees", &["Oak", "Pine", "Moss"]);
    let clouds = write("Clouds", &["Soft", "Oak too"]);
    let [one, two] = [("One", "A"), ("Two", "B")].map(|(name, brush)| write(name, &[brush]));

    e.file_command(FileCommand::Import(vec![one.clone()]));
    assert!(folders(&e).is_empty(), "a single brush needs none");
    assert_eq!(e.app.shelf.brush().name, "A");
    e.file_command(FileCommand::Import(vec![trees.clone(), clouds]));
    let sets = [("Trees".to_owned(), 3), ("Clouds".to_owned(), 2)];
    assert_eq!(folders(&e), sets);
    assert_eq!(e.app.shelf.brush().name, "Oak", "the first new one");
    assert_eq!(e.app.shelf.brushes().len(), before + 6);
    // Again: nothing new, and no more folders.
    e.file_command(FileCommand::Import(vec![trees]));
    assert_eq!(folders(&e), sets);
    let three = write("Three", &["C"]);
    e.file_command(FileCommand::Import(vec![one, two, three]));
    assert_eq!(folders(&e)[2], ("Imported brushes".to_owned(), 2));
    assert_eq!(e.app.shelf.brushes().len(), before + 8);
}
