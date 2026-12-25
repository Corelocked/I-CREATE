//! The list of brushes in the panel, with folders and favourites. The headings and menus are the
//! same on the page with all brushes.

use crate::brush_view::{Strokes, shortened};
use crate::gallery_view::DIM;
use crate::icons::{self, Icon};
use crate::ui::{ACCENT, Look, RAISED, TEXT, list, look};
use crate::{App, Group, Shelf};
use brush_engine::Brush;
use brush_io::BrushId;
use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Popup, PopupCloseBehavior, Rect, Response,
    RichText, Sense, Ui, UiBuilder, pos2, vec2,
};
use std::collections::HashMap;

type Rects = HashMap<&'static str, Rect>;

/// Its row in the list. Brushes start at 1.
const PLAIN: BrushId = BrushId(0);
/// With fewer, all of them are seen at once or nearly so.
const LEAST_TO_SEARCH: usize = 20;
/// Folders after these have no name in tests.
const FOLDERS: [(&str, &str); 4] = [
    ("brush folder 1", "folder menu 1"),
    ("brush folder 2", "folder menu 2"),
    ("brush folder 3", "folder menu 3"),
    ("brush folder 4", "folder menu 4"),
];

fn search_id() -> egui::Id {
    egui::Id::unique("brush list search")
}

/// The brushes to paint with, or to erase with and so on if that is what the user is doing.
pub(crate) fn choose_brush(ui: &mut Ui, app: &mut App, strokes: &mut Strokes, rects: &mut Rects) {
    let look = look(ui);
    // Scroll there if it was not chosen by hand.
    let shown = egui::Id::unique("shown brush");
    let tool = app.mode().chosen_brush();
    let chosen = match tool {
        Some(tool) => {
            let index = app.shelf.own_index(tool);
            index.map_or(PLAIN, |index| app.shelf.brushes()[index].0)
        }
        None => app.shelf.id(),
    };
    let is_new = ui.data(|d| d.get_temp(shown)) != Some(chosen);
    if is_new && !ui.is_sizing_pass() {
        ui.data_mut(|d| d.remove::<String>(search_id()));
        if chosen != PLAIN {
            app.shelf.unfold_to(chosen);
        }
    }
    if app.shelf.brushes().len() <= LEAST_TO_SEARCH {
        ui.data_mut(|d| d.remove::<String>(search_id()));
    }
    let wanted: String = ui.data(|d| d.get_temp(search_id())).unwrap_or_default();
    let wanted = wanted.trim().to_lowercase();

    // Of nothing, the plain one.
    let mut clicked: Option<Option<usize>> = None;
    if let Some(tool) = tool.filter(|_| wanted.is_empty()) {
        let (rect, response) = ui.allocate_exact_size(vec2(look.list, look.row), Sense::click());
        let looks = Looks::new(PLAIN == chosen, response.hovered());
        row(ui, rect, &tool.plain(), PLAIN, looks, None, strokes);
        if response.clicked() {
            clicked = Some(None);
        } else if chosen == PLAIN && is_new {
            show(&response);
        }
    }

    let groups = found(&app.shelf, &wanted);
    if !wanted.is_empty() && groups.iter().all(|(_, brushes)| brushes.is_empty()) {
        ui.label("There is no brush like that.");
    }
    let headings = wanted.is_empty() && has_headings(&groups);
    let mut starred = None;
    for (group, brushes) in groups {
        if headings {
            let size = vec2(look.list, heading_height(&look));
            let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
            heading(ui, app, group, brushes.len(), rect, rects);
            if !app.shelf.is_open(group) {
                continue;
            }
        }
        let is_home = !matches!(group, Group::Favourites | Group::Recent);
        for index in brushes {
            // The menu of a folder may just have deleted some.
            let Some((id, brush)) = app.shelf.brushes().get(index) else {
                continue;
            };
            let selected = *id == chosen;
            let size = vec2(look.list, look.row);
            let (rect, response) = ui.allocate_exact_size(size, Sense::click());
            if ui.is_rect_visible(rect) {
                let looks = Looks::new(selected, response.hovered());
                let is_favourite = app.shelf.is_favourite(*id);
                let star = Some((is_favourite, response.id.with("star")));
                let star = row(ui, rect, brush, *id, looks, star, strokes);
                if star.clicked() {
                    starred = Some((*id, !is_favourite));
                }
                if selected && is_home {
                    rects.insert("brush star", star.rect);
                }
            }
            if response.clicked() {
                clicked = Some(Some(index));
            } else if selected && is_new && is_home {
                show(&response);
            }
        }
    }
    if let Some((id, on)) = starred {
        app.shelf.set_favourite(id, on);
        ui.ctx().request_repaint();
    }
    let by_hand = clicked.map(|index| index.map_or(PLAIN, |i| app.shelf.brushes()[i].0));
    if !ui.is_sizing_pass() {
        ui.data_mut(|d| d.insert_temp(shown, by_hand.unwrap_or(chosen)));
    }
    match (clicked, tool) {
        (Some(index), Some(tool)) => app.shelf.choose_own(tool, index),
        (Some(Some(index)), None) => app.choose_brush(index),
        _ => {}
    }
}

