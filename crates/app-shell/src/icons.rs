use egui::{Color32, Painter, Pos2, Rect, Shape, Stroke, vec2};
use std::f32::consts::{FRAC_PI_2, PI};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Menu,
    Undo,
    Redo,
    Brush,
    Eraser,
    Picker,
    Layers,
    Shown,
    Hidden,
    Add,
    Duplicate,
    Merge,
    Clear,
    Delete,
    Up,
    Down,
    Right,
    Mask,
    Picture,
    Grip,
    Grid,
    List,
    Star,
    Folder,
    More,
    Pin,
    Close,
    Minus,
    Tools,
    Lasso,
    Box,
    Wand,
    Fill,
    Move,
    Line,
    Rectangle,
    Ellipse,
    Smudge,
    Liquify,
    LassoFill,
    /// Darker to the right.
    Gradient,
    RoundGradient,
    MirroredGradient,
    AroundGradient,
    /// A star that is on.
    FullStar,
    /// Around, clockwise.
    TwirlRight,
    TwirlLeft,
    Grow,
    Shrink,
    PutBack,
    Play,
    Blur,
    /// Sliders.
    Adjust,
    BlackWhite,
    /// Left to right.
    Flip,
    UpsideDown,
    Turn,
    Done,
    Invert,
    Cut,
    Deselect,
    Crop,
    Swap,
    /// A square in perspective.
    Distort,
    /// Bent cloth.
    Warp,
    Text,
    AlignLeft,
    AlignMiddle,
    AlignRight,
}

