//! What belongs to different features, but is on the screen or under the fingers at once.

use super::*;
use crate::{LayerOp, SelectionOp};

/// As Windows sends them, with what they do elsewhere.
fn shortcut(action: Action) -> KeyPress {
    KeyPress {
        action: Some(action),
        ..Default::default()
    }
}

fn special(key: EditKey, action: Option<Action>) -> KeyPress {
    KeyPress {
        key: Some(key),
        action,
        ..Default::default()
    }
}

fn writing(folder: &Folder) -> Engine {
    let mut e = desktop(folder);
    e.input(tool());
    e.settle();
    e.tap_canvas(500.0, 300.0);
    e.type_text("Fox");
    e
}

fn words(e: &Engine) -> &str {
    let texting = e.app.texting().expect("the text is still being written");
    &texting.block.content
}

#[test]
fn shortcuts_stay_in_the_text() {
    let folder = folder("shortcuts");
    let mut e = writing(&folder);
    for action in [
        Action::Selection(SelectionOp::Nothing),
        Action::Selection(SelectionOp::Invert),
        Action::UseTool(ToolMode::Adjust),
        Action::Selection(SelectionOp::All),
    ] {
        e.key(shortcut(action));
        e.settle();
        assert_eq!(words(&e), "Fox", "{action:?}");
        assert!(!e.app.has_selection);
    }
    // Ctrl+A was the last one.
    e.type_text("Hare");
    assert_eq!(words(&e), "Hare");
    // Also after pressing a button beside it.
    e.click("text bold");
    e.key(shortcut(Action::Selection(SelectionOp::All)));
    e.settle();
    assert!(!e.app.has_selection);
    e.type_text("Fox");
    e.click("text bold");
    let erases = Action::Selection(SelectionOp::Erase);
    e.key(special(EditKey::Left, None));
    e.key(special(EditKey::Delete, Some(erases)));
    e.settle();
    assert_eq!(words(&e), "Fo");
    e.click("text bold");
    e.key(special(EditKey::Backspace, None));
    e.settle();
    assert_eq!(words(&e), "F");
}

#[test]
fn escape_loses_no_words_on_a_computer() {
    let folder = folder("no-loss");
    let mut e = writing(&folder);
    let escape = special(EditKey::Escape, Some(Action::Abandon));
    e.click("text font");
    e.click("search fonts");
    // Out of the field, back from the fonts, and then the text is done.
    e.key(escape);
    e.settle();
    assert_eq!(words(&e), "Fox");
    e.key(escape);
    e.settle();
    assert_eq!(words(&e), "Fox");
    assert!(e.ui.find("text done").is_some());
    e.key(escape);
    e.settle();
    assert!(e.app.texting().is_none());
    assert_eq!(e.text().expect("it is kept").content, "Fox");
}

#[test]
fn panels_open_where_they_stay() {
    let folder = folder("places");
    for size in [(640, 360), (900, 480)] {
        let mut e = screen(&folder, Interface::Tablet, size, Hand::Right);
        for panel in ["menu", "tools", "brush", "color", "layers"] {
            // Without waiting for anything else that is drawn later.
            let pos = e.ui.find(panel).unwrap();
            e.send(Tool::Mouse, Phase::Down, pos);
            e.send(Tool::Mouse, Phase::Up, pos);
            e.step();
            let top = e.ui.rects["close panel"].top();
            let tag = e.ui.rects["menu"].bottom();
            assert!(top > tag, "{size:?} {panel}: {top} is above {tag}");
            e.click("close panel");
        }
        e.app.set_mode(ToolMode::Text);
        e.settle();
        e.app.text_found(Vec2::new(500.0, 300.0), None);
        e.ui.invalidate();
        e.step();
        let tag = e.ui.rects["menu"].bottom();
        assert!(e.ui.rects["text done"].top() > tag, "{size:?}");
    }
}

#[test]
fn texts_are_not_said_to_go_on_the_mask() {
    let folder = folder("mask-bar");
    let mut e = desktop(&folder);
    e.app.layer(LayerOp::AddMask);
    e.settle();
    assert!(e.ui.find("mask done").is_some());
    // They get a layer of their own.
    e.app.set_mode(ToolMode::Text);
    e.ui.invalidate();
    e.settle();
    assert!(e.ui.find("mask done").is_none() && e.ui.find("text hint").is_some());
}

