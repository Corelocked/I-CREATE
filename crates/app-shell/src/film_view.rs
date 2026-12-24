//! The window that plays the timelapse and saves it as a video.

use crate::film::Film;
use crate::gallery_view::DIM;
use crate::icons::Icon;
use crate::ui::{icon_button, look, remove_button, surface_frame, toggle_button};
use crate::video::{Length, RATE};
use crate::{App, FileRequest};
use egui::{ColorImage, Rect, RichText, TextureHandle, vec2};
use std::collections::HashMap;
use std::sync::mpsc::{Receiver, TryRecvError, sync_channel};

type Rects = HashMap<&'static str, Rect>;

/// The finished drawing can be seen for this long before it starts again, in seconds.
const REST: f64 = 2.0;

#[derive(Default)]
pub struct FilmView {
    film: Option<Film>,
    player: Option<Player>,
    length: Length,
    /// Whether the system can make videos.
    pub can_save: bool,
    /// How much of the video is done.
    pub making: Option<f32>,
}

struct Player {
    pictures: Receiver<(usize, ColorImage)>,
    count: usize,
    texture: Option<TextureHandle>,
    shown: usize,
    /// When the next one is due.
    next: f64,
    paused: bool,
}

impl Player {
    fn new(film: Film, count: usize) -> Self {
        let (sender, pictures) = sync_channel(2);
        let play = move || {
            let (width, height) = film.size();
            let size = [width as usize, height as usize];
            // Until nobody wants to see it any more.
            let mut wanted = true;
            while wanted {
                film.play(count, |i, rgb| {
                    let picture = ColorImage::from_rgb(size, rgb);
                    wanted = sender.send((i, picture)).is_ok();
                    wanted
                });
            }
        };
        let started = std::thread::Builder::new()
            .name("playback".into())
            .spawn(play);
        if let Err(e) = started {
            log::error!("could not play the timelapse: {e}");
        }
        Self {
            pictures,
            count,
            texture: None,
            shown: 0,
            next: 0.0,
            paused: false,
        }
    }

    fn advance(&mut self, ctx: &egui::Context) {
        let now = ctx.input(|i| i.time);
        if self.paused {
            return;
        }
        if now >= self.next {
            match self.pictures.try_recv() {
                Ok((index, picture)) => {
                    self.shown = index;
                    match &mut self.texture {
                        Some(texture) => texture.set(picture, Default::default()),
                        None => {
                            let name = "timelapse";
                            let texture = ctx.load_texture(name, picture, Default::default());
                            self.texture = Some(texture);
                        }
                    }
                    let frame = 1.0 / RATE as f64;
                    // Not faster to catch up after a pause.
                    self.next = (self.next + frame).max(now);
                    if index + 1 == self.count {
                        self.next = now + REST;
                    }
                }
                // Still on its way.
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.paused = true,
            }
        }
        let wait = (self.next - now).clamp(0.004, 0.5);
        ctx.request_repaint_after_secs(wait as f32);
    }
}

impl FilmView {
    pub(crate) fn open(&mut self, film: Film) {
        self.film = Some(film);
        self.replay();
    }

    fn replay(&mut self) {
        let film = self.film.as_ref().filter(|film| film.len() > 1);
        self.player = film.map(|film| Player::new(film.clone(), self.length.pictures(film.len())));
    }

    pub(crate) fn is_open(&self) -> bool {
        self.film.is_some()
    }

    /// Returns whether it was open.
    pub fn close(&mut self) -> bool {
        self.player = None;
        self.film.take().is_some()
    }

