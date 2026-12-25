use super::*;

#[tokio::test]
async fn undo_closes_an_opened_terminal_unless_it_is_busy() {
    for busy in [false, true] {
        let mut h = Harness::new();
        let before = h.geometry();
        h.ask("open a terminal").await;
        h.answer(">do terminal.toggle\nHere it is.").await;
        assert_eq!(h.geometry().len(), 2);
        // Let the shell settle, so that it is waiting for input.
        tokio::time::sleep(Duration::from_millis(400)).await;
        if busy {
            h.press(KeyCode::Esc, KeyModifiers::NONE).await;
            h.chars("sleep 30").await;
            h.press(KeyCode::Enter, KeyModifiers::NONE).await;
            tokio::time::sleep(Duration::from_millis(400)).await;
            h.guide_key().await;
        }
        h.short_key('u').await;
        assert_eq!(h.geometry(), before);
        assert_eq!(h.shows("busy terminal keeps running"), busy);
        let terminals = h.editor.buffer_manager.iter().filter(|b| b.terminal);
        assert_eq!(terminals.count(), usize::from(busy));
    }
}

/// Without room for another split, the new terminal takes the window of the other one.
#[tokio::test]
async fn undo_brings_back_the_terminal_that_a_new_one_covered() {
    for (command, runs) in [("echo first; exec cat", true), ("echo first", false)] {
        let mut h = Harness::new();
        h.event(Event::Resize(WIDTH as u16, 24)).await;
        h.run(Action::RunInTerminal(command.into())).await;
        let first = h.editor.current_buffer().id();
        h.until_terminal_is_busy(first, runs).await;
        let before = h.geometry();

        h.ask("open another terminal").await;
        h.answer(">do terminal.new\nHere it is.").await;
        assert_eq!(h.geometry(), before, "{command}");
        let second = h.editor.current_buffer().id();
        assert_ne!(second, first);
        assert!(h.shows("✓ New terminal"), "{:#?}", h.rows());
        tokio::time::sleep(Duration::from_millis(400)).await;
        h.until_terminal_is_busy(second, false).await;

        h.short_key('u').await;
        assert_eq!(h.editor.current_buffer().id(), first, "{command}");
        assert_eq!(h.geometry(), before, "{command}");
        assert_eq!(h.editor.terminal_is_busy(first), runs);
        let terminals = h.editor.buffer_manager.iter().filter(|b| b.terminal);
        assert_eq!(terminals.count(), 1, "{command}");
    }
}

/// The agent opens terminals of its own, also while a request can still be undone.
#[tokio::test]
async fn undo_never_ends_a_terminal_of_the_agent() {
    let mut h = Harness::new();
    h.ask("open a terminal").await;
    h.answer(">do terminal.toggle\nHere it is.").await;
    let id = h.editor.current_buffer().id();
    h.editor.terminals.pane_mut(id).unwrap().agent = Some(crate::editor::agent_watch::CommandKey {
        session: "conversation".into(),
        id: "tests".into(),
    });
    // At rest at its prompt, where one of the user's would be closed.
    tokio::time::sleep(Duration::from_millis(400)).await;
    h.short_key('u').await;
    assert_eq!(h.geometry().len(), 1);
    assert!(h.editor.terminals.pane(id).is_some());
}

#[tokio::test]
async fn edits_at_once_and_one_key_takes_all_of_it_back() {
    let (mut h, file) = with_code().await;
    let before = h.text(file);
    h.ask("comment out the main function").await;
    h.answer(">do cursor.go_to | main\n>do edit.comment all\nCommented out.")
        .await;
    assert!(
        h.text(file).contains("// fn main() {\n"),
        "{}",
        h.text(file)
    );
    assert!(h.text(file).contains("\n// }\n"));
    assert!(h.editor.current_dialog.is_none());
    assert!(h.shows("Commented out."));

    h.short_key('u').await;
    assert_eq!(h.text(file), before);
    assert!(h.terminal().focused);
    assert!(h.shows("Back as before"));
    assert!(!h.editor.guide_can_undo());
}

#[cfg(feature = "helix")]
#[tokio::test]
async fn an_edit_is_taken_back_with_helix_keys_too() {
    let (mut h, file) = with_code_in(helix()).await;
    let before = h.text(file);
    h.ask("comment out the main function").await;
    h.answer(">do cursor.go_to | main\n>do edit.comment all\nCommented out.")
        .await;
    assert!(h.text(file).contains("// fn main() {\n"), "{:#?}", h.rows());
    assert!(h.text(file).contains("\n// }\n"));

    h.short_key('u').await;
    assert_eq!(h.text(file), before);
    assert!(h.terminal().focused);
    assert!(h.shows("Back as before"));
}

