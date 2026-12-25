//! Writing on the canvas, and changing what is written there. The words are kept here while
//! that goes on; the engine draws them.

use super::{App, CanvasOp, LayerOp, Work};
use crate::fonts::FontEntry;
use crate::tools::Grip;
use crate::{Action, Placement, ToolMode};
use core_engine::{FontRef, Hsv, LayerId, TextBlock, TextOutline, ViewTransform};
use glam::{Vec2, vec2};
use gpu_renderer::Mark;
use std::sync::Arc;

/// It goes with everything.
const PLAIN_FONT: &str = "Nunito";
/// Moving less than this, in points, was a tap.
const LEAST_WAY: f32 = 5.0;
/// Of the shorter side of the canvas, for the first text on it.
const FIRST_SIZE: f32 = 1.0 / 14.0;
/// How far the first line reaches below where it starts, in font sizes.
const LINE: f32 = 1.2;

/// A text that is being written or changed.
#[derive(Clone, Debug)]
pub struct Texting {
    /// `None` for a new one, which only gets a layer once something is written.
    pub(crate) layer: Option<LayerId>,
    /// What it was before.
    before: Option<Arc<TextBlock>>,
    pub block: TextBlock,
    /// The colour that is chosen is the one of the line around the letters.
    pub colors_outline: bool,
    /// The colour as it was last looked at.
    seen: [f32; 3],
    /// The one to paint with, if there was another one.
    color_before: Option<Hsv>,
    /// Characters that no font has.
    pub missing: Vec<char>,
    /// The font is not there, so it is drawn with another one.
    pub replaced: bool,
    /// The user wants to type.
    pub(crate) focus: bool,
    /// What was seen before, and what is seen since then, if that had to change.
    view: Option<[ViewTransform; 2]>,
    /// Whether that was looked at.
    looked: bool,
}

impl Texting {
    /// Whether there is anything to keep.
    pub fn is_changed(&self) -> bool {
        match &self.before {
            Some(before) => !same(before, &self.block),
            None => !self.block.content.trim().is_empty(),
        }
    }

    fn placement(&self) -> Placement {
        Placement::around(&self.block)
    }
}

/// Whether two texts look the same. Where their edges are follows from the rest.
pub(crate) fn same(a: &TextBlock, b: &TextBlock) -> bool {
    let bounds = b.bounds;
    TextBlock {
        bounds,
        ..a.clone()
    } == *b
}

/// Something was about to change the pixels of a text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextQuestion {
    /// It can be painted on a new layer as well.
    pub can_add: bool,
    /// The tool to go on with.
    tool: ToolMode,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextAnswer {
    NewLayer,
    ToPaint,
    Cancel,
}

impl App {
    pub fn texting(&self) -> Option<&Texting> {
        self.texting.as_ref()
    }

    pub fn texting_mut(&mut self) -> Option<&mut Texting> {
        self.texting.as_mut()
    }

    /// Whether the active layer is a text that is painted on, and not its mask.
    pub fn is_on_text(&self) -> bool {
        self.on_text.is_some()
    }

    /// Change the text of the active layer, if it has any.
    pub fn open_text(&mut self) {
        if let Some(layer) = self.on_text
            && self.texting.is_none()
        {
            self.set_mode(ToolMode::Text);
            // Which may have done so already.
            let open = CanvasOp::OpenText(layer);
            if !self.ops.contains(&open) {
                self.ops.push(open);
            }
        }
    }

    /// The answer to [`CanvasOp::FindText`] and [`CanvasOp::OpenText`]: write there, or change
    /// what is there already.
    pub fn text_found(&mut self, at: Vec2, found: Option<(LayerId, Arc<TextBlock>)>) {
        if self.tool != ToolMode::Text {
            // Something else was chosen at the same moment.
            return;
        }
        let is_new = found.is_none();
        let (layer, before) = found.unzip();
        let block = match &before {
            Some(before) => TextBlock::clone(before),
            None => {
                let size = self.text_style.size;
                TextBlock {
                    color: self.color(),
                    // Around the first line, rather than above it.
                    pos: (at - vec2(0.0, size * LINE * 0.5)).round(),
                    ..self.text_style.clone()
                }
            }
        };
        let color_before = (!is_new).then_some(self.color);
        if !is_new {
            self.set_rgb(block.color);
        }
        self.texting = Some(Texting {
            layer,
            before,
            colors_outline: false,
            seen: self.color(),
            color_before,
            missing: Vec::new(),
            replaced: false,
            focus: is_new,
            view: None,
            looked: false,
            block,
        });
        // The words are written there.
        self.show_ui = true;
        self.painted = true;
    }