fn show(response: &Response) {
    let at_once = egui::style::ScrollAnimation::none();
    response.scroll_to_me_animation(Some(Align::Center), at_once);
}

/// Everything in its place, or only what has these words in its name.
fn found(shelf: &Shelf, wanted: &str) -> Vec<(Group, Vec<usize>)> {
    if wanted.is_empty() {
        return shelf.grouped();
    }
    let brushes = shelf.brushes().iter().enumerate();
    let fits = brushes.filter(|(_, (_, brush))| brush.name.to_lowercase().contains(wanted));
    vec![(Group::Loose, fits.map(|(index, _)| index).collect())]
}

/// Nothing has a heading as long as nothing is sorted.
pub(crate) fn has_headings(groups: &[(Group, Vec<usize>)]) -> bool {
    groups.len() > 1 || matches!(groups, [(Group::Folder(_), _)])
}

/// Where to type what [`choose_brush`] shows, if there are enough of them. Returns whether that
/// is so.
pub(crate) fn search(ui: &mut Ui, app: &App, rects: &mut Rects) -> bool {
    let look = look(ui);
    if app.shelf.brushes().len() <= LEAST_TO_SEARCH {
        return false;
    }
    let mut text: String = ui.data(|d| d.get_temp(search_id())).unwrap_or_default();
    let margin = look.field_margin.unwrap_or(vec2(8.0, 6.0));
    let field = egui::TextEdit::singleline(&mut text)
        .id(search_id().with("field"))
        .hint_text("Search")
        .desired_width(look.list)
        .margin(margin);
    let response = ui.add(field);
    rects.insert("find brush", response.rect);
    ui.data_mut(|d| d.insert_temp(search_id(), text));
    true
}

/// Whether it is the chosen one, and whether the pointer is over it.
struct Looks {
    chosen: bool,
    hovered: bool,
}

impl Looks {
    fn new(chosen: bool, hovered: bool) -> Self {
        Self { chosen, hovered }
    }
}

/// Paints one brush. Returns the star, whose id comes with whether it is on.
fn row(
    ui: &Ui,
    rect: Rect,
    brush: &Brush,
    id: BrushId,
    looks: Looks,
    star: Option<(bool, egui::Id)>,
    strokes: &mut Strokes,
) -> Response {
    let look = look(ui);
    let side = if look.tablet { 48.0 } else { 28.0 };
    let star_rect = rect.with_min_x(rect.right() - side);
    let sense = if star.is_some() {
        Sense::click()
    } else {
        Sense::hover()
    };
    let star_id = star.map_or(egui::Id::unique("no star"), |(_, id)| id);
    let response = ui.interact(star_rect, star_id, sense);
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let painter = ui.painter();
    if looks.chosen || looks.hovered {
        let fill = if looks.chosen {
            ACCENT.gamma_multiply(0.28)
        } else {
            RAISED
        };
        painter.rect_filled(rect, CornerRadius::same(8), fill);
    }
    if let Some((on, _)) = star {
        paint_star(ui, star_rect, on, response.hovered());
    }
    let sample = rect
        .with_max_x(star_rect.left())
        .with_min_x(star_rect.left() - look.row * 2.6);
    if let Some(texture) = strokes.get(id, brush) {
        crate::gallery_view::fill(painter, sample, &texture, 8, Color32::WHITE);
    }
    let name = match brush.missing_tip {
        Some(_) => format!("{} (no tip yet)", brush.name),
        None => brush.name.clone(),
    };
    let width = sample.left() - rect.left() - 14.0;
    let name = painter.layout_job(shortened(&name, 14.0, width));
    let at = pos2(rect.left() + 10.0, rect.center().y - name.size().y * 0.5);
    painter.galley(at, name, TEXT);
    response
}

