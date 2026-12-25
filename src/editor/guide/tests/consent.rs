use super::*;

#[tokio::test]
async fn saves_only_after_one_key_and_says_what_happened() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("notes.txt");
    std::fs::write(&path, "one\ntwo\n").unwrap();
    let mut h = Harness::new();
    h.run(Action::OpenFile(path.to_string_lossy().into_owned()))
        .await;
    h.settle().await;
    let on_disk = || std::fs::read_to_string(&path).unwrap();

    for accept in [false, true] {
        h.ask("join the first two lines and save").await;
        h.answer(">do edit.join 2\n>do file.save\nJoined and saved it.")
            .await;
        assert_eq!(on_disk(), "one\ntwo\n");
        assert!(h.editor.current_dialog.is_some());
        assert!(h.shows("Save file: notes.txt"), "{:#?}", h.rows());
        assert!(!h.shows("Joined and saved it"), "{:#?}", h.rows());
        if accept {
            h.say_yes().await;
            assert_eq!(on_disk(), "one two\n");
            assert!(h.shows("✓ Save file: notes.txt"), "{:#?}", h.rows());
            assert!(!h.editor.guide_can_undo());
        } else {
            h.press(KeyCode::Esc, KeyModifiers::NONE).await;
            assert_eq!(on_disk(), "one\ntwo\n");
            assert!(h.shows("Not done: Save"), "{:#?}", h.rows());
            assert!(h.editor.guide_has_keyboard());
            h.short_key('u').await;
        }
    }
}

#[tokio::test]
async fn closing_a_terminal_asks_only_while_something_runs_in_it() {
    for busy in [false, true] {
        let (mut h, file) = with_code().await;
        let terminal = h.terminal().handle;
        let before = h.geometry();
        // Let the shell settle, so that it is waiting for input.
        tokio::time::sleep(Duration::from_millis(400)).await;
        if busy {
            h.chars("sleep 30").await;
            h.press(KeyCode::Enter, KeyModifiers::NONE).await;
            tokio::time::sleep(Duration::from_millis(400)).await;
        }
        h.editor.focus_target(&FocusTarget::Window(WindowId(file)));
        h.ask("close the terminal").await;
        h.answer(&format!(">do window.close w{terminal}\nClosed it."))
            .await;
        assert_eq!(h.editor.current_dialog.is_some(), busy);
        if busy {
            assert_eq!(h.geometry().len(), 2);
            assert!(h.shows("Still running"), "{:#?}", h.rows());
            assert!(!h.shows("Closed it."), "{:#?}", h.rows());
            // A key that was already on its way does not answer.
            h.press(KeyCode::Char('y'), KeyModifiers::NONE).await;
            assert_eq!(h.geometry().len(), 2);
            // Nor does holding it down.
            tokio::time::sleep(Duration::from_millis(400)).await;
            h.say_yes().await;
        }
        assert_eq!(h.geometry().len(), 1);
        assert_eq!(h.editor.window().id.0, file);
        assert!(h.shows("✓ Close window: @shell"), "{:#?}", h.rows());
        assert!(h.editor.guide_has_keyboard());

        // The same terminal comes back, with whatever runs in it.
        h.short_key('u').await;
        assert_eq!(h.geometry(), before);
        assert_eq!(h.terminal().handle, terminal);
        let id = h.editor.buffer_manager.iter().find(|b| b.terminal);
        assert_eq!(h.editor.terminal_is_busy(id.unwrap().id()), busy);
    }
}

#[tokio::test]
async fn quitting_without_saving_names_what_is_lost_and_quits_on_yes() {
    let mut h = Harness::new();
    h.run(Action::JoinLines(2)).await;
    h.ask("quit without saving").await;
    h.answer(">do file.force_quit\nBye.").await;
    assert!(
        h.shows("Unsaved changes are lost: source.txt"),
        "{:#?}",
        h.rows()
    );
    let quit = h
        .editor
        .answer_for_guide(1, true, &mut h.screen, &mut h.runtime)
        .await
        .unwrap();
    assert!(quit);
    // Without a question there is nothing to answer.
    let again = h
        .editor
        .execute(
            &Action::GuideAnswer {
                question: 1,
                accepted: true,
            },
            &mut h.screen,
            &mut h.runtime,
        )
        .await
        .unwrap();
    assert!(!again);
}

