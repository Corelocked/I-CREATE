//! What the gradient tool does, apart from the pixels: its colours, and the line on the canvas
//! that says where the gradient goes.

use brush_io::{Gradients, SavedGradient, SavedStop};
use core_engine::{Gradient, GradientKind, GradientStop, ViewTransform};
use glam::Vec2;
use gpu_renderer::Mark;

/// How near a handle has to be, in points.
const REACH: f32 = 26.0;
const HANDLE: f32 = 15.0;
const ACCENT: [f32; 4] = [0.94, 0.59, 0.37, 1.0];
const DARK: [f32; 4] = [0.1, 0.1, 0.12, 1.0];

/// From where to where a gradient goes on the canvas.
pub(crate) type Line = [Vec2; 2];

/// Where such a line was grabbed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GradientGrip {
    /// One of its ends.
    End(usize),
    /// All of it.
    Middle,
    /// Drawing another one.
    New,
}

/// Which colours a gradient has.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum GradientChoice {
    /// The colour that is painted with, fading.
    #[default]
    Fading,
    /// From that one to the second colour.
    TwoColors,
    BlackWhite,
    /// One of those that come with the app.
    Ready(usize),
    Own(usize),
}

type Stops = &'static [(f32, u32)];

/// Name, and what it is called in tests. Colours as they are written: red, green, blue.
pub(crate) const READY: [(&str, &str, Stops); 10] = [
    (
        "Sunset",
        "gradient sunset",
        &[
            (0.0, 0x2B2A5E),
            (0.4, 0xB4456E),
            (0.72, 0xF58A5B),
            (1.0, 0xFFDF9A),
        ],
    ),
    (
        "Clear sky",
        "gradient sky",
        &[(0.0, 0x2F74C8), (0.6, 0x8EC5EE), (1.0, 0xEAF6FC)],
    ),
    (
        "Deep sea",
        "gradient sea",
        &[
            (0.0, 0x061A33),
            (0.5, 0x0E5E7E),
            (0.85, 0x3FB8AF),
            (1.0, 0xBFF0DC),
        ],
    ),
    (
        "Meadow",
        "gradient meadow",
        &[(0.0, 0x1E4D2B), (0.55, 0x6FA544), (1.0, 0xE3E88B)],
    ),
    (
        "Fire",
        "gradient fire",
        &[
            (0.0, 0x3A0A0A),
            (0.35, 0xC5281C),
            (0.7, 0xFF9A1F),
            (1.0, 0xFFF2A8),
        ],
    ),
    (
        "Gold",
        "gradient gold",
        &[
            (0.0, 0x6B4510),
            (0.35, 0xD9A53A),
            (0.55, 0xFFF1B8),
            (0.75, 0xC98B2B),
            (1.0, 0x5E3A0C),
        ],
    ),
    (
        "Steel",
        "gradient steel",
        &[
            (0.0, 0x3C4654),
            (0.4, 0xB9C4CF),
            (0.55, 0xF6F9FB),
            (0.7, 0x8996A5),
            (1.0, 0x2E3743),
        ],
    ),
    (
        "Skin",
        "gradient skin",
        &[
            (0.0, 0x7A3F35),
            (0.45, 0xD08F74),
            (0.8, 0xF6CDB0),
            (1.0, 0xFFEBDC),
        ],
    ),
    (
        "Pastel",
        "gradient pastel",
        &[
            (0.0, 0xF7C6D9),
            (0.35, 0xD5C7F2),
            (0.7, 0xBFE3F0),
            (1.0, 0xD9F2D0),
        ],
    ),
    (
        "Rainbow",
        "gradient rainbow",
        &[
            (0.0, 0xE5383B),
            (0.18, 0xF58F29),
            (0.36, 0xF7E04B),
            (0.54, 0x4CB963),
            (0.72, 0x3A86D8),
            (0.88, 0x5B4BB5),
            (1.0, 0xA544A3),
        ],
    ),
];

const KINDS: [(GradientKind, &str); 4] = [
    (GradientKind::Straight, "straight"),
    (GradientKind::Round, "round"),
    (GradientKind::Mirrored, "mirrored"),
    (GradientKind::Around, "around"),
];

fn stop(at: f32, color: [f32; 3], strength: f32) -> GradientStop {
    GradientStop {
        at,
        color,
        strength,
    }
}