    /// There are fonts now, one of which is for those who did not choose any.
    pub(crate) fn use_fonts(&mut self, fonts: &[FontEntry]) {
        let plain = fonts.iter().find(|entry| entry.info.family == PLAIN_FONT);
        let Some(plain) = plain.map(|entry| entry.info.font_ref()) else {
            return;
        };
        let own = self.texting.as_mut().map(|texting| &mut texting.block);
        for block in own.into_iter().chain([&mut self.text_style]) {
            if block.font.family.is_empty() {
                block.font = plain.clone();
            }
        }
    }

    /// Write with this font, or have the next text written with it.
    pub(crate) fn use_font(&mut self, font: FontRef) {
        if let Some(texting) = &mut self.texting {
            texting.block.font = font;
        } else if self.tool == ToolMode::Text {
            self.text_style.font = font;
        }
    }

    /// What the engine found out while it drew the text.
    pub(crate) fn text_drawn(&mut self, layer: LayerId, bounds: [Vec2; 2]) {
        if let Some(texting) = &mut self.texting {
            texting.layer = Some(layer);
            texting.block.bounds = bounds;
        }
    }

    /// The colour that is chosen is the one of the text.
    pub(crate) fn color_text(&mut self) {
        let color = self.color();
        let Some(texting) = &mut self.texting else {
            return;
        };
        if texting.seen == color {
            return;
        }
        texting.seen = color;
        match &mut texting.block.outline {
            Some(outline) if texting.colors_outline => outline.color = color,
            _ => texting.block.color = color,
        }
    }

    /// Choose what the colour is for.
    pub fn choose_text_color(&mut self, outline: bool) {
        self.color_text();
        let Some(texting) = &mut self.texting else {
            return;
        };
        let line = texting.block.outline.filter(|_| outline);
        texting.colors_outline = line.is_some();
        let color = line.map_or(texting.block.color, |line| line.color);
        self.set_rgb(color);
        let color = self.color();
        if let Some(texting) = &mut self.texting {
            texting.seen = color;
        }
    }

    /// A line around the letters, or none.
    pub fn set_text_outline(&mut self, width: f32) {
        self.color_text();
        let Some(texting) = &mut self.texting else {
            return;
        };
        let block = &mut texting.block;
        if width <= 0.0 {
            block.outline = None;
            if texting.colors_outline {
                self.choose_text_color(false);
            }
            return;
        }
        let [r, g, b] = block.color;
        let is_dark = 0.3 * r + 0.6 * g + 0.1 * b < 0.5;
        let color = [if is_dark { 1.0 } else { 0.0 }; 3];
        let outline = block.outline.get_or_insert(TextOutline { color, width });
        outline.width = width.min(TextBlock::MOST_OUTLINE);
    }

    /// Make sure that the text can be seen beside everything in front of the canvas. `lo` and
    /// `hi` are the corners of where that is, in pixels of the screen.
    pub(crate) fn show_text(&mut self, lo: Vec2, hi: Vec2) {
        let zoom = self.view.zoom;
        let Some(texting) = &mut self.texting else {
            return;
        };
        if std::mem::replace(&mut texting.looked, true) {
            return;
        }
        let block = &texting.block;
        let frame = if block.has_room() {
            block.frame()
        } else {
            [Vec2::ZERO, vec2(block.size * 2.0, block.size * LINE * 2.0)]
        };
        let place = block.place();
        let corners = [frame[0], frame[1], vec2(frame[0].x, frame[1].y)];
        let corners = corners.map(|p| self.view.to_screen(place.transform_point2(p)));
        let least = corners.iter().copied().reduce(Vec2::min);
        let most = corners.iter().copied().reduce(Vec2::max);
        let (Some(least), Some(most)) = (least, most) else {
            return;
        };
        // Of something larger than the room, the beginning.
        let shift = (hi - most).min(Vec2::ZERO);
        let shift = shift + (lo - least - shift).max(Vec2::ZERO);
        if shift.abs().max_element() < 1.0 || !shift.is_finite() || zoom <= 0.0 {
            return;
        }
        let before = self.view;
        self.view.pan += shift;
        texting.view = Some([before, self.view]);
    }

    /// Stop writing, and keep the text as it is now or as it was before.
    pub(super) fn end_text(&mut self, keep: bool) {
        self.color_text();
        self.drawing
            .take_if(|d| matches!(d.work, Work::Text { .. }));
        let Some(texting) = self.texting.take() else {
            return;
        };
        let changed = texting.is_changed();
        if let Some([before, since]) = texting.view
            && self.view == since
        {
            self.view = if self.auto_fit {
                self.fitted(self.viewport)
            } else {
                before
            };
        }
        if keep && changed {
            self.set_rgb(texting.block.color);
            self.remember_color();
        }
        if let Some(before) = texting.color_before {
            self.color = before;
        } else {
            self.set_rgb(texting.block.color);
        }
        if keep {
            self.text_style = TextBlock {
                content: String::new(),
                stretch: Vec2::ONE,
                angle: 0.0,
                bounds: [Vec2::ZERO; 2],
                ..texting.block.clone()
            };
        }
        self.ops.push(CanvasOp::EndText {
            layer: texting.layer,
            text: (keep && changed).then(|| Box::new(texting.block)),
        });
    }