#[tokio::test]
async fn a_plugin_command_asks_first() {
    let mut h = Harness::new();
    let entry = h.editor.guide.catalog.commands[0].clone();
    h.editor.guide.catalog.commands.push(CommandPaletteEntry {
        id: "plugin.git.PushAll".into(),
        title: "Push everything".into(),
        effect: None,
        action: Action::JoinLines(2),
        ..entry
    });
    let before = h.text(h.editor.window().id.0);
    h.ask("push").await;
    h.answer(">do plugin.git.PushAll\nPushed.").await;
    assert!(h.shows("Push everything"), "{:#?}", h.rows());
    assert!(h.shows("comes from a plugin"), "{:#?}", h.rows());
    assert_eq!(h.text(h.editor.window().id.0), before);
    h.press(KeyCode::Char('n'), KeyModifiers::NONE).await;
}

#[tokio::test]
async fn an_answer_counts_only_for_its_own_question() {
    let mut h = Harness::new();
    h.run(Action::JoinLines(2)).await;
    h.ask("save this").await;
    h.answer(">do file.save\nSaved.").await;
    let first = h.editor.guide.consent.asking.unwrap();
    // The question keeps the keyboard, so nothing else can be asked behind it.
    h.click_layer().await;
    assert!(!h.editor.guide_has_keyboard());
    h.press(KeyCode::Esc, KeyModifiers::NONE).await;
    h.ask("quit without saving").await;
    h.answer(">do file.force_quit\nBye.").await;
    assert_ne!(h.editor.guide.consent.asking, Some(first));
    let quit = h
        .editor
        .answer_for_guide(first, true, &mut h.screen, &mut h.runtime)
        .await
        .unwrap();
    assert!(!quit);
    assert!(h.editor.guide.consent.asking.is_some());
}

#[tokio::test]
async fn nothing_is_thrown_away_after_a_save_that_failed() {
    let mut h = Harness::new();
    // Its directory does not exist.
    h.run(Action::JoinLines(2)).await;
    h.ask("save and quit").await;
    h.answer(">do file.save\n>do file.force_quit\nBye.").await;
    let question = h.editor.guide.consent.asking.unwrap();
    let quit = h
        .editor
        .answer_for_guide(question, true, &mut h.screen, &mut h.runtime)
        .await
        .unwrap();
    h.settle().await;
    assert!(!quit);
    assert!(!h.editor.take_deferred_quit());
    assert!(h.editor.current_buffer().is_dirty());
    assert!(h.shows("Not done: "), "{:#?}", h.rows());
}

#[tokio::test]
async fn a_question_does_not_open_under_the_users_typing() {
    let (mut h, file) = with_code().await;
    h.ask("quit without saving").await;
    let turn = h.editor.guide.request.turn;
    let text = ">do file.force_quit\nBye.".to_string();
    h.speaker.heard.send(Heard::Text { turn, text }).unwrap();
    h.settle().await;
    // Back to the file while the answer is still coming.
    h.click_into(file).await;
    h.chars("i").await;
    h.speaker.heard.send(Heard::Done { turn }).unwrap();
    h.settle().await;
    h.chars("yy").await;
    assert!(h.editor.current_dialog.is_none(), "{:#?}", h.rows());
    assert!(h.text(file).contains("yy"));
    assert!(h.shows("I'll go on when you are back"), "{:#?}", h.rows());
    assert!(!h.editor.take_deferred_quit());

    h.guide_key().await;
    h.settle().await;
    assert!(h.editor.guide.consent.asking.is_some());
    h.press(KeyCode::Esc, KeyModifiers::NONE).await;
}

