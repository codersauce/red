use super::*;

#[tokio::test]
async fn escape_leaves_cursor_focus_and_mode_as_they_were() {
    let mut h = Harness::new();
    h.press(KeyCode::Char('j'), KeyModifiers::NONE).await;
    h.press(KeyCode::Char('i'), KeyModifiers::NONE).await;
    let cursor = h.editor.surface_cursor_position();
    h.guide_key().await;
    assert!(
        h.shows("“open a terminal beside my file”"),
        "{:#?}",
        h.rows()
    );
    assert_ne!(h.editor.render_cursor_position(), cursor);
    h.chars("jjx").await;
    h.press(KeyCode::Esc, KeyModifiers::NONE).await;
    assert!(!h.editor.guide_is_open());
    assert_eq!(h.editor.mode, Mode::Insert);
    assert_eq!(h.editor.render_cursor_position(), cursor);
    assert_eq!(
        h.editor.current_buffer().contents(),
        "private text\nsecond\n"
    );

    h.press(KeyCode::Esc, KeyModifiers::NONE).await;
    h.run(Action::ToggleTerminal).await;
    h.guide_key().await;
    assert!(h.shows("TERMINAL"), "the mode does not change");
    h.press(KeyCode::Esc, KeyModifiers::NONE).await;
    assert!(h.editor.focused_terminal().is_some());
}

#[tokio::test]
async fn a_word_that_starts_with_u_is_not_an_undo() {
    let mut h = Harness::new();
    h.run(Action::ToggleTerminal).await;
    h.settle().await;
    let id = h.terminal().handle;
    h.ask("move it").await;
    h.answer(&format!(">do window.move_to_right w{id}\nDone."))
        .await;
    let moved = h.geometry();
    let asked = h.ask("use tabs").await;
    assert!(asked.ends_with("<user>use tabs</user>"), "{asked}");
    assert!(asked.contains("<last_request_result>"), "{asked}");
    assert_eq!(h.geometry(), moved);
}

#[tokio::test]
async fn a_menu_takes_the_keyboard_and_gives_it_back() {
    let mut h = Harness::new();
    h.ask("which commands are there for windows?").await;
    h.answer(">do editor.command_palette | balance\n>point menu:window.balance | this one\nHere.")
        .await;
    assert!(!h.editor.guide_has_keyboard());
    assert!(h.shows("Alt-g") && h.shows("back here"), "{:#?}", h.rows());
    assert!(h.shows("this one"), "{:#?}", h.rows());
    assert!(h.shows("Balance windows"), "the entry stays visible");
    h.press(KeyCode::Esc, KeyModifiers::NONE).await;
    assert!(h.editor.current_dialog.is_none());
    assert!(h.editor.guide_has_keyboard());
}

#[tokio::test]
async fn f1_opens_the_shortcuts_and_comes_back() {
    let mut h = Harness::new();
    h.guide_key().await;
    h.press(KeyCode::F(1), KeyModifiers::NONE).await;
    assert!(h.editor.keyboard_shortcuts.is_some());
    assert!(!h.editor.guide_has_keyboard());
    while h.editor.keyboard_shortcuts.is_some() {
        h.press(KeyCode::Esc, KeyModifiers::NONE).await;
    }
    assert!(h.editor.guide_has_keyboard());
}

#[tokio::test]
async fn the_guide_key_closes_a_menu_that_the_guide_opened() {
    let mut h = Harness::new();
    h.ask("which commands are there?").await;
    h.answer(">do editor.command_palette | window\nHere.").await;
    h.guide_key().await;
    assert!(h.editor.current_dialog.is_none());
    assert!(h.editor.guide_has_keyboard());
}

#[tokio::test]
async fn a_dialog_of_the_users_is_not_replaced() {
    let mut h = Harness::new();
    h.run(Action::CommandPalette).await;
    assert!(h.editor.current_dialog.is_some());
    h.ask("show me my open files").await;
    h.answer(">do buffer.list\nHere.").await;
    assert!(h.shows("Close what is open"), "{:#?}", h.rows());
    h.press(KeyCode::Esc, KeyModifiers::NONE).await;
    assert!(h.editor.current_dialog.is_some());
}