#[test]
fn all_sliders_for_strokes_can_be_reached() {
    let folder = folder("sliders");
    for size in [(640, 360), (900, 480)] {
        let mut e = screen(&folder, Interface::Tablet, size, Hand::Right);
        e.ui.open = Some(crate::ui::Panel::Stroke);
        e.ui.invalidate();
        e.settle();
        let pos = e.ui.find("size slider").unwrap();
        for _ in 0..12 {
            e.input(InputEvent::Wheel {
                pos,
                steps: -1.0,
                rotate: false,
            });
            e.step();
        }
        e.settle();
        let slider = e.ui.rects["stabilizer slider"];
        assert!(slider.bottom() <= size.1 as f32, "{size:?}: {slider:?}");
    }
}

#[test]
fn escape_closes_an_open_menu_first() {
    let folder = folder("escape-menu");
    let mut e = desktop(&folder);
    e.app.set_mode(ToolMode::Crop);
    e.click("layers");
    e.click("blend");
    let escape = special(EditKey::Escape, Some(Action::Abandon));
    assert!(e.ui.has_popup());
    e.key(escape);
    assert!(!e.ui.has_popup());
    assert!(e.app.crop().is_some(), "nobody gave that up");
    e.key(escape);
    assert!(e.app.crop().is_none());
}

#[test]
fn shortcuts_wait_for_the_question_about_saving() {
    let folder = folder("asking");
    let mut e = desktop(&folder);
    e.app.selection(SelectionOp::All);
    e.settle();
    e.ui.ask_before(crate::Leave::Quit);
    e.settle();
    let erases = Action::Selection(SelectionOp::Erase);
    e.key(special(EditKey::Delete, Some(erases)));
    e.key(shortcut(Action::Selection(SelectionOp::Nothing)));
    assert!(e.app.has_selection, "the artwork behind it stays as it is");
    e.key(special(EditKey::Escape, Some(Action::Abandon)));
    assert!(!e.ui.is_asking());
}

#[test]
fn tab_does_not_hide_the_editor() {
    let folder = folder("tab");
    let mut e = writing(&folder);
    for _ in 0..3 {
        e.key(special(EditKey::Tab, Some(Action::ToggleUi)));
        e.settle();
        assert!(e.app.show_ui && e.ui.find("text done").is_some());
    }
    e.type_text("es");
    assert_eq!(words(&e), "Foxes");
}

#[test]
fn the_bar_of_a_tool_is_beside_the_panels_of_a_small_window() {
    let folder = folder("beside");
    let mut e = screen(&folder, Interface::Desktop, (900, 600), Hand::Right);
    e.app.layer(LayerOp::AddMask);
    e.app.selection(SelectionOp::All);
    e.settle();
    for panel in ["menu", "tools", "brush"] {
        e.click(panel);
        let bar = e.ui.rects["tool bar"];
        assert!(bar.left() > 12.0 + 272.0 + 18.0, "{panel}: {bar}");
        assert!(bar.right() <= 900.0, "{panel}: {bar}");
        e.click(panel);
        assert!((e.ui.rects["tool bar"].center().x - 450.0).abs() < 1.0);
    }
}

#[test]
fn the_name_of_the_brush_that_smudges_has_the_room_it_needs() {
    let folder = folder("smudge-name");
    let mut e = desktop(&folder);
    e.app.set_mode(ToolMode::Smudge);
    e.ui.invalidate();
    e.settle();
    let width = |e: &Engine| e.ui.rects["smear brush"].width();
    let before = width(&e);
    e.app.active_brush_mut().name = "Soft pastel on very rough paper".into();
    e.ui.invalidate();
    e.settle();
    assert!(width(&e) > before + 40.0, "{} {before}", width(&e));
    e.app.active_brush_mut().name = "Smudge".into();
    e.ui.invalidate();
    e.settle();
    assert!((e.ui.rects["tool bar"].width() - before - 18.0).abs() < 2.0);
}