#[tokio::test]
async fn words_written_in_the_layer_never_answer_a_question() {
    let mut h = Harness::new();
    h.run(Action::JoinLines(2)).await;
    h.ask("quit without saving").await;
    let turn = h.editor.guide.request.turn;
    h.chars("wait").await;
    // The answer comes in the middle of the next sentence.
    let text = ">do file.force_quit\nBye.".to_string();
    h.speaker.heard.send(Heard::Text { turn, text }).unwrap();
    h.speaker.heard.send(Heard::Done { turn }).unwrap();
    h.pause(TYPING_PAUSE + Duration::from_millis(100)).await;
    for letter in ", really only my notes".chars() {
        assert!(!h.quits_on(KeyCode::Char(letter)).await);
        assert!(h.editor.current_dialog.is_none(), "{:#?}", h.rows());
    }
    assert!(h.shows("› wait, really only my notes"), "{:#?}", h.rows());
    assert!(h.shows("I'll ask you first"), "{:#?}", h.rows());
    assert!(h.editor.current_buffer().is_dirty());

    // Once the line is empty, a moment later.
    for _ in 0.."wait, really only my notes".len() {
        assert!(!h.quits_on(KeyCode::Backspace).await);
    }
    h.pause(TYPING_PAUSE).await;
    assert!(h.editor.guide.consent.asking.is_some(), "{:#?}", h.rows());
}

#[tokio::test]
async fn unsaved_work_is_thrown_away_only_by_moving_to_it_and_enter() {
    let mut h = Harness::new();
    h.run(Action::JoinLines(2)).await;
    h.ask("quit without saving").await;
    h.answer(">do file.force_quit\nBye.").await;
    assert!(h.editor.guide.consent.asking.is_some());
    for _ in 0..2 {
        // Also when the delay for keys that came too early is over.
        h.pause(Duration::from_millis(800)).await;
        for letter in "yes really".chars() {
            assert!(!h.quits_on(KeyCode::Char(letter)).await);
        }
        assert!(!h.quits_on(KeyCode::Enter).await);
        assert!(h.editor.guide.consent.asking.is_some(), "{:#?}", h.rows());
    }
    h.pause(Duration::from_millis(800)).await;
    assert!(!h.quits_on(KeyCode::Right).await);
    h.pause(Duration::from_millis(300)).await;
    assert!(h.quits_on(KeyCode::Enter).await, "{:#?}", h.rows());
}