    pub(crate) fn show(&mut self, ctx: &egui::Context, app: &mut App, rects: &mut Rects) {
        let Some(film) = &self.film else {
            return;
        };
        let steps = film.len();
        if let Some(player) = &mut self.player {
            player.advance(ctx);
        }
        let screen = ctx.content_rect();
        let mut close = false;
        let mut length = self.length;
        let modal = egui::Modal::new(egui::Id::unique("timelapse"))
            .frame(surface_frame().inner_margin(16))
            .show(ctx, |ui| {
                let look = look(ui);
                let height = look.touch.max(34.0);
                let width = (screen.width() - 64.0).clamp(280.0, 720.0);
                ui.set_width(width);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Timelapse").size(22.0));
                    let right = egui::Layout::right_to_left(egui::Align::Center);
                    ui.with_layout(right, |ui| {
                        let response = icon_button(ui, Icon::Close, false, true);
                        rects.insert("close timelapse", response.rect);
                        close = response.clicked();
                    });
                });
                // What is left on the screen for the picture.
                let room = (screen.height() - 5.0 * height - 130.0).max(80.0);
                match &mut self.player {
                    Some(player) => play(ui, player, vec2(width, room), film.size(), rects),
                    None => {
                        let text = if app.record_timelapse {
                            "Paint something, and it is recorded here step by step."
                        } else {
                            "Recording is off, so there is nothing to see yet."
                        };
                        ui.label(RichText::new(text).color(DIM));
                    }
                }
                if self.player.is_some() {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                        for (which, name) in Length::ALL
                            .into_iter()
                            .zip(["film 15", "film 30", "film 60", "film all"])
                        {
                            let size = vec2(76.0, height);
                            let on = length == which;
                            let response = toggle_button(ui, on, which.name(), size);
                            rects.insert(name, response.rect);
                            if response.clicked() {
                                length = which;
                            }
                        }
                    });
                }
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                    if let Some(share) = self.making {
                        let text = format!("Making the video: {:.0} %", share * 100.0);
                        let size = vec2(200.0, height);
                        ui.add_sized(size, egui::ProgressBar::new(share).text(text));
                        let button = egui::Button::new("Stop").min_size(vec2(76.0, height));
                        let response = ui.add(button);
                        rects.insert("stop video", response.rect);
                        if response.clicked() {
                            app.file(FileRequest::StopVideo);
                        }
                    } else if self.player.is_some() && self.can_save {
                        let button = egui::Button::new("Save as video...");
                        let response = ui.add(button.min_size(vec2(150.0, height)));
                        rects.insert("save video", response.rect);
                        if response.clicked() {
                            app.file(FileRequest::SaveVideo(length));
                        }
                    }
                    let text = "Record while painting";
                    let size = vec2(170.0, height);
                    let response = toggle_button(ui, app.record_timelapse, text, size);
                    rects.insert("record", response.rect);
                    if response.clicked() {
                        app.record_timelapse = !app.record_timelapse;
                    }
                    if steps > 0 {
                        let (response, sure) = remove_button(ui, "timelapse");
                        rects.insert("forget timelapse", response.rect);
                        if sure {
                            app.file(FileRequest::ForgetTimelapse);
                        }
                    }
                });
                let text =
                    "The recording is part of the artwork file. Sharing that file shares it.";
                ui.label(RichText::new(text).size(13.0).color(DIM));
            });
        if length != self.length {
            self.length = length;
            self.replay();
        }
        if close || modal.should_close() {
            self.close();
        }
    }
}

