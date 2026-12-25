//! Texts on the canvas. What the user writes is in the app, its pixels come from the thread for
//! fonts, and here they get together.

use super::{Engine, FileCommand, Message, TOO_MANY_LAYERS};
use crate::app::same;
use crate::fonts::{Drawn, FontFolder, FontNews, Fonts, PATIENCE};
use crate::{App, CanvasOp, LayerOp, ToolMode};
use core_engine::{LayerId, TextBlock};
use glam::Vec2;
use gpu_renderer::{GpuCanvas, GpuContext, PictureError};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(super) const TEXT_LOST: &str = "This text is paint now. Undo brings the text back";
const NO_MEMORY: &str = "Not enough graphics memory for this text. Merge or delete layers first";
const NOT_DRAWN: &str = "This text could not be drawn. Another font may help";
/// Of a layer that is called like what is written there.
const LONGEST_NAME: usize = 24;

/// How far the thread for fonts is.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Asked {
    #[default]
    Nothing,
    ForThis,
    /// For a text that is not being written any more.
    ForAnother,
}

#[derive(Default)]
pub(super) struct Writing {
    fonts: Option<Fonts>,
    /// There is no use in trying again.
    pub(super) broken: bool,
    asked: Asked,
    /// The text as it is on the canvas.
    shown: Option<Arc<TextBlock>>,
    /// The canvas has shown something of this text.
    started: bool,
    /// What there was no memory for, or no way to draw.
    failed: Option<Arc<TextBlock>>,
    /// The user went to look for fonts while writing.
    fetching: bool,
    /// Texts that are about to become sharp again.
    redrawing: Vec<(LayerId, Arc<TextBlock>)>,
    /// They took so long that nothing waits for them any more.
    slow: bool,
    /// The thread is at work on one of them.
    asked_anew: bool,
    /// One that is, but came in the middle of a stroke. Its pixels can take a lot of memory, so
    /// the next one has to wait.
    redrawn: Option<(LayerId, Arc<TextBlock>, Drawn)>,
}

/// What a layer is called that nobody gave a name.
fn title(content: &str) -> String {
    let line = content.lines().map(str::trim).find(|line| !line.is_empty());
    let line = line.unwrap_or("Text");
    let mut name: String = line.chars().take(LONGEST_NAME).collect();
    if name.len() < line.len() {
        name = format!("{}...", name.trim_end());
    }
    name
}

/// Whether texts can still become sharp after this. Painting must not have to wait for that.
pub(super) fn leaves_texts_alone(op: &CanvasOp) -> bool {
    matches!(
        op,
        CanvasOp::Begin(_)
            | CanvasOp::BeginSmear(_)
            | CanvasOp::BeginWarp(_)
            | CanvasOp::Dabs(_)
            | CanvasOp::End
            | CanvasOp::Cancel
            | CanvasOp::Pick(_)
            | CanvasOp::Select { .. }
            | CanvasOp::Layer(LayerOp::Select(_) | LayerOp::SelectMask(_) | LayerOp::Add)
    )
}

fn is_blank(text: &TextBlock) -> bool {
    text.content.trim().is_empty()
}

/// The new name of a layer for a text, unless it was called something else by hand.
fn name(canvas: &GpuCanvas, layer: Option<LayerId>, content: &str) -> Option<String> {
    let layer = layer.and_then(|id| canvas.layers().get(id));
    let own = layer.is_none_or(|layer| match &layer.text {
        Some(text) => layer.name == title(&text.content),
        None => false,
    });
    own.then(|| title(content))
}

impl Writing {
    /// The text of the app is another one now, or there is none.
    fn forget(&mut self) {
        (self.started, self.shown, self.failed) = (false, None, None);
        if self.asked == Asked::ForThis {
            self.asked = Asked::ForAnother;
        }
    }