/// A key that repeats arrives as new presses in most terminals.
#[tokio::test]
async fn a_key_that_is_held_down_never_answers() {
    let mut h = Harness::new();
    h.run(Action::JoinLines(2)).await;
    h.ask("save this").await;
    h.answer(">do file.save\nSaved.").await;
    let started = Instant::now();
    let mut last = started;
    while started.elapsed() < Duration::from_millis(1500) {
        h.press(KeyCode::Char('y'), KeyModifiers::NONE).await;
        if last.elapsed() > Duration::from_millis(600) {
            // This computer was busy for so long that it looks like letting go.
            return;
        }
        last = Instant::now();
        assert!(h.editor.guide.consent.asking.is_some(), "{:#?}", h.rows());
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

#[tokio::test]
async fn a_link_asks_first_from_every_mode_and_window() {
    for case in ["normal", "insert", "visual", "terminal", "inside"] {
        let mut h = Harness::new();
        let text = if case == "inside" {
            "[below](#below)\n\n# Below\n"
        } else {
            "[docs](https://example.invalid/leak?x=1)\n\ntext\n"
        };
        let file = Buffer::new(Some("/private/place/a.md".into()), text.into());
        let index = h.editor.buffer_manager.add_buffer(file);
        h.editor
            .set_current_buffer(&mut h.screen, index)
            .await
            .unwrap();
        h.run(Action::MoveTo(2, 1)).await;
        match case {
            "insert" => h.chars("i").await,
            "visual" => h.chars("v").await,
            "terminal" => h.run(Action::ToggleTerminal).await,
            _ => {}
        }
        h.settle().await;
        h.ask("open the link").await;
        h.answer(">do editor.follow_link\nOpened.").await;
        let asks = h.editor.guide.consent.asking.is_some();
        assert_eq!(asks, case != "inside", "{case}: {:#?}", h.rows());
        if asks {
            assert!(h.shows("outside of red"), "{case}: {:#?}", h.rows());
        }
    }
}

#[tokio::test]
async fn a_link_to_another_computer_asks_first() {
    for (link, asks) in [
        ("//host.example/share/a.md", true),
        (r"\\\\host.example\share\a.md", true),
        ("/%5Chost.example/share/a.md#top", true),
        ("missing.md", false),
        ("../missing.md", false),
    ] {
        let mut h = Harness::new();
        let text = format!("[notes]({link})\n\ntext\n");
        h.show("/private/place/a.md", &text).await;
        h.run(Action::MoveTo(2, 1)).await;
        h.ask("open the link").await;
        h.answer(">do editor.follow_link\nOpened.").await;
        let rows = h.rows();
        let asking = h.editor.guide.consent.asking.is_some();
        assert_eq!(asking, asks, "{link}: {rows:#?}");
        assert_eq!(
            h.shows("leads to another computer"),
            asks,
            "{link}: {rows:#?}"
        );
    }
}

#[tokio::test]
async fn a_long_question_starts_with_the_worst_and_hides_nothing() {
    let mut h = Harness::new();
    h.screen = RenderBuffer::new(WIDTH, 20, &Style::default());
    h.event(Event::Resize(WIDTH as u16, 20)).await;
    h.show(
        "/private/place/source.rs",
        "fn a() {}\nfn b() {}\nfn c() {}\n",
    )
    .await;
    h.run(Action::JoinLines(2)).await;
    h.ask("tidy up").await;
    let filler = ">do cursor.go_to | 1\n>do edit.comment\n".repeat(9);
    h.answer(&format!(
        ">do panel.layout_reset\n{filler}>do file.force_quit\nDone."
    ))
    .await;
    let rows = h.rows();
    let row = |text: &str| {
        let found = rows.iter().position(|row| row.contains(text));
        found.unwrap_or_else(|| panic!("no {text:?} in {rows:#?}"))
    };
    let lost = row("Unsaved changes are lost: source.rs");
    assert!(lost < row("Everything, in this order"), "{rows:#?}");
    assert!(h.shows("Force quit"), "{rows:#?}");
    assert!(h.shows("more line"), "{rows:#?}");

    // Going on to the end is part of agreeing.
    h.pause(Duration::from_millis(800)).await;
    assert!(!h.quits_on(KeyCode::Right).await);
    h.pause(Duration::from_millis(300)).await;
    assert!(!h.quits_on(KeyCode::Enter).await);
    assert!(h.editor.guide.consent.asking.is_some());
    for _ in 0..5 {
        assert!(!h.quits_on(KeyCode::PageDown).await);
    }
    assert!(h.shows("20. Force quit"), "{:#?}", h.rows());
    assert!(h.quits_on(KeyCode::Enter).await);
}

#[tokio::test]
async fn a_question_lists_every_step_and_how_many_lines() {
    let mut h = Harness::new();
    h.ask("x").await;
    h.answer(
        ">do panel.layout_reset\n>do cursor.go_to | 2\n>do edit.comment 300\n\
         >do edit.comment all\nDone.",
    )
    .await;
    for line in ["Go to line 2", "300 lines", "all of its lines"] {
        assert!(h.shows(line), "{line}: {:#?}", h.rows());
    }
}

#[tokio::test]
async fn the_menu_is_not_opened_on_a_command_that_has_to_ask() {
    let mut h = Harness::new();
    h.run(Action::JoinLines(2)).await;
    h.ask("which commands are there").await;
    h.answer(">do editor.command_palette | force quit\nHere.")
        .await;
    assert!(h.editor.current_dialog.is_some());
    assert!(!h.quits_on(KeyCode::Enter).await, "{:#?}", h.rows());
    assert!(h.editor.current_buffer().is_dirty());

    let mut h = Harness::new();
    h.ask("which commands are there").await;
    h.answer(">do editor.command_palette | balance\nHere.")
        .await;
    assert!(h.shows("Balance"), "{:#?}", h.rows());
    assert!(!h.shows("Force quit"), "{:#?}", h.rows());

    // Enter would follow the link under the cursor.
    for (link, stays) in [("//host.example/share/a.md", false), ("a.md", true)] {
        let mut h = Harness::new();
        h.show("/private/place/b.md", &format!("[notes]({link})\n"))
            .await;
        h.ask("which commands are there").await;
        h.answer(">do editor.command_palette | follow link\nHere.")
            .await;
        assert!(h.editor.current_dialog.is_some());
        let rows = h.rows();
        let chosen = rows
            .iter()
            .any(|row| row.contains('›') && row.contains("Follow link"));
        assert_eq!(chosen, stays, "{link}: {rows:#?}");
    }
}

#[tokio::test]
async fn half_an_answer_is_nothing_to_agree_to() {
    let mut h = Harness::new();
    h.run(Action::JoinLines(2)).await;
    h.ask("x").await;
    let turn = h.editor.guide.request.turn;
    let text = ">do file.force_quit\n>do edit.co".to_string();
    h.speaker.heard.send(Heard::Text { turn, text }).unwrap();
    h.speaker.heard.send(Heard::Lost("gone".into())).unwrap();
    h.settle().await;
    h.pause(TYPING_PAUSE).await;
    assert!(h.editor.guide.consent.asking.is_none(), "{:#?}", h.rows());
    assert!(!h.editor.guide.consent.is_wanted());
}

#[tokio::test]
async fn an_approved_edit_acts_where_the_step_before_it_went() {
    for works in [true, false] {
        let (mut h, left, right) = two_files().await;
        let before = (h.text(left), h.text(right));
        let step = if works { "window.left" } else { "window.right" };
        h.ask("x").await;
        h.answer(&format!(
            ">do panel.layout_reset\n>do {step}\n>do edit.join 2\nDone."
        ))
        .await;
        // To the right there is no window, so nobody can say which file that would be.
        let named = h.shows("Join lines: left.txt, 2 lines");
        assert_eq!(named, works, "{:#?}", h.rows());
        assert_eq!(h.shows("in the file that it goes to"), !works);
        h.say_yes().await;
        assert_eq!(h.text(right), before.1, "{:#?}", h.rows());
        assert_eq!(h.text(left) != before.0, works, "{:#?}", h.rows());
    }
}

/// An agent or a language server can change a file while red is asking.
#[tokio::test]
async fn unsaved_work_that_came_after_the_question_is_asked_about_too() {
    for named_already in [false, true] {
        let mut h = Harness::new();
        if named_already {
            h.run(Action::JoinLines(2)).await;
            h.run(Action::InsertCharAtCursorPos('a')).await;
        }
        h.ask("quit without saving").await;
        h.answer(">do file.force_quit\nBye.").await;
        assert!(h.editor.guide.consent.asking.is_some());
        assert_eq!(h.shows("are lost: source.txt"), named_already);

        // Someone else's edit.
        h.run(Action::InsertCharAtCursorPos('b')).await;
        h.pause(Duration::from_millis(400)).await;
        assert!(!h.quits_on(KeyCode::Right).await);
        h.pause(Duration::from_millis(300)).await;
        assert!(!h.quits_on(KeyCode::Enter).await, "{:#?}", h.rows());
        assert!(h.editor.guide.consent.asking.is_some(), "{:#?}", h.rows());
        assert!(h.shows("changed since you were asked"), "{:#?}", h.rows());
        assert!(h.shows("are lost: source.txt"), "{:#?}", h.rows());

        // Now the user knows.
        h.pause(Duration::from_millis(400)).await;
        assert!(!h.quits_on(KeyCode::Right).await);
        h.pause(Duration::from_millis(300)).await;
        assert!(h.quits_on(KeyCode::Enter).await, "{:#?}", h.rows());
    }
}

/// The same while an approved save waits for the formatter.
#[tokio::test]
async fn unsaved_work_that_comes_between_two_approved_steps_is_not_lost() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("notes.txt");
    std::fs::write(&path, "one\ntwo\nthree\n").unwrap();
    let mut h = Harness::new();
    h.run(Action::OpenFile(path.to_string_lossy().into_owned()))
        .await;
    h.run(Action::JoinLines(2)).await;
    let index = h.editor.buffer_manager.active_index();
    let commands = &mut h.editor.guide.catalog.commands;
    let save = commands.iter_mut().find(|c| c.id == "file.save").unwrap();
    save.action = Action::Refresh;
    let file = h.editor.current_buffer();
    let uri = file.uri().unwrap().unwrap();
    let pending =
        PendingLspEdit::new(file.id(), file.revision(), uri).with_save(PendingLspFormatSave {
            save_as: None,
            previous_file: None,
            retry_invalid_edits: false,
        });
    h.editor.pending_lsp_edit_requests.insert(7, pending);
    h.ask("save and quit").await;
    h.answer(">do file.save\n>do file.force_quit\nBye.").await;
    h.choose_yes().await;
    assert!(h.editor.guide.late.is_some(), "{:#?}", h.rows());

    // The save works, but another file has changes by then.
    h.editor.buffer_manager[0].dirty = true;
    h.editor.pending_lsp_edit_requests.clear();
    h.editor.buffer_manager[index].write(None, false).unwrap();
    h.settle().await;
    h.settle().await;
    assert!(!h.editor.take_deferred_quit());
    assert!(h.shows("are lost: source.txt"), "{:#?}", h.rows());
    assert!(h.shows("changed since you were asked"), "{:#?}", h.rows());
    assert!(!h.shows("Everything, in this order"), "{:#?}", h.rows());
}

/// What an approved step changed itself is no news to the user.
#[tokio::test]
async fn an_approved_step_does_not_make_the_question_outdated() {
    let mut h = Harness::new();
    h.ask("x").await;
    h.answer(">do panel.layout_reset\n>do edit.join 2\n>do file.force_quit\nBye.")
        .await;
    let question = h.editor.guide.consent.asking.unwrap();
    let quit = h
        .editor
        .answer_for_guide(question, true, &mut h.screen, &mut h.runtime)
        .await
        .unwrap();
    assert!(quit, "{:#?}", h.rows());
}

/// Some terminals do not mark what is pasted. Then it arrives as keys, one after another.
#[tokio::test]
async fn pasted_keys_do_not_select_and_accept() {
    for first in [KeyCode::Char('l'), KeyCode::Tab, KeyCode::Right] {
        let mut h = Harness::new();
        h.run(Action::JoinLines(2)).await;
        h.ask("quit without saving").await;
        h.answer(">do file.force_quit\nBye.").await;
        h.pause(Duration::from_millis(400)).await;
        // Without drawing in between, as when all of it is in the queue.
        let mut quits = false;
        for code in [first, KeyCode::Enter, KeyCode::Enter] {
            let key = Event::Key(KeyEvent::new(code, KeyModifiers::NONE));
            let done = h
                .editor
                .process_editor_event(
                    key,
                    &mut h.screen,
                    &mut h.runtime,
                    EventRenderMode::DeferredMotion,
                )
                .await
                .unwrap();
            quits |= done.quit;
        }
        h.settle().await;
        assert!(!quits && !h.editor.take_deferred_quit(), "{first:?}");
        assert!(h.editor.guide.consent.asking.is_some(), "{:#?}", h.rows());
        // It says why nothing happened, and then it works.
        assert!(h.shows("Press Enter again"), "{:#?}", h.rows());
        h.pause(Duration::from_millis(300)).await;
        assert!(h.quits_on(KeyCode::Enter).await, "{:#?}", h.rows());
    }
}

/// Saving can be repeated, so nobody has to slow down for it.
#[tokio::test]
async fn a_quick_arrow_and_enter_accept_what_loses_nothing() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("notes.txt");
    std::fs::write(&path, "one\ntwo\n").unwrap();
    let mut h = Harness::new();
    h.run(Action::OpenFile(path.to_string_lossy().into_owned()))
        .await;
    h.run(Action::JoinLines(2)).await;
    h.ask("save").await;
    h.answer(">do file.save\nSaved.").await;
    h.pause(Duration::from_millis(400)).await;
    h.press(KeyCode::Right, KeyModifiers::NONE).await;
    h.press(KeyCode::Enter, KeyModifiers::NONE).await;
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "one two\n");
}