fn from_hex(rgb: u32) -> [f32; 3] {
    [16, 8, 0].map(|shift| (rgb >> shift & 0xFF) as f32 / 255.0)
}

/// `color` is the one that is painted with.
pub(crate) fn stops(
    saved: &Gradients,
    choice: GradientChoice,
    color: [f32; 3],
) -> Vec<GradientStop> {
    match choice {
        GradientChoice::Fading => vec![stop(0.0, color, 1.0), stop(1.0, color, 0.0)],
        GradientChoice::TwoColors => vec![stop(0.0, color, 1.0), stop(1.0, saved.second, 1.0)],
        GradientChoice::BlackWhite => {
            vec![stop(0.0, [0.0; 3], 1.0), stop(1.0, [1.0; 3], 1.0)]
        }
        GradientChoice::Ready(i) => {
            let (.., colors) = READY[i.min(READY.len() - 1)];
            let colors = colors.iter();
            colors.map(|&(at, c)| stop(at, from_hex(c), 1.0)).collect()
        }
        GradientChoice::Own(i) => match saved.own.get(i) {
            Some(own) => {
                let own = own.stops.iter().take(Gradient::MOST_STOPS);
                own.map(|s| stop(s.at, s.color, s.strength)).collect()
            }
            None => stops(saved, GradientChoice::Fading, color),
        },
    }
}

/// Whether the colour that is painted with is in it.
pub(crate) fn uses_color(choice: GradientChoice) -> bool {
    matches!(choice, GradientChoice::Fading | GradientChoice::TwoColors)
}

/// The same the other way round.
pub(crate) fn turned(mut stops: Vec<GradientStop>) -> Vec<GradientStop> {
    stops.reverse();
    for stop in &mut stops {
        stop.at = 1.0 - stop.at;
    }
    stops
}

pub(crate) fn kind(saved: &Gradients) -> GradientKind {
    let found = KINDS.iter().find(|(_, name)| *name == saved.kind);
    found.map_or(GradientKind::Straight, |(kind, _)| *kind)
}

pub(crate) fn set_kind(saved: &mut Gradients, kind: GradientKind) {
    let found = KINDS.iter().find(|(other, _)| *other == kind);
    saved.kind = found.map_or("", |(_, name)| name).into();
}

/// Those that come with the app are remembered by name, so that others can be added later.
pub(crate) fn choice(saved: &Gradients) -> GradientChoice {
    let own = |text: &str| text.parse().ok().filter(|i: &usize| *i < saved.own.len());
    match saved.chosen.as_str() {
        "two colours" => GradientChoice::TwoColors,
        "black and white" => GradientChoice::BlackWhite,
        name => {
            if let Some(i) = name.strip_prefix("own ").and_then(own) {
                return GradientChoice::Own(i);
            }
            let ready = READY.iter().position(|(ready, ..)| *ready == name);
            ready.map_or(GradientChoice::Fading, GradientChoice::Ready)
        }
    }
}

pub(crate) fn choose(saved: &mut Gradients, choice: GradientChoice) {
    saved.chosen = match choice {
        GradientChoice::Fading => String::new(),
        GradientChoice::TwoColors => "two colours".into(),
        GradientChoice::BlackWhite => "black and white".into(),
        GradientChoice::Ready(i) => READY[i.min(READY.len() - 1)].0.into(),
        GradientChoice::Own(i) => format!("own {i}"),
    };
}

/// Make a gradient of the user's own from the one that is chosen, and choose that.
pub(crate) fn copy_chosen(saved: &mut Gradients, color: [f32; 3]) {
    let stops = stops(saved, choice(saved), color);
    let stops = stops.iter().map(|s| SavedStop {
        at: s.at,
        color: s.color,
        strength: s.strength,
    });
    saved.own.push(SavedGradient {
        name: format!("My gradient {}", saved.own.len() + 1),
        stops: stops.collect(),
    });
    let last = saved.own.len() - 1;
    choose(saved, GradientChoice::Own(last));
}