    fn show(
        &mut self,
        gpu: &GpuContext,
        canvas: &mut GpuCanvas,
        layer: Option<LayerId>,
        drawn: &Drawn,
    ) -> Result<LayerId, &'static str> {
        let text = &drawn.text;
        let name = name(canvas, layer, &text.content);
        let shown = canvas.set_text(
            gpu,
            layer,
            name.as_deref(),
            Some(text.clone()),
            &drawn.tiles,
        );
        match shown {
            Ok(id) => {
                (self.started, self.failed) = (true, None);
                self.shown = Some(text.clone());
                Ok(id)
            }
            Err(e) => {
                self.failed = Some(text.clone());
                Err(match e {
                    PictureError::TooManyLayers => TOO_MANY_LAYERS,
                    PictureError::OutOfMemory => {
                        // Says the same, but not what it was for.
                        canvas.take_ran_out();
                        NO_MEMORY
                    }
                })
            }
        }
    }

    /// Whether something is still on its way from the thread.
    #[cfg(test)]
    pub(super) fn is_waiting(&self) -> bool {
        self.asked != Asked::Nothing || !self.redrawing.is_empty()
    }

    /// Show a text that is sharp again, unless something is going on, and have the next one
    /// drawn. Returns whether there was one.
    pub(super) fn show_redrawn(&mut self, gpu: &GpuContext, canvas: &mut GpuCanvas) -> bool {
        if canvas.is_busy() {
            return false;
        }
        let redrawn = self.redrawn.take();
        let any = redrawn.is_some();
        if let Some((layer, text, drawn)) = redrawn {
            canvas.redraw_text(gpu, layer, &text, &drawn.tiles);
        }
        if !self.asked_anew
            && let (Some(fonts), Some((layer, text))) = (&self.fonts, self.redrawing.first())
        {
            fonts.redraw(*layer, text.clone(), canvas.size());
            self.asked_anew = true;
        }
        any
    }

    /// Wait for all of them, but no longer than this: after what comes next, or in a file, they
    /// would stay blurred, or without the parts that were outside of the canvas.
    pub(super) fn finish_redrawing(
        &mut self,
        gpu: &GpuContext,
        canvas: &mut GpuCanvas,
        time: Duration,
    ) {
        self.show_redrawn(gpu, canvas);
        self.slow &= !self.redrawing.is_empty();
        let (Some(fonts), false) = (&self.fonts, self.slow || canvas.is_busy()) else {
            return;
        };
        let end = Instant::now() + time;
        while let Some((layer, text)) = self.redrawing.first() {
            let left = end.saturating_duration_since(Instant::now());
            let Ok(drawn) = fonts.draw_within(left, text.clone(), canvas.size()) else {
                // The rest is still on its way. Not even that helps if this was patient.
                self.slow = time >= PATIENCE;
                return;
            };
            // With other letters, it is better left alone.
            if let Some(drawn) = drawn.filter(|d| !d.replaced && d.missing.is_empty()) {
                canvas.redraw_text(gpu, *layer, text, &drawn.tiles);
            }
            self.redrawing.remove(0);
        }
    }

    /// Have the text drawn that is being written, if it is not what can be seen.
    pub(super) fn follow(&mut self, app: &mut App, gpu: &GpuContext, canvas: &mut GpuCanvas) {
        app.color_text();
        let Some(texting) = app.texting() else {
            self.forget();
            return;
        };
        let block = &texting.block;
        let is = |other: &Option<Arc<TextBlock>>| other.as_ref().is_some_and(|o| same(o, block));
        if !(self.started || texting.is_changed()) || is(&self.shown) || is(&self.failed) {
            return;
        }
        if is_blank(block) {
            // Everything was deleted, for now.
            if canvas.set_text(gpu, texting.layer, None, None, &[]).is_ok() {
                self.started = true;
            }
            self.shown = Some(Arc::new(block.clone()));
            if let Some(layer) = texting.layer {
                app.text_drawn(layer, [Vec2::ZERO; 2]);
            }
            return;
        }
        if self.asked == Asked::Nothing
            && let Some(fonts) = &self.fonts
        {
            fonts.draw(Arc::new(block.clone()), canvas.size());
            self.asked = Asked::ForThis;
        }
    }

    #[cfg(test)]
    pub(super) fn fonts(&self) -> Option<&Fonts> {
        self.fonts.as_ref()
    }

    /// Whether the canvas has put down what the app is still writing, for example to be saved.
    pub(super) fn is_over(&self, app: &App, canvas: &GpuCanvas) -> bool {
        app.texting().is_some() && self.started && !canvas.is_texting()
    }

    /// Stop writing. `text` is what stays, or `None` if everything is as it was.
    pub(super) fn end(
        &mut self,
        gpu: &GpuContext,
        canvas: &mut GpuCanvas,
        layer: Option<LayerId>,
        text: Option<Box<TextBlock>>,
    ) -> Result<(), &'static str> {
        let mut result = Ok(());
        let keep = text.is_some();
        if let Some(text) = text {
            let seen = self.shown.as_ref().is_some_and(|shown| same(shown, &text));
            if is_blank(&text) {
                // Nothing is left of it but an empty layer.
                let cleared = canvas.set_text(gpu, layer, None, None, &[]);
                result = cleared.map(|_| ()).map_err(|_| NO_MEMORY);
            } else if !seen {
                let fonts = self.fonts.as_ref();
                let drawn = fonts.and_then(|f| f.draw_now(Arc::new(*text), canvas.size()));
                result = match drawn {
                    Some(drawn) => self.show(gpu, canvas, layer, &drawn).map(|_| ()),
                    None => Err(NOT_DRAWN),
                };
            }
        }
        canvas.end_text(gpu, keep);
        self.forget();
        result
    }
}