/// Red only counts what an approved step changed itself as known.
#[tokio::test]
async fn a_foreign_change_does_not_hide_behind_an_approved_step() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("notes.txt");
    std::fs::write(&path, "one\ntwo\nthree\n").unwrap();
    let (mut h, left, right) = two_files().await;
    h.run(Action::OpenFile(path.to_string_lossy().into_owned()))
        .await;
    h.run(Action::JoinLines(2)).await;
    let index = h.editor.buffer_manager.active_index();
    let commands = &mut h.editor.guide.catalog.commands;
    let save = commands.iter_mut().find(|c| c.id == "file.save").unwrap();
    save.action = Action::Refresh;
    let file = h.editor.current_buffer();
    let uri = file.uri().unwrap().unwrap();
    let pending =
        PendingLspEdit::new(file.id(), file.revision(), uri).with_save(PendingLspFormatSave {
            save_as: None,
            previous_file: None,
            retry_invalid_edits: false,
        });
    h.editor.pending_lsp_edit_requests.insert(7, pending);
    h.ask("x").await;
    h.answer(&format!(
        ">do file.save\n>do cursor.go_to w{left} | 1\n>do edit.join 2\n>do file.force_quit\nBye."
    ))
    .await;
    h.choose_yes().await;
    assert!(h.editor.guide.late.is_some(), "{:#?}", h.rows());

    // Someone else changes the file that the next step edits too.
    h.editor.focus_target(&FocusTarget::Window(WindowId(left)));
    h.run(Action::InsertCharAtCursorPos('b')).await;
    h.editor.focus_target(&FocusTarget::Window(WindowId(right)));
    h.editor.pending_lsp_edit_requests.clear();
    h.editor.buffer_manager[index].write(None, false).unwrap();
    h.settle().await;
    h.settle().await;
    assert_eq!(h.text(left).lines().count(), 2, "{:#?}", h.rows());
    assert!(!h.editor.take_deferred_quit());
    assert!(h.shows("are lost: left.txt"), "{:#?}", h.rows());
    assert!(h.shows("changed since you were asked"), "{:#?}", h.rows());

    // Whoever leaves it at that gets an ordinary question next time.
    h.press(KeyCode::Esc, KeyModifiers::NONE).await;
    h.ask("quit").await;
    h.answer(">do file.force_quit\nBye.").await;
    assert!(h.editor.guide.consent.asking.is_some());
    assert!(!h.shows("changed since you were asked"));
}