/// Draw an icon into the middle of `rect`. The shapes are laid out on a 20 by 20 grid.
pub fn paint(painter: &Painter, rect: Rect, icon: Icon, color: Color32) {
    let scale = rect.width().min(rect.height()) / 20.0;
    let origin = rect.center() - vec2(10.0, 10.0) * scale;
    let at = |x: f32, y: f32| origin + vec2(x, y) * scale;
    let stroke = Stroke::new(1.7 * scale, color);
    let line = |points: &[(f32, f32)]| {
        let points = points.iter().map(|&(x, y)| at(x, y)).collect();
        painter.add(Shape::line(points, stroke));
    };
    let closed = |points: &[(f32, f32)]| {
        let points: Vec<Pos2> = points.iter().map(|&(x, y)| at(x, y)).collect();
        painter.add(Shape::closed_line(points, stroke));
    };
    let solid = |points: &[(f32, f32)]| {
        let points: Vec<Pos2> = points.iter().map(|&(x, y)| at(x, y)).collect();
        painter.add(Shape::convex_polygon(points, color, Stroke::NONE));
    };
    // Part of an ellipse, clockwise on screen.
    let arc = |x: f32, y: f32, rx: f32, ry: f32, from: f32, to: f32| {
        let points: Vec<_> = (0..=16)
            .map(|i| {
                let angle = from + (to - from) * i as f32 / 16.0;
                (x + rx * angle.cos(), y + ry * angle.sin())
            })
            .collect();
        line(&points);
    };
    match icon {
        Icon::Menu => {
            for y in [5.0, 10.0, 15.0] {
                line(&[(3.5, y), (16.5, y)]);
            }
        }
        Icon::Grid => {
            for (x, y) in [(4.0, 4.0), (12.0, 4.0), (4.0, 12.0), (12.0, 12.0)] {
                let (x, y) = (x - 0.5, y - 0.5);
                let (right, bottom) = (x + 5.0, y + 5.0);
                closed(&[(x, y), (right, y), (right, bottom), (x, bottom)]);
            }
        }
        Icon::List => {
            for y in [4.5, 10.0, 15.5] {
                painter.circle_filled(at(4.0, y), 1.4 * scale, color);
                line(&[(8.0, y), (17.0, y)]);
            }
        }
        Icon::Star | Icon::FullStar => {
            let points = (0..10).map(|i| {
                let angle = PI * (i as f32 / 5.0 - 0.5);
                let radius = if i % 2 == 0 { 8.0 } else { 3.6 };
                (10.0 + radius * angle.cos(), 10.5 + radius * angle.sin())
            });
            let points: Vec<_> = points.collect();
            closed(&points);
            if icon == Icon::FullStar {
                // Each tip, and what is between them, as only convex shapes can be filled.
                let inner: Vec<_> = points.iter().skip(1).step_by(2).copied().collect();
                solid(&inner);
                for i in 0..5 {
                    solid(&[points[2 * i], points[2 * i + 1], points[(2 * i + 9) % 10]]);
                }
            }
        }
        Icon::Gradient | Icon::MirroredGradient => {
            closed(&[(2.5, 3.5), (17.5, 3.5), (17.5, 16.5), (2.5, 16.5)]);
            for i in 0..12 {
                let x = 3.5 + i as f32 * 13.0 / 12.0;
                let part = (i as f32 + 0.5) / 12.0;
                let part = if icon == Icon::Gradient {
                    part
                } else {
                    (2.0 * part - 1.0).abs()
                };
                let bar = Rect::from_min_max(at(x, 4.0), at(x + 13.0 / 12.0, 16.0));
                painter.rect_filled(bar, 0.0, color.gamma_multiply(1.0 - part));
            }
        }
        Icon::RoundGradient => {
            for i in 0..8 {
                let radius = (8 - i) as f32 * scale;
                painter.circle_filled(at(10.0, 10.0), radius, color.gamma_multiply(0.22));
            }
        }
        Icon::AroundGradient => {
            let point = |angle: f32| (10.0 + 7.5 * angle.cos(), 10.0 + 7.5 * angle.sin());
            for i in 0..16 {
                let [from, to] = [i, i + 1].map(|i| i as f32 / 16.0 * PI * 2.0 - FRAC_PI_2);
                let points = [(10.0, 10.0), point(from), point(to)].map(|(x, y)| at(x, y));
                let fill = color.gamma_multiply((i as f32 + 0.5) / 16.0);
                painter.add(Shape::convex_polygon(points.to_vec(), fill, Stroke::NONE));
            }
            arc(10.0, 10.0, 7.5, 7.5, 0.0, PI * 2.0);
        }
        Icon::Folder => {
            closed(&[
                (2.5, 4.5),
                (8.0, 4.5),
                (10.0, 7.0),
                (17.5, 7.0),
                (17.5, 16.0),
                (2.5, 16.0),
            ]);
        }
        Icon::More => {
            for x in [4.0, 10.0, 16.0] {
                painter.circle_filled(at(x, 10.0), 1.7 * scale, color);
            }
        }
        Icon::Undo => {
            line(&[(7.0, 3.5), (3.0, 7.5), (7.0, 11.5)]);
            line(&[(3.0, 7.5), (12.0, 7.5)]);
            arc(12.0, 12.0, 4.5, 4.5, -FRAC_PI_2, FRAC_PI_2);
            line(&[(12.0, 16.5), (7.0, 16.5)]);
        }
        Icon::Redo => {
            line(&[(13.0, 3.5), (17.0, 7.5), (13.0, 11.5)]);
            line(&[(17.0, 7.5), (8.0, 7.5)]);
            arc(8.0, 12.0, 4.5, 4.5, FRAC_PI_2, FRAC_PI_2 * 3.0);
            line(&[(8.0, 16.5), (13.0, 16.5)]);
        }
        Icon::Brush => {
            closed(&[(8.0, 10.0), (15.5, 2.5), (17.5, 4.5), (10.0, 12.0)]);
            solid(&[
                (7.0, 11.0),
                (9.0, 13.0),
                (7.5, 16.0),
                (2.5, 17.5),
                (4.0, 12.5),
            ]);
        }
        Icon::Eraser => {
            closed(&[
                (2.5, 12.0),
                (11.0, 3.5),
                (17.0, 9.5),
                (9.5, 17.0),
                (7.0, 17.0),
            ]);
            line(&[(6.5, 8.0), (12.5, 14.0)]);
            line(&[(9.5, 17.0), (17.0, 17.0)]);
        }
        Icon::Picker => {
            closed(&[
                (10.5, 6.5),
                (13.5, 9.5),
                (6.5, 16.5),
                (3.0, 17.0),
                (3.5, 13.5),
            ]);
            line(&[(9.0, 5.0), (15.0, 11.0)]);
            solid(&[(11.5, 6.0), (15.0, 2.5), (17.5, 5.0), (14.0, 8.5)]);
        }
        Icon::Layers => {
            closed(&[(10.0, 2.5), (17.5, 6.5), (10.0, 10.5), (2.5, 6.5)]);
            line(&[(2.5, 10.0), (10.0, 14.0), (17.5, 10.0)]);
            line(&[(2.5, 13.5), (10.0, 17.5), (17.5, 13.5)]);
        }
        Icon::Shown => {
            arc(10.0, 13.0, 8.0, 7.0, PI * 1.05, PI * 1.95);
            arc(10.0, 7.0, 8.0, 7.0, PI * 0.05, PI * 0.95);
            painter.circle_filled(at(10.0, 10.0), 2.4 * scale, color);
        }
        Icon::Hidden => {
            arc(10.0, 7.0, 8.0, 6.0, PI * 0.05, PI * 0.95);
            line(&[(10.0, 13.0), (10.0, 16.0)]);
            line(&[(5.0, 11.5), (3.5, 14.0)]);
            line(&[(15.0, 11.5), (16.5, 14.0)]);
        }
        Icon::Add => {
            line(&[(10.0, 3.5), (10.0, 16.5)]);
            line(&[(3.5, 10.0), (16.5, 10.0)]);
        }
        Icon::Duplicate => {
            closed(&[(3.0, 7.0), (13.0, 7.0), (13.0, 17.0), (3.0, 17.0)]);
            line(&[
                (7.0, 7.0),
                (7.0, 3.0),
                (17.0, 3.0),
                (17.0, 13.0),
                (13.0, 13.0),
            ]);
        }
        Icon::Merge => {
            line(&[(10.0, 2.5), (10.0, 12.0)]);
            line(&[(6.0, 8.5), (10.0, 12.5), (14.0, 8.5)]);
            line(&[(3.0, 16.5), (17.0, 16.5)]);
        }
        Icon::Clear => {
            closed(&[(3.0, 3.0), (17.0, 3.0), (17.0, 17.0), (3.0, 17.0)]);
            line(&[(7.0, 7.0), (13.0, 13.0)]);
            line(&[(13.0, 7.0), (7.0, 13.0)]);
        }
        Icon::Delete => {
            line(&[(3.0, 5.5), (17.0, 5.5)]);
            line(&[(7.5, 5.5), (7.5, 3.0), (12.5, 3.0), (12.5, 5.5)]);
            line(&[(5.0, 5.5), (6.0, 17.0), (14.0, 17.0), (15.0, 5.5)]);
        }
        Icon::Up => line(&[(4.5, 12.5), (10.0, 7.0), (15.5, 12.5)]),
        Icon::Down => line(&[(4.5, 7.5), (10.0, 13.0), (15.5, 7.5)]),
        Icon::Right => line(&[(7.5, 4.5), (13.0, 10.0), (7.5, 15.5)]),
        Icon::Mask => {
            closed(&[(2.5, 3.5), (17.5, 3.5), (17.5, 16.5), (2.5, 16.5)]);
            painter.circle_filled(at(10.0, 10.0), 3.9 * scale, color);
        }
        Icon::Picture => {
            closed(&[(2.5, 3.5), (17.5, 3.5), (17.5, 16.5), (2.5, 16.5)]);
            line(&[
                (3.5, 14.5),
                (8.0, 9.0),
                (11.0, 12.5),
                (13.0, 10.5),
                (16.5, 14.5),
            ]);
            painter.circle_filled(at(13.3, 7.0), 1.3 * scale, color);
        }
        Icon::Grip => {
            for y in [6.0, 10.0, 14.0] {
                line(&[(4.0, y), (16.0, y)]);
            }
        }
        Icon::Pin => {
            // Upright pushpin: cap, body, flange, and needle.
            line(&[(7.0, 3.5), (13.0, 3.5)]);
            line(&[(8.0, 3.5), (7.5, 9.5)]);
            line(&[(12.0, 3.5), (12.5, 9.5)]);
            line(&[(5.5, 11.5), (14.5, 11.5)]);
            line(&[(7.5, 9.5), (5.5, 11.5)]);
            line(&[(12.5, 9.5), (14.5, 11.5)]);
            line(&[(10.0, 11.5), (10.0, 17.5)]);
        }
        Icon::Close => {
            line(&[(5.0, 5.0), (15.0, 15.0)]);
            line(&[(15.0, 5.0), (5.0, 15.0)]);
        }
        Icon::Minus => line(&[(3.5, 10.0), (16.5, 10.0)]),
        Icon::Tools => {
            closed(&[(3.0, 3.0), (9.0, 3.0), (9.0, 9.0), (3.0, 9.0)]);
            arc(14.0, 6.0, 3.2, 3.2, 0.0, PI * 2.0);
            closed(&[(6.0, 11.5), (9.2, 17.0), (2.8, 17.0)]);
            line(&[(11.5, 17.0), (17.0, 11.5)]);
        }
        Icon::Lasso => {
            arc(10.0, 7.5, 7.5, 4.8, PI * 0.75, PI * 2.6);
            arc(6.0, 12.2, 1.9, 1.7, 0.0, PI * 2.0);
            line(&[(5.6, 13.8), (6.4, 15.8), (4.8, 17.5)]);
        }
        Icon::Box => dashed_box(&line),
        Icon::Deselect => {
            dashed_box(&line);
            line(&[(7.0, 7.0), (13.0, 13.0)]);
            line(&[(13.0, 7.0), (7.0, 13.0)]);
        }
        Icon::Wand => {
            line(&[(3.0, 17.0), (11.5, 8.5)]);
            line(&[(13.5, 2.5), (13.5, 5.0)]);
            line(&[(17.5, 6.5), (15.0, 6.5)]);
            line(&[(13.5, 10.5), (13.5, 8.0)]);
            line(&[(9.5, 6.5), (12.0, 6.5)]);
        }
        Icon::Fill => {
            closed(&[(8.0, 4.5), (15.0, 11.5), (9.0, 17.0), (2.5, 10.5)]);
            line(&[(5.5, 2.5), (9.5, 6.5)]);
            solid(&[(17.0, 11.5), (18.6, 15.0), (17.0, 16.8), (15.4, 15.0)]);
        }
        Icon::Move => {
            line(&[(10.0, 2.5), (10.0, 17.5)]);
            line(&[(2.5, 10.0), (17.5, 10.0)]);
            line(&[(7.8, 4.7), (10.0, 2.5), (12.2, 4.7)]);
            line(&[(7.8, 15.3), (10.0, 17.5), (12.2, 15.3)]);
            line(&[(4.7, 7.8), (2.5, 10.0), (4.7, 12.2)]);
            line(&[(15.3, 7.8), (17.5, 10.0), (15.3, 12.2)]);
        }
        Icon::Line => line(&[(3.5, 16.5), (16.5, 3.5)]),
        Icon::Rectangle => closed(&[(2.5, 5.0), (17.5, 5.0), (17.5, 15.0), (2.5, 15.0)]),
        Icon::Ellipse => arc(10.0, 10.0, 7.5, 5.5, 0.0, PI * 2.0),
        // A finger, and what it leaves behind.
        Icon::Smudge => {
            line(&[(11.5, 9.0), (15.5, 2.8)]);
            line(&[(16.5, 11.5), (18.5, 7.0)]);
            arc(13.6, 10.7, 2.9, 2.9, -PI * 0.1, PI * 1.1);
            arc(7.5, 14.0, 5.0, 2.6, PI * 0.4, PI * 1.35);
            line(&[(8.0, 16.6), (12.5, 16.2)]);
        }
        Icon::Liquify => {
            let wave = |y: f32| {
                let at = |i: i32| {
                    let x = 2.5 + i as f32;
                    let bump = (-(x - 10.0).powi(2) / 9.0).exp();
                    (x, y - 4.5 * bump)
                };
                (0..=15).map(at).collect::<Vec<_>>()
            };
            for y in [7.5, 12.0, 16.5] {
                line(&wave(y));
            }
        }
        Icon::LassoFill => {
            let points: Vec<_> = (0..24)
                .map(|i| {
                    let angle = i as f32 / 24.0 * PI * 2.0;
                    (10.0 + 6.2 * angle.cos(), 8.0 + 4.2 * angle.sin())
                })
                .collect();
            solid(&points);
            arc(10.0, 8.0, 8.0, 5.8, PI * 0.72, PI * 2.62);
            line(&[(5.0, 12.6), (6.4, 15.4), (4.6, 17.6)]);
        }
        Icon::TwirlRight | Icon::TwirlLeft => {
            let side = if icon == Icon::TwirlRight { 1.0 } else { -1.0 };
            let points: Vec<_> = (0..=40)
                .map(|i| {
                    let t = i as f32 / 40.0;
                    let angle = t * PI * 3.2 - PI * 0.9;
                    let radius = 1.0 + 6.2 * t;
                    (
                        10.0 + side * radius * angle.cos(),
                        10.0 + radius * angle.sin(),
                    )
                })
                .collect();
            line(&points);
            let (x, y) = points[40];
            line(&[(x - side * 3.4, y - 0.4), (x, y), (x + side * 0.6, y - 3.4)]);
        }
        Icon::Grow | Icon::Shrink => {
            arc(10.0, 10.0, 2.2, 2.2, 0.0, PI * 2.0);
            for (x, y) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                let (inner, outer) = (3.4, 7.3);
                let (tip, back) = if icon == Icon::Grow {
                    (outer, -3.0)
                } else {
                    (inner, 3.0)
                };
                line(&[
                    (10.0 + x * inner, 10.0 + y * inner),
                    (10.0 + x * outer, 10.0 + y * outer),
                ]);
                let at = |r: f32, s: f32| (10.0 + x * r, 10.0 + y * s);
                line(&[at(tip + back, tip), at(tip, tip), at(tip, tip + back)]);
            }
        }
        Icon::PutBack => {
            arc(10.5, 10.5, 6.2, 6.2, -PI * 0.85, PI * 0.75);
            line(&[(4.2, 3.6), (4.9, 7.9), (9.1, 7.1)]);
        }
        Icon::Play => solid(&[(5.0, 2.5), (17.0, 10.0), (5.0, 17.5)]),
        Icon::Blur => {
            line(&[(10.0, 2.5), (5.6, 9.2)]);
            line(&[(10.0, 2.5), (14.4, 9.2)]);
            arc(10.0, 12.3, 5.3, 5.3, -PI * 0.2, PI * 1.2);
            arc(10.0, 12.3, 2.4, 2.4, PI * 0.05, PI * 0.55);
        }
        Icon::Adjust => {
            for (y, knob) in [(4.5, 13.0), (10.0, 6.0), (15.5, 11.0)] {
                line(&[(2.5, y), (17.5, y)]);
                painter.circle_filled(at(knob, y), 2.5 * scale, color);
            }
        }
        Icon::BlackWhite => {
            arc(10.0, 10.0, 7.0, 7.0, 0.0, PI * 2.0);
            let half = (0..=16).map(|i| {
                let angle = PI * (0.5 + i as f32 / 16.0);
                (10.0 + 7.0 * angle.cos(), 10.0 + 7.0 * angle.sin())
            });
            solid(&half.collect::<Vec<_>>());
        }
        Icon::Flip => {
            line(&[(10.0, 2.5), (10.0, 17.5)]);
            closed(&[(7.5, 5.0), (7.5, 15.0), (2.0, 15.0)]);
            solid(&[(12.5, 5.0), (12.5, 15.0), (18.0, 15.0)]);
        }
        Icon::UpsideDown => {
            line(&[(2.5, 10.0), (17.5, 10.0)]);
            closed(&[(5.0, 7.5), (15.0, 7.5), (15.0, 2.0)]);
            solid(&[(5.0, 12.5), (15.0, 12.5), (15.0, 18.0)]);
        }
        Icon::Turn => {
            arc(10.0, 10.5, 6.5, 6.5, -PI * 0.35, PI * 1.25);
            line(&[(13.6, 8.0), (13.0, 4.6), (16.4, 3.8)]);
        }
        Icon::Done => line(&[(3.5, 10.5), (8.0, 15.0), (16.5, 5.5)]),
        Icon::Invert => {
            closed(&[(3.0, 3.0), (17.0, 3.0), (17.0, 17.0), (3.0, 17.0)]);
            solid(&[(3.0, 3.0), (17.0, 3.0), (3.0, 17.0)]);
        }
        Icon::Cut => {
            line(&[(5.0, 3.0), (13.0, 13.0)]);
            line(&[(15.0, 3.0), (7.0, 13.0)]);
            arc(5.5, 14.8, 2.2, 2.2, 0.0, PI * 2.0);
            arc(14.5, 14.8, 2.2, 2.2, 0.0, PI * 2.0);
        }
        Icon::Crop => {
            line(&[(5.5, 2.0), (5.5, 14.5), (18.0, 14.5)]);
            line(&[(2.0, 5.5), (14.5, 5.5), (14.5, 18.0)]);
        }
        Icon::Swap => {
            line(&[(3.0, 7.0), (16.5, 7.0)]);
            line(&[(12.5, 3.0), (16.5, 7.0), (12.5, 11.0)]);
            line(&[(17.0, 14.0), (3.5, 14.0)]);
            line(&[(7.0, 10.5), (3.5, 14.0), (7.0, 17.5)]);
        }
        Icon::Text => {
            line(&[(3.5, 7.0), (3.5, 3.5), (16.5, 3.5), (16.5, 7.0)]);
            line(&[(10.0, 3.5), (10.0, 16.5)]);
            line(&[(7.0, 16.5), (13.0, 16.5)]);
        }
        Icon::AlignLeft | Icon::AlignMiddle | Icon::AlignRight => {
            for (y, short) in [(4.5, 0.0), (10.0, 6.0), (15.5, 3.0)] {
                let (left, right) = match icon {
                    Icon::AlignLeft => (0.0, short),
                    Icon::AlignRight => (short, 0.0),
                    _ => (short * 0.5, short * 0.5),
                };
                line(&[(3.0 + left, y), (17.0 - right, y)]);
            }
        }
        Icon::Distort => {
            closed(&[(3.0, 5.5), (17.0, 2.5), (17.0, 17.5), (3.0, 14.5)]);
            line(&[(8.6, 4.3), (8.6, 15.7)]);
            line(&[(3.0, 10.0), (17.0, 10.0)]);
        }
        Icon::Warp => {
            let wave = |along: f32| 1.8 * ((along - 3.0) / 14.0 * PI * 2.0).sin();
            let along: Vec<f32> = (0..=16).map(|i| 3.0 + i as f32 * 14.0 / 16.0).collect();
            for at in [4.0, 10.0, 16.0] {
                line(&along.iter().map(|&v| (v, at - wave(v))).collect::<Vec<_>>());
                line(&along.iter().map(|&v| (at + wave(v), v)).collect::<Vec<_>>());
            }
        }
    }
}

fn dashed_box(line: &impl Fn(&[(f32, f32)])) {
    for (x, y) in [(3.0, 3.0), (17.0, 3.0), (17.0, 17.0), (3.0, 17.0)] {
        let toward = |v: f32| if v < 10.0 { v + 3.5 } else { v - 3.5 };
        line(&[(toward(x), y), (x, y), (x, toward(y))]);
    }
    for edge in [3.0, 17.0] {
        line(&[(8.7, edge), (11.3, edge)]);
        line(&[(edge, 8.7), (edge, 11.3)]);
    }
}