#[tokio::test]
async fn a_screen_without_room_keeps_the_keyboard_in_the_editor() {
    let mut h = Harness::new();
    h.guide_key().await;
    assert!(h.editor.guide_has_keyboard());
    h.event(Event::Resize(20, 6)).await;
    h.settle().await;
    assert!(!h.editor.guide_has_keyboard());
    h.guide_key().await;
    assert!(!h.editor.guide_has_keyboard());
}

#[tokio::test]
async fn the_users_own_use_of_the_key_comes_first() {
    let own = || KeyAction::Single(Action::JoinLines(2));
    let mut h = Harness::with_config(|config| {
        config.keys.insert.insert("Alt-g".into(), own());
    });
    h.chars("i").await;
    h.guide_key().await;
    assert!(!h.editor.guide_is_open());
    let file = h.editor.window().id.0;
    assert_eq!(h.text(file).lines().count(), 1, "{}", h.text(file));
    h.press(KeyCode::Esc, KeyModifiers::NONE).await;
    h.guide_key().await;
    assert!(h.editor.guide_is_open());

    // Without AI the program in a terminal gets the key.
    for disable_ai in [false, true] {
        let mut h = Harness::with_config(|config| config.disable_ai = disable_ai);
        h.run(Action::ToggleTerminal).await;
        h.guide_key().await;
        assert_eq!(h.editor.guide_is_open(), !disable_ai);
    }
}

#[tokio::test]
async fn the_user_resizes_with_the_keys_that_flare_would_take() {
    for in_terminal in [false, true] {
        let (mut h, file) = with_code().await;
        if !in_terminal {
            h.editor.focus_target(&FocusTarget::Window(WindowId(file)));
        }
        let size = |h: &Harness| {
            let id = h.editor.window_manager.active_stable_window_id().unwrap();
            h.editor.window_manager.window(id).unwrap().size
        };
        let before = size(&h);
        // A command that asks has to wait until the user is done.
        h.ask("let me resize this and reset the panels").await;
        h.answer(">do window.resize_mode\n>do panel.layout_reset\nUse the arrow keys.")
            .await;
        assert!(!h.editor.guide_has_keyboard(), "{:#?}", h.rows());
        assert!(h.editor.guide.consent.asking.is_none(), "{:#?}", h.rows());
        h.press(KeyCode::Up, KeyModifiers::NONE).await;
        h.chars("k").await;
        assert_eq!(size(&h).1.abs_diff(before.1), 2, "{in_terminal}");
        assert!(!h.editor.guide_has_keyboard());

        // Enter ends it, and Flare goes on.
        h.press(KeyCode::Enter, KeyModifiers::NONE).await;
        assert!(h.editor.pane_resize_mode.is_none());
        assert!(h.editor.guide.consent.asking.is_some(), "{:#?}", h.rows());
        h.press(KeyCode::Esc, KeyModifiers::NONE).await;
        assert!(h.editor.guide_has_keyboard());

        // The guide's own key ends it too.
        h.ask("resize again").await;
        h.answer(">do window.resize_mode\nUse the arrow keys.")
            .await;
        assert!(!h.editor.guide_has_keyboard());
        h.guide_key().await;
        assert!(h.editor.pane_resize_mode.is_none());
        assert!(h.editor.guide_has_keyboard());
    }
}

/// A busy editor reads the letters of a word later than they were typed.
#[tokio::test]
async fn a_slow_editor_does_not_take_a_word_for_undo() {
    let mut h = Harness::new();
    h.ask("split").await;
    h.answer(">do window.split_vertical\nDone.").await;
    let split = h.geometry();
    h.chars("u").await;
    h.editor.guide.keys.held.as_mut().unwrap().pressed -= Duration::from_secs(5);
    h.settle().await;
    // The next letter was there all along.
    h.chars("se tabs").await;
    h.settle().await;
    assert_eq!(h.geometry(), split);
    assert!(h.shows("› use tabs"), "{:#?}", h.rows());
}
