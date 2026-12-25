//! Folders and masks in the layers panel of both interfaces, on top of a real canvas. Saves
//! images for a human to look at.

use app_shell::{
    App, AppUi, CanvasOp, GuideKind, Hand, Interface, LayerOp, SelectionOp, TabletSettings,
    ToolMode, UiInfo,
};
use core_engine::{
    BlendMode, CanvasSize, InputSample, Layer, LayerId, LayerKind, LayerStack, Mask, Phase,
    PointerButton, Spot, Surface, TileId, Tool,
};
use glam::Vec2;
use gpu_renderer::{GpuContext, Renderer, TileBudget, wgpu};
use std::time::Duration;

struct Screen {
    app: App,
    ui: AppUi,
    renderer: Renderer,
    size: (u32, u32),
    scale: f32,
}

impl Screen {
    /// `size` is in points.
    fn new(interface: Interface, size: (u32, u32), scale: f32, canvas: CanvasSize) -> Self {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let gpu = GpuContext::new(instance, None).expect("this test needs a GPU adapter");
        let budget = TileBudget {
            gpu_tiles: 1024,
            undo_gpu_tiles: 0,
            undo_ram_bytes: 1 << 24,
        };
        let pixels = |v: u32| (v as f32 * scale) as u32;
        let size = (pixels(size.0), pixels(size.1));
        let mut app = App::new(canvas);
        app.set_viewport(Vec2::new(size.0 as f32, size.1 as f32), scale);
        let mut ui = AppUi::new(interface);
        ui.set_tablet_settings(TabletSettings {
            hand: Some(Hand::Right),
            ..Default::default()
        });
        let mut screen = Self {
            app,
            ui,
            renderer: Renderer::new(gpu, canvas, budget),
            size,
            scale,
        };
        screen.settle();
        screen
    }

    /// Runs until nothing is left to do.
    fn settle(&mut self) {
        // Lists slow down in real time.
        let start = std::time::Instant::now();
        while start.elapsed() < Duration::from_secs(20) {
            if !self.step() {
                return;
            }
            std::thread::sleep(Duration::from_millis(3));
        }
        panic!("the panel never comes to rest");
    }

    /// One frame. Returns whether there has to be another.
    fn step(&mut self) -> bool {
        self.app.look_at_layers(self.renderer.canvas.layers());
        let info = UiInfo {
            layers: self.renderer.canvas.layers(),
            undo_steps: 3,
            redo_steps: 0,
            document: "Untitled",
            unsaved: true,
            gallery: None,
            stats: None,
        };
        let frame = self.ui.run(&mut self.app, &info, self.scale);
        self.renderer.update_ui(self.size, frame);
        let again = self.ui.update_layer_pictures(&mut self.renderer);
        again || self.ui.needs_run()
    }

    fn touch(&mut self, phase: Phase, pos: Vec2, ms: u64) {
        let sample = InputSample {
            pointer_id: 1,
            tool: Tool::Finger,
            phase,
            button: PointerButton::Primary,
            pos,
            pressure: 1.0,
            tilt: 0.0,
            azimuth: 0.0,
            timestamp: Duration::from_millis(ms),
        };
        assert!(self.ui.pointer(&sample, false));
        self.settle();
    }

    fn tap(&mut self, name: &str) -> Vec<CanvasOp> {
        let pos = self.ui.find(name).unwrap_or_else(|| panic!("no {name}"));
        self.touch(Phase::Down, pos, 1000);
        self.touch(Phase::Up, pos, 1040);
        self.app.take_ops()
    }