/// The user's selection and their own typing survive a request and its undo.
#[cfg(feature = "helix")]
#[tokio::test]
async fn helix_selections_and_own_typing_survive_an_undone_edit() {
    let (mut h, file) = with_code_in(helix()).await;
    h.editor.focus_target(&FocusTarget::Window(WindowId(file)));
    h.chars("gg").await;
    h.chars("imine ").await;
    h.press(KeyCode::Esc, KeyModifiers::NONE).await;
    h.chars("wvw").await;
    let text = h.text(file);
    assert!(text.starts_with("mine // fn"), "{text}");
    let selected = h.editor.felix_active_selection().cloned();
    let mode = h.editor.mode;

    h.ask("comment out the main function").await;
    h.answer(">do cursor.go_to | main\n>do edit.comment all\nCommented out.")
        .await;
    assert_ne!(h.text(file), text);
    h.short_key('u').await;
    assert_eq!(h.text(file), text);
    h.press(KeyCode::Esc, KeyModifiers::NONE).await;
    assert_eq!(h.editor.felix_active_selection().cloned(), selected);
    assert_eq!(h.editor.mode, mode);

    // The user's own undo still reaches their own typing.
    h.press(KeyCode::Esc, KeyModifiers::NONE).await;
    h.chars("u").await;
    assert!(h.text(file).starts_with("// fn"), "{}", h.text(file));
}

/// A request in the middle of an insertion must not take the typed text back with it.
async fn typing_is_not_part_of_the_undo(h: Harness) {
    let (mut h, file) = with_code_in(h).await;
    h.editor.focus_target(&FocusTarget::Window(WindowId(file)));
    h.chars("gg").await;
    h.chars("imine ").await;
    let text = h.text(file);
    assert!(text.starts_with("mine // fn"), "{:.80}", text);
    h.ask("comment out the main function").await;
    h.answer(">do cursor.go_to | main\n>do edit.comment all\nCommented out.")
        .await;
    assert!(h.text(file).contains("// fn main() {\n"));
    h.short_key('u').await;
    assert!(h.text(file) == text, "{:.80}", h.text(file));

    // Their own undo then takes back their typing.
    h.press(KeyCode::Esc, KeyModifiers::NONE).await;
    h.chars("u").await;
    assert!(h.text(file).starts_with("// fn"), "{:.80}", h.text(file));
}

#[tokio::test]
async fn an_open_insertion_is_not_part_of_the_undo() {
    typing_is_not_part_of_the_undo(Harness::new()).await;
}

#[cfg(feature = "helix")]
#[tokio::test]
async fn an_open_helix_insertion_is_not_part_of_the_undo() {
    typing_is_not_part_of_the_undo(helix()).await;
}

#[tokio::test]
async fn an_edit_after_the_users_own_change_is_left_alone() {
    let (mut h, file) = with_code().await;
    h.ask("comment line 2").await;
    h.answer(">do cursor.go_to | 2\n>do edit.comment\nDone.")
        .await;
    assert!(h.editor.guide_can_undo());
    h.press(KeyCode::Esc, KeyModifiers::NONE).await;
    h.editor.focus_target(&FocusTarget::Window(WindowId(file)));
    h.run(Action::DeleteCurrentLine).await;
    let changed = h.text(file);
    h.guide_key().await;
    assert!(!h.editor.guide_can_undo());
    assert_eq!(h.text(file), changed);
}

#[tokio::test]
async fn finished_output_comes_back_too() {
    let mut h = Harness::new();
    h.run(Action::RunInTerminal("echo finished-output".into()))
        .await;
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(20)).await;
        h.editor.service_terminals(&mut h.screen).await.unwrap();
        h.settle().await;
        if h.shows("echo finished-output finished") {
            break;
        }
    }
    assert!(h.shows("echo finished-output finished"), "{:#?}", h.rows());
    let terminal = h.terminal().handle;
    h.ask("close the terminal").await;
    h.answer(&format!(">do window.close w{terminal}\nClosed."))
        .await;
    assert_eq!(h.geometry().len(), 1);
    h.editor.service_terminals(&mut h.screen).await.unwrap();
    h.short_key('u').await;
    assert_eq!(h.geometry().len(), 2);
    assert!(h.shows("finished-output"), "{:#?}", h.rows());
}