pub(crate) fn paint_star(ui: &Ui, rect: Rect, on: bool, hovered: bool) {
    let (icon, color) = match (on, hovered) {
        (true, _) => (Icon::FullStar, ACCENT),
        (_, true) => (Icon::Star, TEXT),
        _ => (Icon::Star, TEXT.gamma_multiply(0.35)),
    };
    let rect = Rect::from_center_size(rect.center(), vec2(17.0, 17.0));
    icons::paint(ui.painter(), rect, icon, color);
}

pub(crate) fn heading_height(look: &Look) -> f32 {
    if look.tablet { 48.0 } else { 32.0 }
}

/// The name of a group, which folds it. Folders have a menu.
pub(crate) fn heading(
    ui: &mut Ui,
    app: &mut App,
    group: Group,
    count: usize,
    rect: Rect,
    rects: &mut Rects,
) {
    let folders = &app.shelf.groups().folders;
    let (icon, title, name, menu) = match group {
        Group::Favourites => (Icon::FullStar, "Favourites", "favourite brushes", ""),
        Group::Recent => (Icon::PutBack, "Used last", "recent brushes", ""),
        Group::Loose if folders.is_empty() => (Icon::Brush, "All brushes", "loose brushes", ""),
        Group::Loose => (Icon::Brush, "Other brushes", "loose brushes", ""),
        Group::Folder(i) => {
            let (name, menu) = FOLDERS.get(i).copied().unwrap_or_default();
            let title = folders.get(i).map_or("", |folder| &folder.name);
            (Icon::Folder, title, name, menu)
        }
    };
    let title = title.to_owned();
    let side = rect.height();
    let mut label = rect;
    if let Group::Folder(folder) = group {
        let button = rect.with_min_x(rect.right() - side);
        label.max.x = button.left();
        let id = ui.scope_id().with(("folder menu", folder));
        let button = ui.interact(button, id, Sense::click());
        if !menu.is_empty() {
            rects.insert(menu, button.rect);
        }
        if button.hovered() {
            ui.painter()
                .rect_filled(button.rect, CornerRadius::same(8), RAISED);
        }
        let dots = Rect::from_center_size(button.rect.center(), vec2(17.0, 17.0));
        icons::paint(ui.painter(), dots, Icon::More, TEXT);
        folder_menu(ui, app, folder, count, &button, rects);
        if is_renaming(ui, group) {
            name_field(ui, app, label, rects);
            return;
        }
    }
    let id = ui.scope_id().with(("brush heading", group));
    let response = ui.interact(label, id, Sense::click());
    if !name.is_empty() {
        rects.insert(name, label);
    }
    let open = app.shelf.is_open(group);
    if response.clicked() {
        app.shelf.fold(group, !open);
        ui.ctx().request_repaint();
    }
    let painter = ui.painter();
    if response.hovered() {
        painter.rect_filled(label, CornerRadius::same(8), RAISED);
    }
    let small = |x: f32, size: f32| {
        Rect::from_center_size(pos2(label.left() + x, label.center().y), vec2(size, size))
    };
    let arrow = if open { Icon::Down } else { Icon::Right };
    icons::paint(painter, small(12.0, 13.0), arrow, DIM);
    icons::paint(painter, small(32.0, 15.0), icon, DIM);
    let at = pos2(label.right() - 8.0, label.center().y);
    let font = FontId::proportional(12.5);
    let count = painter.text(at, Align2::RIGHT_CENTER, count.to_string(), font, DIM);
    let left = label.left() + 46.0;
    let text = painter.layout_job(shortened(&title, 14.0, count.left() - left - 8.0));
    let at = pos2(left, label.center().y - text.size().y * 0.5);
    painter.galley(at, text, TEXT);
}