    fn shot(&mut self, name: &str) -> Vec<u8> {
        let view = self.app.view;
        let pixels = self.renderer.render_to_pixels(self.size, &view, true);
        let path = format!("{}/{name}.png", env!("CARGO_TARGET_TMPDIR"));
        let file = std::io::BufWriter::new(std::fs::File::create(&path).unwrap());
        let mut encoder = png::Encoder::new(file, self.size.0, self.size.1);
        encoder.set_color(png::ColorType::Rgba);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&pixels).unwrap();
        println!("wrote {path}");
        pixels
    }

    fn target(&self, name: &str) -> (Vec2, Vec2) {
        let targets = self.ui.targets();
        let found = targets.into_iter().find(|(other, ..)| other == name);
        let (_, min, max) = found.unwrap_or_else(|| panic!("no {name}"));
        (min, max)
    }

    fn tap_and_apply(&mut self, name: &str) {
        let ops = self.tap(name);
        assert!(!ops.is_empty(), "{name} does nothing");
        self.apply(ops);
    }

    /// The part of the engine that is about layers.
    fn apply(&mut self, ops: Vec<CanvasOp>) {
        let (gpu, canvas) = (&self.renderer.gpu, &mut self.renderer.canvas);
        for op in ops {
            let CanvasOp::Layer(op) = op else {
                panic!("{op:?}");
            };
            let active = canvas.layers().active().id;
            match op {
                LayerOp::Select(id) => drop(canvas.select_layer(gpu, id)),
                LayerOp::SelectMask(id) => drop(canvas.select_mask(gpu, id)),
                LayerOp::OpenFolder(id, open) => canvas.open_folder(id, open),
                LayerOp::AddFolder => drop(canvas.add_folder(gpu).unwrap()),
                LayerOp::Add => drop(canvas.add_layer(gpu).unwrap()),
                LayerOp::AddMask => assert!(canvas.add_mask(gpu, active).unwrap()),
                LayerOp::Move(id, spot) => assert!(canvas.move_layer(gpu, id, spot)),
                LayerOp::Update(new) => canvas.edit_layers(gpu, |layers| layers.update(new)),
                LayerOp::Commit => canvas.commit_edit(),
                other => panic!("{other:?}"),
            }
        }
        self.ui.invalidate();
        self.settle();
    }

    fn stack(&self) -> &LayerStack {
        self.renderer.canvas.layers()
    }

    fn active(&self) -> LayerId {
        self.stack().active().id
    }

    /// Ids and folders of all layers, from the bottom.
    fn places(&self) -> Vec<(u32, Option<u32>)> {
        let layers = self.stack().layers().iter();
        layers.map(|l| (l.id.0, l.parent.map(|p| p.0))).collect()
    }

    /// Drag the active layer by its grip so many rows down, or up.
    fn drag(&mut self, rows: f32) {
        let from = self.ui.find("layer grip").expect("no grip");
        let (min, max) = self.target("layer row");
        let to = from + Vec2::new(0.0, rows * (max.y - min.y + 8.0 * self.scale));
        self.touch(Phase::Down, from, 1000);
        for i in 1..=4 {
            self.touch(Phase::Move, from.lerp(to, i as f32 / 4.0), 1000 + i * 16);
        }
        self.touch(Phase::Up, to, 1100);
        let ops = self.app.take_ops();
        self.apply(ops);
    }

    fn paint(&mut self, id: LayerId, color: [u8; 4], inside: impl Fn(Vec2) -> bool) {
        let (gpu, canvas) = (&self.renderer.gpu, &mut self.renderer.canvas);
        for coord in canvas.size().tiles() {
            let [left, top] = coord.origin();
            let pixel = |at: u32| {
                let at = Vec2::new((left + at % 256) as f32, (top + at / 256) as f32);
                if inside(at) { color } else { [0; 4] }
            };
            let pixels: Vec<u8> = (0..256 * 256).flat_map(pixel).collect();
            canvas
                .write_tile(gpu, TileId { layer: id, coord }, &pixels)
                .unwrap();
        }
    }

    /// A sky and a figure in folders, one in another, with masks and all kinds of settings.
    /// The layer with the mask, which is active, is the third row from the top.
    fn fill(&mut self) {
        let canvas = &mut self.renderer.canvas;
        let folder = LayerKind::Folder {
            open: true,
            through: true,
        };
        let layer = |id, name: &str, parent: Option<u32>, kind| Layer {
            parent: parent.map(LayerId),
            kind,
            ..Layer::new(LayerId(id), name)
        };
        let paint = LayerKind::Paint;
        let mut layers = vec![
            layer(1, "Paper", None, paint),
            layer(2, "Clouds", Some(3), paint),
            layer(3, "Sky", None, folder),
            layer(4, "Skin", Some(9), paint),
            layer(5, "Shadows on the skin", Some(9), paint),
            layer(6, "Curls", Some(8), paint),
            layer(7, "Light in the hair", Some(8), paint),
            layer(8, "Hair", Some(9), folder),
            layer(9, "Figure", None, folder),
        ];
        layers[2].kind = LayerKind::Folder {
            open: false,
            through: false,
        };
        layers[2].blend = BlendMode::Multiply;
        layers[4].clip = true;
        layers[4].opacity = 0.6;
        for (index, id, on) in [(2, 20, true), (4, 21, false), (6, 22, true)] {
            layers[index].mask = Some(Mask {
                id: LayerId(id),
                on,
            });
        }
        let background = canvas.layers().background;
        let stack = LayerStack::from_parts(background, layers, LayerId(7)).unwrap();
        canvas.load_layers(stack);
        let disc = |x: f32, y: f32, r: f32| move |at: Vec2| at.distance(Vec2::new(x, y)) < r;
        self.paint(LayerId(1), [250, 236, 210, 255], |_| true);
        self.paint(LayerId(2), [120, 170, 230, 255], |at| at.y < 350.0);
        self.paint(LayerId(20), [0, 0, 0, 255], |at| at.x > 700.0);
        self.paint(LayerId(4), [240, 190, 160, 255], disc(500.0, 400.0, 200.0));
        self.paint(LayerId(5), [170, 90, 90, 255], disc(600.0, 480.0, 160.0));
        self.paint(LayerId(21), [0, 0, 0, 255], |at| at.y > 500.0);
        self.paint(LayerId(6), [110, 60, 40, 255], disc(480.0, 220.0, 150.0));
        self.paint(LayerId(7), [230, 170, 90, 255], disc(430.0, 180.0, 90.0));
        self.paint(LayerId(22), [0, 0, 0, 255], |at| at.x < 420.0);
    }
}

