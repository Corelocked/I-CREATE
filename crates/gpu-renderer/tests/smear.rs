//! Smudging, blurring, and the papers and mirrored tips of brushes.

use brush_engine::{Brush, Dab, Paint, Sheet, Smear, SmearKind, Stroke, StrokePoint, TipImage};
use core_engine::{CanvasSize, Selection, TileId};
use glam::{Vec2, vec2};
use gpu_renderer::{GpuContext, Renderer, TileBudget, wgpu};
use std::sync::Arc;

const SIZE: CanvasSize = CanvasSize {
    width: 600,
    height: 300,
};

fn renderer() -> Renderer {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let gpu = GpuContext::new(instance, None).expect("these tests need a GPU adapter");
    let budget = TileBudget {
        gpu_tiles: 64,
        undo_gpu_tiles: 16,
        undo_ram_bytes: 64 << 20,
    };
    let mut r = Renderer::new(gpu, SIZE, budget);
    r.canvas
        .edit_layers(&r.gpu, |layers| layers.background.visible = false);
    r.canvas.commit_edit();
    r
}

fn flat(r: &mut Renderer) -> Vec<u8> {
    r.canvas.flat_pixels(&r.gpu).unwrap()
}

fn at(pixels: &[u8], x: usize, y: usize) -> [u8; 4] {
    let i = (y * SIZE.width as usize + x) * 4;
    pixels[i..i + 4].try_into().unwrap()
}

/// Red up to `x`, blue from there on, with tiles from `empty` on left out.
fn halves(r: &mut Renderer, edge: u32, empty: u32) {
    let layer = r.canvas.layers().active().id;
    for coord in SIZE.tiles().filter(|c| c.x < empty) {
        let pixels: Vec<u8> = (0..256 * 256u32)
            .flat_map(|i| {
                if i % 256 + coord.x * 256 < edge {
                    [255, 0, 0, 255]
                } else {
                    [0, 0, 255, 255]
                }
            })
            .collect();
        let id = TileId { layer, coord };
        r.canvas.write_tile(&r.gpu, id, &pixels).unwrap();
    }
}

fn dabs(brush: Brush, from: Vec2, to: Vec2) -> Vec<Dab> {
    let mut stroke = Stroke::new(brush, 1);
    let mut dabs = Vec::new();
    for i in 0..=20 {
        let point = StrokePoint {
            pos: from.lerp(to, i as f32 / 20.0),
            pressure: 1.0,
            tilt: 0.0,
            azimuth: 0.0,
            time: i as f64 * 0.01,
            speed: 0.0,
        };
        stroke.push(point, &mut dabs);
    }
    stroke.finish(&mut dabs);
    dabs
}

fn smear(r: &mut Renderer, kind: SmearKind, strength: f32, dabs: &[Dab]) {
    let smear = Smear {
        kind,
        strength,
        tip: None,
        grain: None,
    };
    r.canvas.begin_smear(&r.gpu, smear);
    // In pieces, as from a pen.
    for part in dabs.chunks(7) {
        r.canvas.add_dabs(part);
        r.canvas.flush_stroke(&r.gpu);
    }
}

fn finger(size: f32) -> Brush {
    Brush {
        size,
        ..Brush::smudge().for_smearing()
    }
}

#[test]
fn smudging_drags_paint_along() {
    let mut r = renderer();
    halves(&mut r, 256, 9);
    let before = flat(&mut r);
    let path = dabs(finger(60.0), vec2(200.0, 150.0), vec2(400.0, 150.0));
    smear(&mut r, SmearKind::Smudge, 1.0, &path);
    r.canvas.end_stroke(&r.gpu);
    let after = flat(&mut r);
    // All the way with full strength, and nothing next to the path.
    let [red, _, blue, alpha] = at(&after, 380, 150);
    assert!(red > 200 && blue < 55 && alpha == 255, "{red} {blue}");
    assert_eq!(at(&after, 380, 200), at(&before, 380, 200));
    assert_eq!(at(&after, 440, 150), at(&before, 440, 150));
    assert!(r.canvas.undo(&r.gpu));
    assert_eq!(flat(&mut r), before);

    // It wears off sooner when weaker.
    smear(&mut r, SmearKind::Smudge, 0.5, &path);
    r.canvas.end_stroke(&r.gpu);
    let weak = flat(&mut r);
    let reds: Vec<_> = (240..400)
        .step_by(8)
        .map(|x| at(&weak, x, 150)[0])
        .collect();
    assert!(reds[3] > 60 && reds[17] < 10, "{reds:?}");
    r.canvas.undo(&r.gpu);
    smear(&mut r, SmearKind::Smudge, 1.0, &path);
    r.canvas.cancel_stroke();
    assert_eq!(flat(&mut r), before);
}