    /// The next text starts in a size that suits this canvas.
    pub(super) fn fit_text_style(&mut self) {
        let shorter = self.canvas.width.min(self.canvas.height) as f32;
        self.text_style.size = (shorter * FIRST_SIZE).round().clamp(12.0, 400.0);
    }

    /// Undo while writing takes back all that was written since, and redo brings it back.
    pub(super) fn undo_text(&mut self) {
        let changed = self.texting.as_ref().is_some_and(Texting::is_changed);
        self.place();
        if changed {
            self.ops.push(CanvasOp::Undo);
        }
    }

    /// Where the pointer went down, with the tool for texts.
    pub(super) fn press_text(&self, at: Vec2, on_screen: Vec2) -> Work {
        let Some(texting) = &self.texting else {
            return Work::Tap(ToolMode::Text, at);
        };
        let start = texting.block.clone();
        let (grip, inside) = if start.has_room() {
            let grip = texting
                .placement()
                .grip(&self.view, on_screen, &self.reachable());
            (grip, start.contains(at))
        } else {
            (Grip::Move, false)
        };
        Work::Text {
            grip,
            inside,
            from: at,
            start: Box::new(start),
            moved: false,
        }
    }

    pub(super) fn drag_text(&mut self, to: Vec2) {
        let least = self.on_canvas(LEAST_WAY);
        let work = self.drawing.as_mut().map(|d| &mut d.work);
        let (
            Some(Work::Text {
                grip,
                from,
                start,
                moved,
                ..
            }),
            Some(texting),
        ) = (work, &mut self.texting)
        else {
            return;
        };
        *moved |= from.distance(to) >= least;
        if *moved {
            let place = Placement::around(start).dragged(*grip, *from, to).change();
            if let Some(mut new) = start.placed(place) {
                // Only where it is changes with this.
                new.bounds = texting.block.bounds;
                texting.block = new;
            }
        }
    }

    /// The pointer was lifted where it went down.
    pub(super) fn tap_text(&mut self, at: Vec2) {
        let drawing = self.drawing.as_ref().map(|d| &d.work);
        let Some(&Work::Text {
            grip,
            inside,
            moved: false,
            ..
        }) = drawing
        else {
            return;
        };
        let Some(texting) = self.texting.as_mut().filter(|_| grip == Grip::Move) else {
            return;
        };
        if inside {
            texting.focus = true;
        } else if !texting.block.has_room() {
            // Nothing was written yet, so it can just as well be there.
            texting.block.pos = (at - vec2(0.0, texting.block.size * LINE * 0.5)).round();
            texting.focus = true;
        } else {
            self.place();
            self.ops.push(CanvasOp::FindText(at));
        }
    }

    pub(super) fn text_marks(&self, texting: &Texting) -> Vec<Mark> {
        let block = &texting.block;
        if block.has_room() {
            let now = texting.placement();
            return now.marks(&self.view, &self.reachable(), self.turning());
        }
        // Where the first letter will be.
        let place = block.place();
        let [from, to] = [0.0, LINE].map(|y| place.transform_point2(vec2(0.0, y * block.size)));
        Placement::line(from, to, self.pixels_per_point).to_vec()
    }

    /// Returns whether the tool would change the pixels of a text, about which the user is
    /// asked now.
    pub(super) fn asks_about_text(&mut self, tool: ToolMode) -> bool {
        if self.on_text.is_none() {
            return false;
        }
        let can_add = match tool {
            ToolMode::LassoFill => !self.lasso_erases,
            ToolMode::Paint | ToolMode::Fill | ToolMode::Gradient => true,
            tool => tool.is_shape(),
        };
        self.text_question = Some(TextQuestion { can_add, tool });
        self.show_ui = true;
        true
    }

    pub fn text_question(&self) -> Option<TextQuestion> {
        self.text_question
    }

    /// Returns whether there was a question.
    pub fn answer_text(&mut self, answer: TextAnswer) -> bool {
        let Some(question) = self.text_question.take() else {
            return false;
        };
        match answer {
            TextAnswer::NewLayer => self.layer(LayerOp::Add),
            TextAnswer::ToPaint => {
                self.text_to_paint();
                if question.tool == ToolMode::Adjust {
                    self.set_mode(question.tool);
                }
            }
            TextAnswer::Cancel => {}
        }
        true
    }

    /// Forget the words of the active layer, and keep how it looks.
    pub fn text_to_paint(&mut self) {
        if self.drawing.is_some() {
            return;
        }
        if self.tool == ToolMode::Text {
            self.act(Action::Confirm);
            self.set_mode(ToolMode::Paint);
        }
        self.layer(LayerOp::TextToPaint);
        self.on_text = None;
    }
}