const SHAPE: CanvasSize = CanvasSize {
    width: 1000,
    height: 700,
};

/// Upright, where all of the layers are in view.
fn tablet() -> Screen {
    let mut s = Screen::new(Interface::Tablet, (800, 1400), 1.0, SHAPE);
    s.fill();
    s.tap("layers");
    s
}

#[test]
fn folders_and_masks_fit_everywhere() {
    let tablet = Interface::Tablet;
    for (interface, size, scale, hand, name) in [
        (
            tablet,
            (1280, 800),
            1.0,
            Hand::Right,
            "layer-folders-tablet",
        ),
        (tablet, (1280, 800), 1.0, Hand::Left, "layer-folders-left"),
        (
            tablet,
            (800, 1280),
            1.5,
            Hand::Right,
            "layer-folders-upright",
        ),
        (tablet, (1000, 480), 2.0, Hand::Right, "layer-folders-low"),
        (
            Interface::Desktop,
            (1280, 800),
            1.0,
            Hand::Right,
            "layer-folders-desktop",
        ),
        (
            Interface::Desktop,
            (900, 600),
            1.5,
            Hand::Right,
            "layer-folders-desktop-low",
        ),
    ] {
        let mut s = Screen::new(interface, size, scale, SHAPE);
        s.ui.set_tablet_settings(TabletSettings {
            hand: Some(hand),
            ..Default::default()
        });
        s.fill();
        s.ui.invalidate();
        s.settle();
        s.tap("layers");
        s.shot(name);
        // On low screens the list has to be scrolled first, but there is a button.
        let low = size.1 < 700;
        s.tap_and_apply(if low { "mask" } else { "layer mask" });
        assert_eq!(s.stack().surface(), Surface::Mask);
        s.shot(&format!("{name}-mask"));
        s.app.has_selection = true;
        s.app.set_mode(ToolMode::Lasso);
        s.ui.invalidate();
        s.settle();
        s.shot(&format!("{name}-mask-select"));
        if interface == tablet {
            for (target, min, max) in s.ui.targets() {
                let size = max - min;
                assert!(size.min_element() >= 47.5, "{name}: {target} is {size}");
            }
        }
        for part in ["mask hide", "mask show", "mask done"] {
            assert!(s.ui.find(part).is_some(), "{name}: no {part}");
        }
        // Nothing is wider than the screen.
        for (target, min, max) in s.ui.targets() {
            assert!(
                min.x >= 0.0 && max.x <= size.0 as f32,
                "{name}: {target} is cut off"
            );
        }
        if low {
            s.tap_and_apply("mask");
            assert_eq!(s.stack().surface(), Surface::Paint);
            continue;
        }
        assert_eq!(s.tap("layer mask"), [], "{name}: it is chosen already");
        s.tap_and_apply("layer picture");
        assert_eq!(s.stack().surface(), Surface::Paint);
        assert_eq!(s.tap("layer picture"), [], "{name}: as well");
    }
}