fn folder_menu(
    ui: &Ui,
    app: &mut App,
    folder: usize,
    count: usize,
    button: &Response,
    rects: &mut Rects,
) {
    let look = look(ui);
    let sure_id = egui::Id::unique(("remove folder", folder));
    Popup::menu(button)
        // One of them asks again.
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            let mut entry = |ui: &mut Ui, name, text: &str| {
                let response = menu_entry(ui, &look, text, true);
                rects.insert(name, response.rect);
                response.clicked()
            };
            let last = app.shelf.groups().folders.len() - 1;
            if entry(ui, "rename folder", "Rename") {
                rename(ui, app, folder, Place::Heading);
                ui.close();
            }
            if folder > 0 && entry(ui, "folder up", "Move up") {
                app.shelf.move_folder(folder, true);
                ui.close();
            }
            if folder < last && entry(ui, "folder down", "Move down") {
                app.shelf.move_folder(folder, false);
                ui.close();
            }
            let text = if count > 0 {
                "Delete, keep the brushes"
            } else {
                "Delete"
            };
            if entry(ui, "remove folder", text) {
                app.shelf.remove_folder(folder);
                ui.close();
                return;
            }
            if count == 0 {
                return;
            }
            let sure = ui.data(|d| d.get_temp(sure_id)).unwrap_or(false);
            let text = match (sure, count) {
                (false, _) => "Delete with its brushes".into(),
                (true, 1) => "Sure? 1 brush will be gone".into(),
                (true, _) => format!("Sure? {count} brushes will be gone"),
            };
            let clicked = entry(ui, "remove folder and brushes", &text);
            let elsewhere = ui.input(|i| i.pointer.any_click()) && !clicked;
            ui.data_mut(|d| d.insert_temp(sure_id, sure != clicked && !elsewhere));
            if clicked && sure {
                let ids = app.shelf.groups().folders[folder].brushes.clone();
                app.shelf.remove_all(&ids);
                app.shelf.remove_folder(folder);
                ui.close();
            }
        });
}

fn menu_entry(ui: &mut Ui, look: &Look, text: &str, enabled: bool) -> Response {
    let width = if look.tablet { 240.0 } else { 200.0 };
    let button = egui::Button::selectable(false, (text, egui::Atom::grow()));
    ui.add_enabled(enabled, button.min_size(vec2(width, look.entry)))
}

/// Where the name of a folder is being typed.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Place {
    Heading,
    /// Below the menu that chooses a folder.
    Choice,
}

#[derive(Clone)]
struct Renaming {
    folder: usize,
    text: String,
    place: Place,
    /// It has the keyboard already.
    asked: bool,
}

fn renaming_id() -> egui::Id {
    egui::Id::unique("renaming folder")
}

fn rename(ui: &Ui, app: &App, folder: usize, place: Place) {
    let text = app.shelf.groups().folders[folder].name.clone();
    start_renaming(ui, folder, text, place);
}

/// An empty folder, whose name can be typed at once. Returns its number.
pub(crate) fn new_folder(ui: &Ui, app: &mut App, place: Place) -> usize {
    let folder = app.shelf.add_folder("New folder");
    start_renaming(ui, folder, String::new(), place);
    folder
}

fn start_renaming(ui: &Ui, folder: usize, text: String, place: Place) {
    let renaming = Renaming {
        folder,
        text,
        place,
        asked: false,
    };
    ui.data_mut(|d| d.insert_temp(renaming_id(), renaming));
    ui.ctx().request_repaint();
}

fn renaming(ui: &Ui, place: Place) -> Option<Renaming> {
    let renaming: Option<Renaming> = ui.data(|d| d.get_temp(renaming_id()));
    renaming.filter(|r| r.place == place)
}