#[tokio::test]
async fn closing_all_other_windows_is_taken_back() {
    let (mut h, file) = with_code().await;
    h.run(Action::SplitVertical).await;
    h.settle().await;
    let before = h.geometry();
    assert_eq!(before.len(), 3);
    tokio::time::sleep(Duration::from_millis(400)).await;
    h.ask("keep only my file").await;
    h.answer(&format!(">do window.only w{file}\nDone.")).await;
    assert_eq!(h.geometry().len(), 1);
    h.short_key('u').await;
    assert_eq!(h.geometry(), before);
}

#[tokio::test]
async fn a_display_toggle_is_taken_back() {
    let mut h = Harness::new();
    let wrap = h.editor.window().wrap;
    h.ask("turn wrapping the other way round").await;
    h.answer(">do view.toggle_wrap\nDone.").await;
    assert_eq!(h.editor.window().wrap, !wrap);
    h.short_key('u').await;
    assert_eq!(h.editor.window().wrap, wrap);
}

#[tokio::test]
async fn undo_leaves_what_the_user_opened_and_arranged_since() {
    let (mut h, file) = with_code().await;
    h.ask("comment line 2").await;
    h.answer(">do cursor.go_to | 2\n>do edit.comment\nDone.")
        .await;
    h.press(KeyCode::Esc, KeyModifiers::NONE).await;
    // A terminal of their own, hidden again, and another size.
    h.run(Action::OpenTerminal).await;
    let own = h.editor.current_buffer().id();
    tokio::time::sleep(Duration::from_millis(400)).await;
    h.run(Action::CloseWindow).await;
    h.editor.focus_target(&FocusTarget::Window(WindowId(file)));
    h.run(Action::ResizeWindowDown(3)).await;
    h.settle().await;
    let arranged = h.geometry();
    h.guide_key().await;
    assert!(h.editor.guide_can_undo());
    h.short_key('u').await;
    assert!(h.shows("Back as before"), "{:#?}", h.rows());
    assert_eq!(h.geometry(), arranged);
    assert!(h.editor.terminals.pane(own).is_some());
}

#[tokio::test]
async fn undo_is_not_offered_when_the_text_cannot_go_back() {
    let (mut h, file) = with_code().await;
    h.editor.focus_target(&FocusTarget::Window(WindowId(file)));
    h.run(Action::DeleteCurrentLine).await;
    h.ask("undo that and comment this line instead").await;
    h.answer(">do edit.undo\n>do edit.comment\nDone.").await;
    assert!(!h.editor.guide_can_undo(), "{:#?}", h.rows());
}

#[tokio::test]
async fn an_option_that_the_user_switched_back_stays_so() {
    for id in [
        "view.toggle_wrap",
        "view.toggle_markdown_tables",
        "view.toggle_markdown_conceal",
        "view.toggle_markdown_extended_marks",
        "view.toggle_markdown_mermaid",
        "view.toggle_markdown_frontmatter",
        "view.toggle_markdown_math",
    ] {
        let markdown = || Buffer::new(Some("/private/place/a.md".into()), "text\n".into());
        let mut h = Harness::new();
        let index = h.editor.buffer_manager.add_buffer(markdown());
        h.editor
            .set_current_buffer(&mut h.screen, index)
            .await
            .unwrap();
        let window = h.editor.window_manager.active_stable_window_id().unwrap();
        h.ask("toggle").await;
        h.answer(&format!(">do {id}\n>do window.split_vertical\nDone."))
            .await;
        let action = h.editor.guide.catalog.command(id).unwrap().action.clone();
        let switched = h.editor.toggle_state(window, &action);
        assert!(switched.is_some(), "{id}");
        // The user's own.
        h.editor.focus_target(&FocusTarget::Window(window));
        h.run(action.clone()).await;
        let own = h.editor.toggle_state(window, &action);
        assert_ne!(own, switched, "{id}");
        h.short_key('u').await;
        assert_eq!(h.editor.toggle_state(window, &action), own, "{id}");

        // With nothing else to take back, there is nothing to offer.
        let mut h = Harness::new();
        let index = h.editor.buffer_manager.add_buffer(markdown());
        h.editor
            .set_current_buffer(&mut h.screen, index)
            .await
            .unwrap();
        h.ask("toggle").await;
        h.answer(&format!(">do {id}\nDone.")).await;
        assert!(h.editor.guide_can_undo(), "{id}");
        h.run(action).await;
        assert!(!h.editor.guide_can_undo(), "{id}");
    }
}