#[test]
fn blurring_softens_edges_only() {
    let mut r = renderer();
    // The edge is where two tiles meet.
    halves(&mut r, 256, 9);
    let before = flat(&mut r);
    let path = dabs(finger(100.0), vec2(256.0, 80.0), vec2(256.0, 280.0));
    smear(&mut r, SmearKind::Blur, 0.9, &path);
    r.canvas.end_stroke(&r.gpu);
    let after = flat(&mut r);
    let row: Vec<_> = (225..288).map(|x| at(&after, x, 200)[0] as i32).collect();
    assert!(row.windows(2).all(|w| w[1] <= w[0] + 1), "{row:?}");
    // No jump anywhere, and the same on both sides.
    assert!(row.windows(2).all(|w| w[0] - w[1] < 50), "{row:?}");
    assert!((90..165).contains(&row[31]), "{row:?}");
    assert!((0..63).all(|x| at(&after, 225 + x, 200)[3] == 255));
    assert_eq!(at(&after, 120, 200), at(&before, 120, 200));
}

#[test]
fn smearing_keeps_to_the_selection_and_locked_paint() {
    let mut r = renderer();
    // Nothing in the last column of tiles.
    halves(&mut r, 256, 2);
    let before = flat(&mut r);
    let selection = Selection::rectangle(SIZE, vec2(300.0, 0.0), vec2(600.0, 300.0));
    r.canvas.select(&r.gpu, selection);
    let path = dabs(finger(60.0), vec2(200.0, 150.0), vec2(580.0, 150.0));
    smear(&mut r, SmearKind::Smudge, 1.0, &path);
    r.canvas.end_stroke(&r.gpu);
    let after = flat(&mut r);
    assert_eq!(at(&after, 299, 150), at(&before, 299, 150));
    assert!(at(&after, 540, 150)[3] > 200);
    // The one at the bottom right got nothing and stays without a tile.
    let layer = r.canvas.layers().active().id;
    assert_eq!(r.canvas.tile_count(), 5);
    r.canvas.undo(&r.gpu);
    r.canvas.select(&r.gpu, None);

    r.canvas.edit_layers(&r.gpu, |layers| {
        layers.get_mut(layer).unwrap().lock_alpha = true;
    });
    let alphas = |p: &[u8]| p.iter().skip(3).step_by(4).copied().collect::<Vec<_>>();
    smear(&mut r, SmearKind::Smudge, 1.0, &path);
    r.canvas.end_stroke(&r.gpu);
    let after = flat(&mut r);
    assert!(alphas(&after) == alphas(&before) && after != before);
}

#[test]
fn smearing_nothing_changes_nothing() {
    let mut r = renderer();
    let path = dabs(finger(60.0), vec2(-50.0, 150.0), vec2(700.0, 150.0));
    let revision = r.canvas.revision();
    for kind in [SmearKind::Smudge, SmearKind::Blur] {
        smear(&mut r, kind, 1.0, &path);
        r.canvas.end_stroke(&r.gpu);
    }
    assert_eq!((r.canvas.tile_count(), r.canvas.revision()), (0, revision));
    // The edge of the canvas is not a source of emptiness.
    halves(&mut r, 256, 9);
    let huge = dabs(finger(1000.0), vec2(-50.0, 150.0), vec2(700.0, 150.0));
    smear(&mut r, SmearKind::Smudge, 1.0, &huge);
    smear(&mut r, SmearKind::Blur, 1.0, &huge);
    r.canvas.end_stroke(&r.gpu);
    let pixels = flat(&mut r);
    assert!(pixels.iter().skip(3).step_by(4).all(|&a| a == 255));
    assert!(at(&pixels, 590, 150)[0] > 200);
}

fn paint(tip: Option<Arc<TipImage>>, grain: Option<Arc<TipImage>>) -> Paint {
    Paint {
        color: [0.0; 3],
        opacity: 1.0,
        erase: false,
        tip,
        grain,
        sheet: None,
        effects: Default::default(),
    }
}

