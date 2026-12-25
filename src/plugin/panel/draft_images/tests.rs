use crossterm::event::KeyEvent;

use super::*;
use crate::editing::Mode;

const WIDTH: usize = 100;
const HEIGHT: usize = 30;

fn manager() -> PanelManager {
    let mut manager = PanelManager::default();
    manager.create_text_panel(
        "agent".into(),
        PanelConfig {
            side: PanelSide::Right,
            width: 40,
            composer: Some(TextPanelComposerConfig {
                placeholder: "Ask".into(),
                rows: 3,
            }),
            ..PanelConfig::default()
        },
    );
    manager.focus_text_panel_composer("agent");
    manager
}

fn press(manager: &mut PanelManager, code: KeyCode, modifiers: KeyModifiers) {
    manager.handle_focused_text_input(&Event::Key(KeyEvent::new(code, modifiers)), WIDTH);
}

fn draft(manager: &PanelManager) -> String {
    manager.draft("agent").unwrap()
}

fn type_text(manager: &mut PanelManager, text: &str) {
    for character in text.chars() {
        press(manager, KeyCode::Char(character), KeyModifiers::NONE);
    }
}

#[test]
fn an_attached_image_stands_apart_from_the_words_around_it() {
    let mut manager = manager();
    type_text(&mut manager, "see");
    assert!(manager.attach_image("agent", "/a.png".into()));
    assert!(manager.attach_image("agent", "/b.png".into()));
    type_text(&mut manager, "ok");
    assert_eq!(draft(&manager), "see [Image #1] [Image #2] ok");
}

#[test]
fn one_key_deletes_a_whole_reference_and_undo_brings_it_back() {
    for (code, back) in [(KeyCode::Backspace, 1), (KeyCode::Delete, 6)] {
        let mut manager = manager();
        manager.attach_image("agent", "/a.png".into());
        for _ in 0..back {
            press(&mut manager, KeyCode::Left, KeyModifiers::NONE);
        }
        press(&mut manager, code, KeyModifiers::NONE);
        assert_eq!(draft(&manager), " ", "{code:?}");

        press(&mut manager, KeyCode::Esc, KeyModifiers::NONE);
        type_text(&mut manager, "u");
        assert_eq!(draft(&manager), "[Image #1] ", "{code:?}");
    }
}

#[test]
fn deleting_a_word_leaves_no_piece_of_a_reference() {
    let mut manager = manager();
    type_text(&mut manager, "look");
    manager.attach_image("agent", "/a.png".into());
    press(&mut manager, KeyCode::Char('w'), KeyModifiers::CONTROL);
    if draft(&manager).contains("Image") {
        // Ctrl-W belongs to the panel, so use the key for the previous word.
        press(&mut manager, KeyCode::Backspace, KeyModifiers::ALT);
    }
    assert_eq!(draft(&manager).trim_end(), "look");

    // One undo brings back the word and the rest of the reference.
    press(&mut manager, KeyCode::Esc, KeyModifiers::NONE);
    type_text(&mut manager, "u");
    assert_eq!(draft(&manager), "look [Image #1] ");
    // The same for an edit in Normal mode, and redo takes both away again.
    type_text(&mut manager, "$db");
    assert!(!draft(&manager).contains("Image"), "{}", draft(&manager));
    type_text(&mut manager, "u");
    assert_eq!(draft(&manager), "look [Image #1] ");
    press(&mut manager, KeyCode::Char('r'), KeyModifiers::CONTROL);
    assert!(!draft(&manager).contains("Image"), "{}", draft(&manager));
}

#[test]
fn a_reference_that_red_does_not_know_is_ordinary_text() {
    let mut manager = manager();
    type_text(&mut manager, "[Image #4]");
    press(&mut manager, KeyCode::Backspace, KeyModifiers::NONE);
    assert_eq!(draft(&manager), "[Image #4");
}

#[test]
fn image_rows_move_the_draft_down_and_give_way_in_a_short_panel() {
    let mut manager = manager();
    let cursor = |manager: &PanelManager, height| {
        manager
            .focused_text_panel_cursor_position(WIDTH, height)
            .unwrap()
    };
    let (column, row) = cursor(&manager, HEIGHT);
    assert_eq!(manager.draft_image_area("agent", WIDTH, HEIGHT), None);
    manager.set_draft_image_rows("agent", 3);
    let area = manager.draft_image_area("agent", WIDTH, HEIGHT).unwrap();
    assert_eq!(area.rows, 3);
    assert_eq!(
        cursor(&manager, HEIGHT),
        (column, row),
        "the panel grows up"
    );
    assert_eq!(area.y + area.rows, row);
    assert_eq!(area.x + 2, column);

    let short = 10;
    assert_eq!(manager.draft_image_area("agent", WIDTH, short), None);
    manager.set_draft_image_rows("agent", 0);
    let without = cursor(&manager, short);
    manager.set_draft_image_rows("agent", 3);
    assert_eq!(cursor(&manager, short), without);
}

#[test]
fn a_saved_draft_keeps_its_images() {
    let mut manager = manager();
    manager.attach_image("agent", "/a.png".into());
    let saved = serde_json::to_string(&manager.snapshot(WIDTH)).unwrap();
    let mut restored = PanelManager::default();
    restored.stage_restore(serde_json::from_str(&saved).unwrap());
    let images = restored.images().in_text("[Image #1]");
    assert_eq!(images[0].file, std::path::Path::new("/a.png"));

    let old: PanelManagerSnapshot = serde_json::from_str("{}").unwrap();
    assert_eq!(old, PanelManagerSnapshot::default());
}

#[test]
fn a_picker_and_a_history_search_take_no_images() {
    let mut manager = manager();
    assert_eq!(manager.focused_draft_mode("agent"), Some(Mode::Insert));
    press(&mut manager, KeyCode::Char('r'), KeyModifiers::CONTROL);
    assert_eq!(manager.focused_draft_mode("agent"), None);
}