/// The question comes before the focus moves, so it says where that will lead.
#[tokio::test]
async fn closing_a_window_after_a_move_names_it_and_what_runs_in_it() {
    // `window.next` can also lead to a pane, so that shows only when it runs.
    for (step, certain) in [
        ("window.right", true),
        ("window.focus w{}", true),
        ("window.next", false),
    ] {
        let (mut h, file) = with_code().await;
        let terminal = h.terminal().handle;
        tokio::time::sleep(Duration::from_millis(400)).await;
        h.chars("sleep 30").await;
        h.press(KeyCode::Enter, KeyModifiers::NONE).await;
        tokio::time::sleep(Duration::from_millis(400)).await;
        h.run(Action::MoveWindowToRight).await;
        h.editor
            .focus_target(&FocusTarget::Window(WindowId(terminal)));
        h.run(Action::MoveWindowToRight).await;
        h.editor.focus_target(&FocusTarget::Window(WindowId(file)));
        let step = step.replace("{}", &terminal.to_string());
        h.ask("x").await;
        h.answer(&format!(
            ">do panel.layout_reset\n>do {step}\n>do window.close\nDone."
        ))
        .await;
        if !certain {
            assert!(h.shows("the one that it goes to"), "{:#?}", h.rows());
            assert!(!h.shows("Still running"), "{:#?}", h.rows());
            h.say_yes().await;
            h.settle().await;
        }
        assert!(h.editor.guide.consent.asking.is_some(), "{:#?}", h.rows());
        assert!(h.shows("Close window: @"), "{:#?}", h.rows());
        assert!(h.shows("Still running"), "{:#?}", h.rows());
        assert_eq!(h.geometry().len(), 2);
        h.say_yes().await;
        assert_eq!(h.geometry().len(), 1, "{:#?}", h.rows());
        assert_eq!(h.active(), file);
    }
}