#[test]
fn folders_open_and_close() {
    let mut s = tablet();
    let folder = LayerId(9);
    s.apply(vec![CanvasOp::Layer(LayerOp::Select(folder))]);
    assert!(
        s.ui.find("layer picture").is_none(),
        "folders have no paint"
    );
    s.shot("layer-folders-chosen");
    s.tap_and_apply("folder arrow");
    assert!(!s.stack().active().is_open());
    assert_eq!(s.stack().rows().len(), 3);
    s.shot("layer-folders-closed");
    // What is added goes inside, and can be seen.
    s.tap_and_apply("add layer");
    assert_eq!(s.stack().active().parent, Some(folder));
    assert_eq!(s.stack().rows().len(), 9);
    // A new folder has a place of its own for the next layer.
    s.tap_and_apply("folder");
    let new = s.active();
    assert!(s.stack().active().is_folder());
    s.tap_and_apply("add layer");
    assert_eq!(s.stack().active().parent, Some(new));
    // Out of it, and out of the one around it.
    s.tap_and_apply("up");
    assert_eq!(s.stack().active().parent, Some(folder));
    s.tap_and_apply("up");
    assert_eq!(s.stack().active().parent, None);
    assert_eq!(s.tap("up"), [], "it is at the top");
}

#[test]
fn a_mask_is_added_chosen_and_switched_off() {
    let mut s = tablet();
    s.apply(vec![CanvasOp::Layer(LayerOp::Select(LayerId(6)))]);
    assert!(s.ui.find("layer mask").is_none());
    for part in ["mask on", "invert mask", "apply mask", "remove mask"] {
        assert!(s.ui.find(part).is_none(), "{part} without a mask");
    }
    let color = s.app.color();
    s.tap_and_apply("mask");
    assert_eq!(s.stack().surface(), Surface::Mask);
    s.tap("mask show");
    assert_eq!(s.app.color(), [1.0; 3]);
    s.tap("mask hide");
    assert_eq!(s.app.color(), [0.0; 3]);
    let layer = |op| vec![CanvasOp::Layer(op)];
    assert_eq!(s.tap("invert mask"), layer(LayerOp::InvertMask));
    assert_eq!(s.tap("apply mask"), layer(LayerOp::ApplyMask));
    assert_eq!(s.tap("remove mask"), layer(LayerOp::RemoveMask));
    s.tap_and_apply("mask on");
    assert!(!s.stack().active().mask.unwrap().on);
    assert!(s.app.mask_is_off);
    s.app.has_selection = true;
    for op in [SelectionOp::Fill, SelectionOp::Erase] {
        s.app.selection(op);
        assert_eq!(s.app.take_notice(), Some("This mask is switched off"));
        assert_eq!(s.app.take_ops(), []);
    }
    s.app.has_selection = false;
    s.shot("layer-folders-mask-off");
    s.tap_and_apply("mask done");
    assert_eq!(s.stack().surface(), Surface::Paint);
    assert_eq!(s.app.color(), color, "the old one is back");
    assert!(s.ui.find("mask done").is_none());
}