/// The edit can happen in a new window, which is gone afterwards.
#[tokio::test]
async fn undo_returns_to_the_place_that_the_user_left() {
    for steps in [
        ">do window.split_vertical\n>do edit.join 2",
        ">do window.split_vertical\n>do cursor.go_to | 5\n>do edit.join 2",
        ">do window.split_horizontal\n>do cursor.go_to | 1\n>do edit.join 2",
        ">do cursor.go_to | 1\n>do edit.join 2",
    ] {
        let mut h = Harness::new();
        let text = "one\ntwo\nthree\nfour\nfive\nsix\nseven\n";
        h.show("/private/place/a.txt", text).await;
        h.run(Action::MoveTo(3, 3)).await;
        let (window, before) = (h.active(), h.geometry());
        let place = h.editor.guide_place();
        assert_eq!((place.2, place.3), (2, 3));
        h.ask("x").await;
        h.answer(&format!("{steps}\nDone.")).await;
        assert_ne!(h.text(window), text, "{:#?}", h.rows());
        h.short_key('u').await;
        assert_eq!(h.text(window), text, "{steps}: {:#?}", h.rows());
        assert_eq!(h.geometry(), before, "{steps}");
        assert_eq!(h.editor.guide_place(), place, "{steps}");
    }
}

/// Someone else added lines above since. Going back means the line and not its number.
#[tokio::test]
async fn undo_finds_the_line_again_that_the_user_left() {
    let text = "one\ntwo\nthree\nfour\nfive\nsix\n";
    let mut h = Harness::new();
    h.show("/private/place/a.txt", text).await;
    let file = h.active();
    h.run(Action::MoveTo(2, 4)).await;
    h.ask("x").await;
    h.answer(">do cursor.go_to | 1\nDone.").await;
    h.run(Action::InsertString("a\nb\n".into())).await;
    h.short_key('u').await;
    assert_eq!(h.editor.current_line_contents().unwrap(), "four\n");
    assert_eq!(h.editor.window().cx, 2);
    assert!(h.text(file).starts_with("a\nb\n"));

    // The same for a window that was closed in between.
    h.run(Action::SplitVertical).await;
    let other = h.active();
    h.show("/private/place/b.txt", "other\n").await;
    h.ask("x").await;
    h.answer(&format!(">do window.close w{file}\nDone.")).await;
    assert_eq!(h.active(), other);
    let index = h
        .editor
        .buffer_manager
        .iter()
        .position(|b| b.name().ends_with("a.txt"));
    h.editor.buffer_manager[index.unwrap()].insert_str(0, 0, "c\nd\n");
    h.short_key('u').await;
    let window = h.editor.window_manager.window(WindowId(file)).unwrap();
    let back = h.editor.buffer_manager[window.buffer_index].get(window.cursor_line());
    assert_eq!(back.unwrap(), "four\n", "{:#?}", h.rows());
}

impl Harness {
    /// Part of an answer that goes on.
    async fn begin_answer(&mut self, text: &str) {
        let turn = self.editor.guide.request.turn;
        self.stream(turn, text).await;
    }

    fn is_answering(&self) -> bool {
        self.editor.guide.request.is_running()
    }
}

#[tokio::test]
async fn u_stops_a_running_answer_and_takes_back_its_steps() {
    let mut h = Harness::new();
    let before = h.geometry();
    h.ask("split this").await;
    assert!(!h.shows("u undo"), "{:#?}", h.rows());
    h.begin_answer(">do window.split_vertical\n>do view.disable_wrap\nDo")
        .await;
    assert_eq!(h.geometry().len(), 2);
    assert!(h.shows("Ctrl+c stop · u undo"), "{:#?}", h.rows());

    h.short_key('u').await;
    assert!(!h.is_answering());
    assert!(matches!(h.speaker.say.try_recv(), Ok(Say::Stop)));
    assert_eq!(h.geometry(), before);
    assert!(h.editor.window().wrap);
    assert!(h.shows("Back as before"), "{:#?}", h.rows());
    assert!(!h.shows("Stopped."), "{:#?}", h.rows());

    // The model had already written more.
    h.answer("ne.\n>do window.split_vertical\n>do panel.layout_reset\nSplit.")
        .await;
    assert_eq!(h.geometry(), before);
    assert!(!h.editor.guide.consent.has_steps());
    assert!(h.shows("Back as before"), "{:#?}", h.rows());
    assert!(!h.shows("Split."), "{:#?}", h.rows());
}