impl Engine {
    /// The thread for fonts, which only runs once something is written.
    pub(super) fn start_fonts(&mut self) {
        if self.writing.fonts.is_some() || self.writing.broken {
            return;
        }
        let brushes = self.config.brushes.as_ref();
        let folder = FontFolder {
            // Beside the other things of the user.
            path: brushes.map(|brushes| brushes.with_file_name("fonts")),
            writes: self.config.session.is_some(),
        };
        let sender = std::sync::Mutex::new(self.sender.clone());
        let send = move |news| {
            if let Ok(sender) = sender.lock() {
                let _ = sender.send(Message::Fonts(news));
            }
        };
        match Fonts::start(folder, send) {
            Ok(fonts) => self.writing.fonts = Some(fonts),
            Err(e) => {
                self.writing.broken = true;
                self.warn(format!("Could not get the fonts: {e}"));
            }
        }
    }

    pub(super) fn finish_fonts(&mut self) {
        self.writing
            .fonts
            .take()
            .into_iter()
            .for_each(Fonts::finish);
    }

    /// Texts that something was done to are drawn anew, so that they are sharp.
    pub(super) fn sharpen_texts(&mut self, texts: Vec<(LayerId, Arc<TextBlock>)>) {
        if texts.is_empty() {
            return;
        }
        self.start_fonts();
        if let (Some(_), Some(renderer)) = (&self.writing.fonts, &mut self.renderer) {
            self.writing.redrawing.extend(texts);
            let canvas = &mut renderer.canvas;
            self.writing.show_redrawn(&renderer.gpu, canvas);
        }
    }

    /// Before something is done with all of the canvas.
    pub(super) fn finish_redrawing(&mut self, time: Duration) {
        if let Some(renderer) = &mut self.renderer {
            let canvas = &mut renderer.canvas;
            self.writing.finish_redrawing(&renderer.gpu, canvas, time);
        }
    }

    /// They belong to a canvas that is gone.
    pub(super) fn forget_redrawing(&mut self) {
        self.writing.redrawing.clear();
        self.writing.redrawn = None;
    }

    pub(super) fn choose_fonts(&mut self) {
        self.writing.fetching = true;
        (self.config.on_request)(crate::ShellRequest::ChooseFonts);
    }

    pub(super) fn import_fonts(&mut self, paths: Vec<PathBuf>) {
        self.start_fonts();
        let Some(fonts) = &mut self.writing.fonts else {
            return;
        };
        if fonts.is_importing() {
            self.warn("Fonts are still being added");
            return;
        }
        match fonts.import(paths) {
            Ok(()) => self.ui.notify_long(ADDING),
            Err(e) => self.warn(format!("Could not add the fonts: {e}")),
        }
    }