#[test]
fn layers_are_dragged_into_folders_and_out() {
    // From the top: Figure 9, Hair 8, Light 7, Curls 6, Shadows 5, Skin 4, Sky 3, Paper 1.
    let mut s = tablet();
    let start = s.places();
    assert_eq!(s.active(), LayerId(7));
    // Below the shadows, still in the folder of the figure.
    s.drag(2.3);
    let parent = |s: &Screen| s.stack().active().parent.map(|p| p.0);
    assert_eq!(parent(&s), Some(9));
    let order: Vec<_> = s.places().iter().map(|p| p.0).collect();
    assert_eq!(order, [1, 2, 3, 4, 7, 5, 6, 8, 9]);
    // Onto the closed folder of the sky, which opens.
    s.drag(2.0);
    assert_eq!(parent(&s), Some(3));
    assert!(s.stack().get(LayerId(3)).unwrap().is_open());
    let order: Vec<_> = s.places().iter().map(|p| p.0).collect();
    assert_eq!(order, [1, 2, 7, 3, 4, 5, 6, 8, 9]);

    // Right where it is, nothing happens.
    let grip = s.ui.find("layer grip").unwrap();
    s.touch(Phase::Down, grip, 3000);
    s.touch(Phase::Move, grip + Vec2::new(0.0, 20.0), 3016);
    s.touch(Phase::Up, grip + Vec2::new(0.0, 4.0), 3040);
    assert_eq!(s.app.take_ops(), []);

    // A folder never goes into itself, and takes everything along.
    s.apply(vec![CanvasOp::Layer(LayerOp::Select(LayerId(9)))]);
    let grip = s.ui.find("layer grip").unwrap();
    s.touch(Phase::Down, grip, 4000);
    s.touch(Phase::Move, grip + Vec2::new(0.0, 100.0), 4016);
    s.touch(Phase::Up, grip + Vec2::new(0.0, 100.0), 4040);
    assert_eq!(s.app.take_ops(), []);
    for _ in 0..8 {
        if s.renderer.canvas.undo(&s.renderer.gpu) && s.places() == start {
            break;
        }
    }
    assert_eq!(s.places(), start);
}

#[test]
fn dragging_can_be_given_up_and_shows_where_it_goes() {
    let mut s = tablet();
    let before = s.places();
    let grip = s.ui.find("layer grip").unwrap();
    s.touch(Phase::Down, grip, 1000);
    for i in 1..=5 {
        s.touch(
            Phase::Move,
            grip + Vec2::new(0.0, 16.0 * i as f32),
            1000 + 16 * i,
        );
    }
    s.shot("layer-folders-drag-between");
    s.touch(Phase::Move, grip - Vec2::new(0.0, 128.0), 1200);
    s.shot("layer-folders-drag-into");
    s.ui.release_pointers();
    s.settle();
    assert_eq!(s.app.take_ops(), []);
    assert_eq!(s.places(), before);
    // Nor does it go anywhere, or look as if it did, if another layer is chosen meanwhile.
    let choose = |s: &mut Screen, id| s.apply(vec![CanvasOp::Layer(LayerOp::Select(LayerId(id)))]);
    choose(&mut s, 1);
    let usual = s.shot("layer-folders-drag-lost");
    choose(&mut s, 7);
    let grip = s.ui.find("layer grip").unwrap();
    s.touch(Phase::Down, grip, 2000);
    s.touch(Phase::Move, grip + Vec2::new(0.0, 100.0), 2016);
    choose(&mut s, 1);
    s.touch(Phase::Up, grip + Vec2::new(0.0, 100.0), 2032);
    assert_eq!(s.app.take_ops(), []);
    assert!(s.shot("layer-folders-drag-lost") == usual);
    choose(&mut s, 7);
    assert_eq!(s.places(), before);
    // The next one works.
    s.drag(1.3);
    assert_ne!(s.places(), before);
}

#[test]
fn dragging_scrolls_a_long_list() {
    for interface in [Interface::Tablet, Interface::Desktop] {
        let mut s = Screen::new(interface, (1280, 800), 1.0, SHAPE);
        for _ in 0..40 {
            s.renderer.canvas.add_layer(&s.renderer.gpu).unwrap();
        }
        s.tap("layers");
        let top = s.active();
        let grip = s.ui.find("layer grip").unwrap();
        s.touch(Phase::Down, grip, 1000);
        s.touch(Phase::Move, grip + Vec2::new(0.0, 30.0), 1016);
        // Below the list, which goes on moving without the finger.
        let sample = InputSample {
            pointer_id: 1,
            tool: Tool::Finger,
            phase: Phase::Move,
            button: PointerButton::Primary,
            pos: grip + Vec2::new(0.0, 330.0),
            pressure: 1.0,
            tilt: 0.0,
            azimuth: 0.0,
            timestamp: Duration::from_millis(1032),
        };
        assert!(s.ui.pointer(&sample, false));
        let mut steps = 0;
        while s.step() {
            std::thread::sleep(Duration::from_millis(10));
            steps += 1;
            assert!(steps < 3000, "it never comes to rest");
        }
        assert!(steps > 50, "{steps}");
        s.shot(&format!("layer-folders-scrolled-{interface:?}"));
        s.touch(Phase::Up, sample.pos, 9000);
        let ops = s.app.take_ops();
        let moves = [CanvasOp::Layer(LayerOp::Move(
            top,
            Spot {
                parent: None,
                at: 0,
            },
        ))];
        assert_eq!(ops, moves);
    }
}