/// `pos` is on the screen.
pub(crate) fn grip(
    line: Line,
    view: &ViewTransform,
    pos: Vec2,
    pixels_per_point: f32,
) -> GradientGrip {
    let [a, b] = line.map(|p| view.to_screen(p));
    let reach = REACH * pixels_per_point;
    let near = |p: Vec2| p.distance(pos);
    let (from, to) = (near(a), near(b));
    if from.min(to) < reach {
        return GradientGrip::End((to <= from) as usize);
    }
    // Only where there is room for it between the ends.
    if a.distance(b) > reach * 3.0 && near((a + b) * 0.5) < reach {
        return GradientGrip::Middle;
    }
    GradientGrip::New
}

/// The line with its handles, each end in its colour.
pub(crate) fn marks(line: Line, stops: &[GradientStop], pixels_per_point: f32) -> Vec<Mark> {
    let [from, to] = line;
    let mut marks = Vec::new();
    let mut mark = |from, to, width: f32, color: [f32; 4]| {
        marks.push(Mark {
            from,
            to,
            width: width * pixels_per_point,
            color: Some(color),
        });
    };
    mark(from, to, 4.0, DARK);
    mark(from, to, 2.0, ACCENT);
    let middle = (from + to) * 0.5;
    mark(middle, middle, 10.0, DARK);
    mark(middle, middle, 7.0, ACCENT);
    for (at, stop) in [(from, stops.first()), (to, stops.last())] {
        // A line without a length is a square.
        mark(at, at, HANDLE + 6.0, DARK);
        mark(at, at, HANDLE + 3.0, ACCENT);
        let [r, g, b] = stop.map_or([1.0; 3], |stop| stop.color);
        mark(at, at, HANDLE - 3.0, [r, g, b, 1.0]);
    }
    marks
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::vec2;

    #[test]
    fn what_is_chosen_is_remembered() {
        let mut saved = Gradients::default();
        let color = [0.2, 0.4, 0.6];
        copy_chosen(&mut saved, color);
        assert_eq!(choice(&saved), GradientChoice::Own(0));
        let mut all = vec![
            GradientChoice::Fading,
            GradientChoice::TwoColors,
            GradientChoice::BlackWhite,
            GradientChoice::Own(0),
        ];
        all.extend((0..READY.len()).map(GradientChoice::Ready));
        for wanted in all {
            choose(&mut saved, wanted);
            assert_eq!(choice(&saved), wanted);
            let stops = stops(&saved, wanted, color);
            assert!((2..=Gradient::MOST_STOPS).contains(&stops.len()));
            assert!(stops.is_sorted_by(|a, b| a.at <= b.at), "{wanted:?}");
            assert_eq!((stops[0].at, stops[stops.len() - 1].at), (0.0, 1.0));
            let other = turned(stops.clone());
            assert!(other.is_sorted_by(|a, b| a.at <= b.at));
            for i in 0..=10 {
                let t = i as f32 / 10.0;
                let (a, b) = (
                    Gradient::color_at(&stops, t),
                    Gradient::color_at(&other, 1.0 - t),
                );
                assert!(a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-3));
            }
        }
        // It is gone, or from a later version.
        for odd in ["own 7", "own x", "Northern lights"] {
            saved.chosen = odd.into();
            assert_eq!(choice(&saved), GradientChoice::Fading);
        }
        for (wanted, _) in KINDS {
            set_kind(&mut saved, wanted);
            assert_eq!(kind(&saved), wanted);
        }
        saved.kind = "spiral".into();
        assert_eq!(kind(&saved), GradientKind::Straight);
    }

    #[test]
    fn both_ends_can_be_grabbed() {
        let view = ViewTransform {
            pan: Vec2::ZERO,
            zoom: 0.5,
            rotation: 0.0,
            mirrored: false,
        };
        let line = [vec2(100.0, 100.0), vec2(500.0, 100.0)];
        let at = |x, y| grip(line, &view, vec2(x, y), 1.0);
        assert_eq!(at(60.0, 55.0), GradientGrip::End(0));
        assert_eq!(at(240.0, 40.0), GradientGrip::End(1));
        assert_eq!(at(150.0, 60.0), GradientGrip::Middle);
        assert_eq!(at(150.0, 90.0), GradientGrip::New);
        // A short one is all ends.
        let short = [vec2(100.0, 100.0), vec2(120.0, 100.0)];
        let at = |x| grip(short, &view, vec2(x, 50.0), 1.0);
        assert_eq!(
            (at(48.0), at(62.0)),
            (GradientGrip::End(0), GradientGrip::End(1))
        );
    }
}