    /// Whether this is about fonts, and leaves alone what is on the canvas.
    pub(super) fn is_about_fonts(&self, command: &FileCommand) -> bool {
        match command {
            FileCommand::ImportFonts(_) => true,
            FileCommand::Cancelled => self.writing.fetching,
            _ => false,
        }
    }

    /// The text was put away if the user had to leave the app for fonts.
    pub(super) fn go_on_writing(&mut self) {
        if std::mem::take(&mut self.writing.fetching)
            && self.app.mode() == ToolMode::Text
            && !self.app.in_gallery
        {
            self.app.open_text();
        }
    }

    /// What the interface wants to know, or to be done.
    pub(super) fn serve_fonts(&mut self) {
        let (wanted, height) = self.ui.text.take_wanted();
        let removed = self.ui.text.take_removed();
        if let Some(fonts) = &self.writing.fonts {
            wanted.into_iter().for_each(|f| fonts.sample(f, height));
            removed.into_iter().for_each(|hash| fonts.remove(hash));
        }
    }

    pub(super) fn font_news(&mut self, news: FontNews) {
        match news {
            FontNews::Fonts(fonts) => {
                self.app.use_fonts(&fonts);
                self.ui.text.set_fonts(fonts);
            }
            FontNews::Drawn(drawn) => self.text_drawn(drawn),
            FontNews::Redrawn(layer, text, drawn) => {
                self.writing.asked_anew = false;
                let waiting = &mut self.writing.redrawing;
                let count = waiting.len();
                waiting.retain(|(id, waits)| (*id, waits) != (layer, &text));
                if waiting.len() < count {
                    self.writing.redrawn = drawn.map(|drawn| (layer, text, drawn));
                }
                if let Some(renderer) = &mut self.renderer {
                    let canvas = &mut renderer.canvas;
                    self.writing.show_redrawn(&renderer.gpu, canvas);
                }
            }
            FontNews::Sample(key, sample) => self.ui.show_font(key, &sample),
            FontNews::Helper(bytes, index) => self.ui.add_font(bytes, index),
            FontNews::Imported(report) => {
                if self.ui.notice_text() == Some(ADDING) {
                    self.ui.clear_notice();
                }
                if report.added.is_empty() && !report.failed.is_empty() {
                    log::error!("no fonts were added: {:?}", report.failed);
                }
                self.go_on_writing();
                if let Some(font) = report.font.clone() {
                    // Opens the text again, if it was put away.
                    self.update_canvas(Duration::ZERO);
                    // Who fetches a font while writing wants to write with it.
                    self.app.use_font(font);
                }
                self.warn(report.text());
            }
        }
        self.ui.invalidate();
        self.dirty |= self.active.is_some();
    }

    fn text_drawn(&mut self, drawn: Option<Drawn>) {
        let asked = std::mem::take(&mut self.writing.asked);
        let Some(texting) = self.app.texting() else {
            return;
        };
        let Some(renderer) = self.renderer.as_mut().filter(|_| asked == Asked::ForThis) else {
            return;
        };
        if is_blank(&texting.block) {
            return;
        }
        let Some(drawn) = drawn else {
            self.writing.failed = Some(Arc::new(texting.block.clone()));
            self.warn(NOT_DRAWN);
            return;
        };
        let (gpu, canvas) = (&renderer.gpu, &mut renderer.canvas);
        let shown = self.writing.show(gpu, canvas, texting.layer, &drawn);
        match shown {
            Ok(layer) => {
                self.app.text_drawn(layer, drawn.text.bounds);
                if let Some(texting) = self.app.texting_mut() {
                    texting.missing = drawn.missing;
                    texting.replaced = drawn.replaced;
                }
            }
            Err(e) => self.warn(e),
        }
    }
}

const ADDING: &str = "Adding the fonts...";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layers_are_called_like_what_is_written_there() {
        assert_eq!(title("\n  Hello\nyou"), "Hello");
        assert_eq!(title(" \n "), "Text");
        let long = title("ñandú ñandú ñandú ñandú ñandú");
        assert_eq!(long, "ñandú ñandú ñandú ñandú...");
    }
}