/// The bar is at its highest with all of this, and nothing may cover anything else.
#[test]
fn everything_at_once_fits_everywhere() {
    let (tablet, desktop) = (Interface::Tablet, Interface::Desktop);
    for (interface, size, name) in [
        (tablet, (1280, 800), "wide"),
        (tablet, (800, 1280), "upright"),
        (tablet, (1000, 480), "low"),
        (tablet, (480, 900), "narrow"),
        (desktop, (1280, 800), "desktop"),
        (desktop, (900, 600), "desktop-low"),
    ] {
        for hand in [Hand::Right, Hand::Left] {
            let context = format!("{name} {hand:?}");
            let mut s = Screen::new(interface, size, 1.0, SHAPE);
            s.ui.set_tablet_settings(TabletSettings {
                hand: Some(hand),
                ..Default::default()
            });
            s.fill();
            let id = s.active();
            s.apply(vec![CanvasOp::Layer(LayerOp::SelectMask(id))]);
            assert_eq!(s.stack().surface(), Surface::Mask);
            s.app.has_selection = true;
            s.app.set_guide(GuideKind::Perspective);
            s.ui.show_reference(4, 3, &[90; 48]);
            for mode in [
                ToolMode::Lasso,
                ToolMode::Wand,
                ToolMode::Liquify,
                ToolMode::Smudge,
                ToolMode::Fill,
                ToolMode::LassoFill,
                ToolMode::Paint,
            ] {
                s.app.set_mode(mode);
                s.ui.notify("Out of graphics memory. Merge or delete layers to go on");
                s.ui.invalidate();
                s.settle();
                let targets = s.ui.targets();
                if hand == Hand::Right {
                    let with = s.shot(&format!("everything-{name}-{mode:?}"));
                    s.ui.clear_notice();
                    s.ui.invalidate();
                    s.settle();
                    let without = s.shot("everything-quiet");
                    // Apart from its shadow, the message is not on top of the bar.
                    let corners = |n: &str| targets.iter().find(|(name, ..)| name == n).unwrap();
                    let (min, max) = (corners("mask hide").1, corners("mask done").2);
                    let covered = (min.y as u32 + 1..max.y as u32).any(|y| {
                        (min.x as u32 + 1..max.x as u32 - 1).any(|x| {
                            let i = ((y * size.0 + x) * 4 + 1) as usize;
                            with[i].abs_diff(without[i]) > 40
                        })
                    });
                    assert!(!covered, "{context} {mode:?}: the message is on the bar");
                }
                let whole = Vec2::new(size.0 as f32, size.1 as f32);
                for (i, (a, min, max)) in targets.iter().enumerate() {
                    let inside = min.min_element() >= 0.0 && max.cmple(whole).all();
                    assert!(inside, "{context} {mode:?}: {a} is cut off, {min} {max}");
                    for (b, lo, hi) in &targets[..i] {
                        // Those are inside of the others. What can be touched of a slider is
                        // a little higher than it looks. And phones have no room for all.
                        let around = |n: &str| n.contains("reference");
                        let over = max.min(*hi) - min.max(*lo);
                        assert!(
                            around(a) || around(b) || over.min_element() < 8.0 || name == "narrow",
                            "{context} {mode:?}: {a} covers {b}"
                        );
                    }
                }
                for part in ["mask done", "deselect"] {
                    assert!(s.ui.find(part).is_some(), "{context} {mode:?}: no {part}");
                }
            }
        }
    }
}