fn play(
    ui: &mut egui::Ui,
    player: &mut Player,
    room: egui::Vec2,
    size: (u32, u32),
    rects: &mut Rects,
) {
    let size = vec2(size.0 as f32, size.1 as f32);
    let shown = size * (room / size).min_elem().min(2.0);
    let (area, response) = ui.allocate_exact_size(vec2(room.x, shown.y), egui::Sense::click());
    rects.insert("film picture", area);
    let place = Rect::from_center_size(area.center(), shown);
    if let Some(texture) = &player.texture {
        let whole = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        let white = egui::Color32::WHITE;
        ui.painter().image(texture.id(), place, whole, white);
    }
    let share = (player.shown + 1) as f32 / player.count.max(1) as f32;
    let bar = egui::ProgressBar::new(share).desired_height(6.0);
    ui.add(bar.desired_width(room.x));
    if player.paused {
        let icon = Rect::from_center_size(place.center(), vec2(64.0, 64.0));
        ui.painter()
            .circle_filled(icon.center(), 40.0, egui::Color32::from_black_alpha(150));
        crate::icons::paint(
            ui.painter(),
            icon.shrink(12.0),
            Icon::Play,
            egui::Color32::WHITE,
        );
    }
    if response.clicked() {
        player.paused = !player.paused;
        ui.ctx().request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::film::tests::film;
    use crate::{AppUi, Interface, UiInfo};
    use core_engine::{CanvasSize, InputSample, LayerStack, Phase, PointerButton, Tool};
    use glam::Vec2;
    use gpu_renderer::{GpuContext, Renderer, TileBudget, wgpu};
    use std::time::Duration;

    struct Screen {
        app: App,
        ui: AppUi,
        renderer: Renderer,
        size: (u32, u32),
    }

    impl Screen {
        fn run(&mut self) {
            for _ in 0..3 {
                let layers = LayerStack::default();
                let info = UiInfo {
                    layers: &layers,
                    undo_steps: 0,
                    redo_steps: 0,
                    document: "Untitled",
                    unsaved: false,
                    stats: None,
                    gallery: None,
                };
                let frame = self.ui.run(&mut self.app, &info, 1.0);
                self.renderer.update_ui(self.size, frame);
                std::thread::sleep(Duration::from_millis(40));
            }
        }

        fn tap(&mut self, name: &str) -> Vec<FileRequest> {
            let pos = self.ui.find(name).unwrap_or_else(|| panic!("no {name}"));
            for phase in [Phase::Down, Phase::Up] {
                let sample = InputSample {
                    pointer_id: 1,
                    tool: Tool::Mouse,
                    phase,
                    button: PointerButton::Primary,
                    pos,
                    pressure: 1.0,
                    tilt: 0.0,
                    azimuth: 0.0,
                    timestamp: Duration::from_secs(9),
                };
                assert!(self.ui.pointer(&sample, false), "{name}");
                self.run();
            }
            self.app.take_file_requests()
        }

        fn shot(&mut self, name: &str) {
            let view = self.app.view;
            let pixels = self.renderer.render_to_pixels(self.size, &view, true);
            let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/tmp");
            std::fs::create_dir_all(folder).unwrap();
            let file = std::fs::File::create(format!("{folder}/{name}.png")).unwrap();
            let mut encoder = png::Encoder::new(file, self.size.0, self.size.1);
            encoder.set_color(png::ColorType::Rgba);
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&pixels).unwrap();
        }
    }

    #[test]
    fn the_timelapse_can_be_watched_and_saved() {
        for (interface, size, name) in [
            (Interface::Desktop, (1280, 800), "film-desktop"),
            (Interface::Tablet, (1280, 800), "film-tablet"),
            (Interface::Tablet, (800, 1280), "film-upright"),
            (Interface::Tablet, (900, 480), "film-low"),
        ] {
            let instance = wgpu::Instance::new(
                wgpu::InstanceDescriptor::new_without_display_handle_from_env(),
            );
            let gpu = GpuContext::new(instance, None).expect("this test needs a GPU adapter");
            let canvas = CanvasSize::new(300, 170);
            let budget = TileBudget {
                gpu_tiles: 16,
                undo_gpu_tiles: 0,
                undo_ram_bytes: 0,
            };
            let mut app = App::new(canvas);
            app.set_viewport(Vec2::new(size.0 as f32, size.1 as f32), 1.0);
            let mut s = Screen {
                app,
                ui: AppUi::new(interface),
                renderer: Renderer::new(gpu, canvas, budget),
                size,
            };
            s.ui.set_tablet_settings(crate::TabletSettings {
                hand: Some(crate::Hand::Right),
                ..Default::default()
            });
            s.ui.film.can_save = true;
            s.ui.film.open(film(12));
            s.run();
            for _ in 0..200 {
                if s.ui.film.player.as_ref().unwrap().texture.is_some() {
                    break;
                }
                s.run();
            }
            assert!(s.ui.film.player.as_ref().unwrap().texture.is_some());
            s.shot(name);
            let least = if interface == Interface::Tablet {
                47.5
            } else {
                20.0
            };
            for target in [
                "film 15",
                "film all",
                "save video",
                "record",
                "forget timelapse",
            ] {
                let rect = s.ui.rects[target];
                let screen = egui::vec2(size.0 as f32, size.1 as f32).to_pos2();
                let screen = Rect::from_min_max(egui::Pos2::ZERO, screen);
                assert!(screen.contains_rect(rect), "{name}: {target} at {rect}");
                assert!(rect.size().min_elem() >= least, "{name}: {target} {rect}");
            }
            s.tap("film picture");
            assert!(s.ui.film.player.as_ref().unwrap().paused);
            s.tap("film 30");
            assert!(!s.ui.film.player.as_ref().unwrap().paused);
            let asked = s.tap("save video");
            assert_eq!(asked, [FileRequest::SaveVideo(Length::Seconds30)]);
            s.ui.film.making = Some(0.4);
            s.run();
            s.shot(&format!("{name}-making"));
            assert_eq!(s.tap("stop video"), [FileRequest::StopVideo]);
            s.tap("record");
            assert!(!s.app.record_timelapse);
            // Asks first.
            assert_eq!(s.tap("forget timelapse"), []);
            assert_eq!(s.tap("forget timelapse"), [FileRequest::ForgetTimelapse]);
            // Shortcuts would change the artwork behind it.
            let adjust = crate::KeyPress {
                action: Some(crate::Action::UseTool(crate::ToolMode::Adjust)),
                ..Default::default()
            };
            assert!(s.ui.key(&adjust), "{name}: a shortcut went to the canvas");
            let escape = crate::KeyPress {
                key: Some(crate::EditKey::Escape),
                action: Some(crate::Action::Abandon),
                ..Default::default()
            };
            assert!(s.ui.key(&escape));
            s.run();
            assert!(s.ui.film.film.is_none(), "{name}: escape closes it");
            s.ui.film.open(film(12));
            s.run();
            s.run();
            s.tap("close timelapse");
            assert!(!s.ui.film.close());
        }
    }
}