/// Between `u` and the next letter nothing starts that the undo could miss.
#[tokio::test]
async fn steps_wait_until_it_is_certain_what_u_means() {
    for word in [true, false] {
        let mut h = Harness::new();
        let before = h.geometry();
        h.ask("split this").await;
        h.begin_answer(">do window.split_vertical\n").await;
        h.chars("u").await;
        let held = h.editor.guide.keys.held.as_mut().unwrap();
        held.pressed += Duration::from_secs(60);
        h.answer(">do view.disable_wrap\n>do panel.layout_reset\nDone.")
            .await;
        assert!(h.editor.window().wrap);
        assert!(!h.editor.guide.consent.has_steps());

        if word {
            h.chars("se tabs").await;
            assert!(h.shows("› use tabs"), "{:#?}", h.rows());
            assert_eq!(h.geometry().len(), 2);
            assert!(!h.editor.window().wrap);
            assert!(h.editor.guide.consent.has_steps());
            assert!(h.speaker.say.try_recv().is_err(), "nothing was stopped");
        } else {
            let held = h.editor.guide.keys.held.as_mut().unwrap();
            held.pressed = Instant::now() - KEY_OR_WORD;
            h.settle().await;
            h.settle().await;
            assert_eq!(h.geometry(), before);
            assert!(h.editor.window().wrap);
            assert!(!h.editor.guide.consent.has_steps());
        }
    }
}

#[tokio::test]
async fn u_in_a_running_answer_leaves_the_request_before_alone() {
    let mut h = Harness::new();
    h.ask("split this").await;
    h.answer(">do window.split_vertical\nDone.").await;
    assert!(h.shows("u undo"), "{:#?}", h.rows());
    h.ask("why?").await;
    h.begin_answer("Because").await;
    assert!(!h.shows("u undo"), "{:#?}", h.rows());
    h.short_key('u').await;
    assert!(h.shows("› u"), "{:#?}", h.rows());
    assert!(h.is_answering());
    assert_eq!(h.geometry().len(), 2);
}

#[tokio::test]
async fn u_does_not_skip_or_answer_a_question() {
    let mut h = Harness::new();
    h.ask("split this and reset the panels").await;
    h.begin_answer(">do window.split_vertical\n>do panel.layout_reset\nDo")
        .await;
    assert!(h.editor.guide.consent.has_steps());
    assert!(!h.shows("u undo"), "{:#?}", h.rows());
    h.short_key('u').await;
    assert!(h.shows("› u"), "{:#?}", h.rows());
    assert!(h.is_answering() && h.editor.guide.consent.has_steps());

    // The question comes as always, and `u` is no answer to it.
    h.press(KeyCode::Backspace, KeyModifiers::NONE).await;
    h.answer("ne.").await;
    h.pause(TYPING_PAUSE).await;
    assert!(h.editor.guide.consent.asking.is_some(), "{:#?}", h.rows());
    h.pause(Duration::from_millis(400)).await;
    h.short_key('u').await;
    assert!(h.editor.guide.consent.asking.is_some(), "{:#?}", h.rows());
    assert_eq!(h.geometry().len(), 2);
}

#[tokio::test]
async fn u_waits_for_a_late_result_of_a_running_answer() {
    let mut h = Harness::new();
    let file = h.editor.window().id.0;
    let before = h.text(file);
    h.set_action("lsp.format", Action::Refresh);
    h.expect_formatting(7);
    h.ask("turn wrapping off and format this").await;
    h.begin_answer(">do view.disable_wrap\n>do lsp.format\nDo")
        .await;
    assert!(h.editor.guide.late.is_some(), "{:#?}", h.rows());
    assert!(!h.shows("u undo"), "{:#?}", h.rows());
    h.short_key('u').await;
    assert!(h.shows("› u"), "{:#?}", h.rows());
    assert!(h.is_answering() && h.editor.guide.late.is_some());
    assert!(!h.editor.window().wrap);

    // Stands in for the edits that the language server sends.
    h.press(KeyCode::Backspace, KeyModifiers::NONE).await;
    h.editor.pending_lsp_edit_requests.clear();
    h.run(Action::JoinLines(2)).await;
    h.settle().await;
    assert!(h.is_answering() && h.text(file) != before);
    assert!(h.shows("u undo"), "{:#?}", h.rows());
    h.short_key('u').await;
    assert_eq!(h.text(file), before);
    assert!(h.editor.window().wrap && !h.is_answering());
}

#[tokio::test]
async fn u_waits_for_a_search_of_a_running_answer() {
    let mut h = Harness::new();
    h.ask("turn wrapping off and go to no_such_name").await;
    let turn = h.editor.guide.request.turn;
    let text = ">do view.disable_wrap\n>do cursor.go_to | no_such_name in no_such_file\n".into();
    h.speaker.heard.send(Heard::Text { turn, text }).unwrap();
    h.editor
        .service_guide(&mut h.screen, &mut h.runtime)
        .await
        .unwrap();
    assert!(h.editor.guide.search.is_some());
    assert!(h.editor.guide_can_undo() && !h.editor.undo_is_offered());
    h.settle().await;
    assert!(h.is_answering() && h.editor.undo_is_offered());
}