#[test]
fn a_sheet_of_paper_is_not_filled_by_many_dabs() {
    let gray = vec![128; 64 * 64];
    let paper = Arc::new(TipImage::tile(64, 64, &gray).unwrap());
    let dab = Dab {
        pos: vec2(300.0, 150.0),
        radii: Vec2::splat(100.0),
        hardness: 1.0,
        flow: 1.0,
        grain: 1.0,
        grain_scale: 100.0,
        ..Dab::default()
    };
    let alpha = |strength: Option<f32>| {
        let mut r = renderer();
        let sheet = strength.map(|strength| Sheet {
            strength,
            scale: 100.0,
        });
        let paint = Paint {
            sheet,
            ..paint(None, Some(paper.clone()))
        };
        r.canvas.begin_stroke(&r.gpu, paint);
        r.canvas.add_dabs(&[dab; 12]);
        r.canvas.end_stroke(&r.gpu);
        at(&flat(&mut r), 250, 150)[3] as i32
    };
    assert!(alpha(None) > 250);
    assert!((alpha(Some(1.0)) - 128).abs() <= 1);
    assert!((alpha(Some(0.5)) - 192).abs() <= 1);
}

#[test]
fn papers_repeat_across_tiles_and_can_move_along() {
    // The left half takes paint.
    let half: Vec<u8> = (0..64 * 64)
        .map(|i| if i % 64 < 32 { 255 } else { 0 })
        .collect();
    let paper = Some(Arc::new(TipImage::tile(64, 64, &half).unwrap()));
    let dab = Dab {
        pos: vec2(300.0, 150.0),
        radii: Vec2::splat(140.0),
        hardness: 1.0,
        flow: 1.0,
        grain: 1.0,
        grain_scale: 100.0,
        ..Dab::default()
    };
    let covered = |dab: Dab, x: usize| {
        let mut r = renderer();
        r.canvas.begin_stroke(&r.gpu, paint(None, paper.clone()));
        r.canvas.add_dabs(&[dab]);
        r.canvas.end_stroke(&r.gpu);
        at(&flat(&mut r), x, 150)[3] > 127
    };
    let mut sheet = renderer();
    let paint = Paint {
        sheet: Some(Sheet {
            strength: 1.0,
            scale: 100.0,
        }),
        ..paint(None, paper.clone())
    };
    sheet.canvas.begin_stroke(&sheet.gpu, paint);
    sheet.canvas.add_dabs(&[dab]);
    sheet.canvas.end_stroke(&sheet.gpu);
    let sheet = flat(&mut sheet);
    for x in [210, 225, 240, 260, 275, 290, 310, 340, 360, 390] {
        assert_eq!(covered(dab, x), x % 100 < 50, "{x}");
        assert_eq!(at(&sheet, x, 150)[3] > 127, x % 100 < 50, "{x}");
    }
    let moving = Dab {
        grain_from: dab.pos + vec2(20.0, 0.0),
        ..dab
    };
    for x in [240, 260, 275, 310, 330, 360, 390] {
        assert_eq!(covered(moving, x), (x - 20) % 100 < 50, "{x}");
    }
}

#[test]
fn tips_can_be_mirrored() {
    // Only the top left quarter.
    let quarter: Vec<u8> = (0..64 * 64)
        .map(|i| if i % 64 < 32 && i / 64 < 32 { 255 } else { 0 })
        .collect();
    let tip = Some(Arc::new(TipImage::new(64, 64, &quarter).unwrap()));
    for flip in [[false, false], [true, false], [false, true], [true, true]] {
        let mut r = renderer();
        r.canvas.begin_stroke(&r.gpu, paint(tip.clone(), None));
        r.canvas.add_dabs(&[Dab {
            pos: vec2(256.0, 150.0),
            radii: Vec2::splat(60.0),
            flow: 1.0,
            grain_scale: 256.0,
            image: true,
            flip,
            ..Dab::default()
        }]);
        r.canvas.end_stroke(&r.gpu);
        let pixels = flat(&mut r);
        for (right, below) in [(false, false), (true, false), (false, true), (true, true)] {
            let x = if right { 286 } else { 226 };
            let y = if below { 180 } else { 120 };
            let painted = at(&pixels, x, y)[3] > 127;
            assert_eq!(painted, [right, below] == flip, "{flip:?}");
        }
    }
}