pub(crate) fn is_renaming(ui: &Ui, group: Group) -> bool {
    renaming(ui, Place::Heading).is_some_and(|r| Group::Folder(r.folder) == group)
}

fn name_field(ui: &mut Ui, app: &mut App, rect: Rect, rects: &mut Rects) {
    let Some(place) = [Place::Heading, Place::Choice]
        .into_iter()
        .find(|place| renaming(ui, *place).is_some())
    else {
        return;
    };
    let Some(mut state) = renaming(ui, place) else {
        return;
    };
    let folders = &app.shelf.groups().folders;
    let hint = folders.get(state.folder).map_or("", |f| &f.name).to_owned();
    let margin = look(ui).field_margin.unwrap_or(vec2(8.0, 6.0));
    let id = renaming_id().with("field");
    let field = egui::TextEdit::singleline(&mut state.text)
        .id(id)
        .char_limit(40)
        .desired_width(rect.width())
        .hint_text(hint)
        .margin(margin);
    let response = ui
        .scope_builder(UiBuilder::new().max_rect(rect), |ui| ui.add(field))
        .inner;
    rects.insert("folder name", response.rect);
    if !state.asked {
        response.request_focus();
        ui.scroll_to_rect(rect, None);
        state.asked = true;
    }
    // At once, so that nothing gets lost however it ends.
    if response.changed() && !state.text.trim().is_empty() {
        app.shelf.rename_folder(state.folder, &state.text);
    }
    // Not only when it loses the keyboard: that may happen while the panel is closed.
    let done = !response.has_focus();
    ui.data_mut(|d| {
        if done {
            d.remove::<Renaming>(renaming_id());
        } else {
            d.insert_temp(renaming_id(), state);
        }
    });
}

/// Says in which folder the chosen brush is, and moves it.
pub(crate) fn folder_choice(ui: &mut Ui, app: &mut App, rects: &mut Rects) {
    let look = look(ui);
    let width = look.list.min(ui.available_width());
    let size = vec2(width, look.touch.max(32.0));
    let folder = app.shelf.groups().folder_of(app.shelf.id());
    if renaming(ui, Place::Choice).is_some_and(|r| Some(r.folder) == folder) {
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        name_field(ui, app, rect, rects);
        return;
    }
    let name = folder.map_or("none", |i| &app.shelf.groups().folders[i].name);
    let button = egui::Button::new(format!("Folder: {name}")).truncate();
    let button = ui.add(button.min_size(size));
    rects.insert("folder of brush", button.rect);
    let ids = [app.shelf.id()];
    move_menu(app, &look, &ids, &button, Place::Choice, rects);
}

/// Opens at `button` and puts brushes into a folder. Returns whether it did.
pub(crate) fn move_menu(
    app: &mut App,
    look: &Look,
    ids: &[BrushId],
    button: &Response,
    place: Place,
    rects: &mut Rects,
) -> bool {
    let mut moved = None;
    Popup::menu(button).show(|ui| {
        let folders = &app.shelf.groups().folders;
        let mut entries = |ui: &mut Ui| {
            for (i, folder) in folders.iter().enumerate() {
                if menu_entry(ui, look, &folder.name, true).clicked() {
                    moved = Some(Some(i));
                }
            }
        };
        ui.label(RichText::new("Move to").color(DIM));
        if folders.len() > 4 {
            let height = 4.0 * (look.entry + 8.0);
            list(ui, "brush folders", height, entries);
        } else {
            entries(ui);
        }
        let any = (ids.iter()).any(|id| app.shelf.groups().folder_of(*id).is_some());
        let response = menu_entry(ui, look, "No folder", any);
        rects.insert("no folder", response.rect);
        if response.clicked() {
            moved = Some(None);
        }
        let response = menu_entry(ui, look, "New folder...", true);
        rects.insert("new folder", response.rect);
        if response.clicked() {
            moved = Some(Some(new_folder(ui, app, place)));
        }
    });
    if let Some(folder) = moved {
        app.shelf.move_to(ids, folder);
        // Where they are now.
        if let Some(folder) = folder {
            app.shelf.fold(Group::Folder(folder), true);
        }
        button.ctx.request_repaint();
    }
    moved.is_some()
}
