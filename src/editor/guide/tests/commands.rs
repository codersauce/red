use super::*;
use crate::guide::sight;

#[tokio::test]
async fn puts_the_terminal_beside_the_file_names_the_key_and_takes_it_back() {
    let mut h = Harness::new();
    h.run(Action::ToggleTerminal).await;
    h.settle().await;
    let before = h.geometry();
    let terminal = h.terminal();
    assert!(terminal.focused && terminal.x == 0 && terminal.y > 0);

    // From inside the terminal.
    let asked = h.ask("Put the terminal beside my file").await;
    assert!(
        asked.contains("terminal \"@shell\", full width, bottom"),
        "{asked}"
    );
    let id = terminal.handle;
    h.answer(&format!(
        ">do window.move_to_right w{id}\nYour terminal is on the right now. Next time: \
         {{key:window.move_to_right}}."
    ))
    .await;

    let moved = h.terminal();
    assert!(moved.x > 0 && moved.y == 0, "{moved:?}");
    assert!(moved.focused, "the focus stays where it was");
    assert!(h.shows("✓ Move window"), "{:#?}", h.rows());
    assert!(h.shows("Next time: Ctrl-w L."), "{:#?}", h.rows());
    assert!(h.shows("undo"), "{:#?}", h.rows());

    h.short_key('u').await;
    assert_eq!(h.geometry(), before);
    assert!(h.terminal().focused);
    assert!(h.shows("Back as before"));
}

#[tokio::test]
async fn a_new_terminal_goes_beside_the_file_without_a_second_split() {
    for (side, says) in [
        ("right", "New terminal on the right"),
        ("left", "New terminal on the left"),
        ("above", "New terminal above"),
        ("below", "New terminal below"),
    ] {
        let mut h = Harness::new();
        let file = h.editor.window().id.0;
        let before = h.geometry();
        h.ask("start a new terminal next to this").await;
        h.answer(&format!(">do terminal.new {side}\nThere it is."))
            .await;
        let windows = h.editor.guide_sight().windows;
        assert_eq!(windows.len(), 2, "{side}");
        let file = windows.iter().find(|w| w.handle == file).unwrap();
        let terminal = h.terminal();
        assert!(terminal.focused, "{side}");
        assert!(
            match side {
                "right" => terminal.x > file.x && terminal.y == file.y,
                "left" => terminal.x < file.x && terminal.y == file.y,
                "above" => terminal.y < file.y && terminal.x == file.x,
                _ => terminal.y > file.y && terminal.x == file.x,
            },
            "{side}"
        );
        assert!(h.shows(says), "{:#?}", h.rows());
        assert!(h.shows(":terminal"), "{:#?}", h.rows());
        h.short_key('u').await;
        assert_eq!(h.geometry(), before, "{side}");
    }
}

/// By key this shows a warning. An error here would end the editor.
#[tokio::test]
async fn a_command_that_fails_is_a_failed_step_and_not_the_end() {
    let (mut h, file) = with_code_in(with_missing_servers()).await;
    let before = h.text(file);
    h.ask("go to the definition and comment it").await;
    h.answer(">do lsp.definition\n>do edit.comment\nThere.")
        .await;
    assert!(h.shows("– Go to definition"), "{:#?}", h.rows());
    assert!(
        h.shows("server unavailable") || h.shows("  unavailable"),
        "{:#?}",
        h.rows()
    );
    assert!(
        h.shows("Toggle line comments: not done, because of"),
        "{:#?}",
        h.rows()
    );
    assert_eq!(h.text(file), before);
    assert!(!h.editor.defer_motion_render);
}

#[tokio::test]
async fn an_edit_waits_for_the_file_that_the_user_has_yet_to_choose() {
    for asks in ["", ">do panel.layout_reset\n"] {
        let mut h = Harness::new();
        let file = h.editor.window().id.0;
        let before = h.text(file);
        h.ask("comment out the target file").await;
        h.answer(&format!(
            "{asks}>do editor.command_palette | balance\n>do cursor.go_to | 2\n>do edit.comment\nDone."
        ))
        .await;
        if !asks.is_empty() {
            h.say_yes().await;
        }
        assert!(h.editor.current_dialog.is_some(), "{:#?}", h.rows());
        assert_eq!(h.text(file), before);
        h.press(KeyCode::Esc, KeyModifiers::NONE).await;
        assert_eq!(h.text(file), before);
        assert_eq!(h.editor.buffer_line(), 0);
        assert!(h.shows("Choose in the menu"), "{:#?}", h.rows());
    }
}

/// The next step acts where the last one left the focus and the cursor. So a command
/// that moves them has to say so in the table: `Focuses` or `Moves`.
#[tokio::test]
async fn a_command_that_moves_the_place_of_the_next_step_says_so() {
    let code = "fn a() {}\n\nfn b() { a(); }\n\nfn c() { a(); }\n\nfn d() { a(); }\n";
    let mut tried = 0;
    for entry in Harness::new().commands() {
        if !matches!(entry.effect, Some(Effect::Looks | Effect::Toggles)) {
            continue;
        }
        // Something is on every side: windows, buffers and definitions.
        let mut h = Harness::new();
        h.show("/private/place/other.rs", code).await;
        h.show("/private/place/code.rs", code).await;
        h.run(Action::SplitVertical).await;
        h.run(Action::SplitVertical).await;
        h.run(Action::MoveWindowLeft).await;
        h.run(Action::SplitHorizontal).await;
        h.run(Action::SplitHorizontal).await;
        h.run(Action::MoveWindowUp).await;
        h.run(Action::MoveTo(9, 5)).await;
        h.settle().await;
        for direction in [
            Direction::Left,
            Direction::Right,
            Direction::Up,
            Direction::Down,
        ] {
            let windows = &h.editor.window_manager;
            assert!(windows.find_window_in_direction(direction).is_some());
        }
        let place = h.editor.guide_place();
        h.run(entry.action.clone()).await;
        assert_eq!(h.editor.guide_place(), place, "{}", entry.id);
        tried += 1;
    }
    assert!(tried > 25, "{tried}");
}

/// For every command that runs at once, also one that is added later: nothing changes
/// after it if it did not work.
#[tokio::test]
async fn no_command_that_failed_lets_the_next_step_change_something() {
    let mut withheld = Vec::new();
    for entry in Harness::new().commands() {
        if reach::asks_first(entry.effect) || entry.id == sight::OWN_COMMAND {
            continue;
        }
        // There is nowhere to go: one window, one file and nothing in it to find.
        let mut h = Harness::with_config(|config| config.wrap_window_navigation = Some(false));
        let file = h.active();
        let before = h.text(file);
        let place = h.editor.guide_place();
        h.ask("x").await;
        h.answer(&format!(">do {}\n>do edit.join 2\nDone.", entry.id))
            .await;
        h.give_up_waiting().await;
        let fact = h.editor.guide.layer.exchange.facts[0].clone();
        let changed = h.text(file) != before;
        if !fact.done && !fact.already {
            assert!(!changed, "{}: {fact:?}", entry.id);
            withheld.push(entry.id.clone());
        }
        if reach::leads_elsewhere(&entry.id, entry.effect) && !fact.already {
            let moved = h.editor.guide_place() != place;
            assert!(moved || !changed, "{}: {fact:?}", entry.id);
        }
    }
    for id in [
        "window.next",
        "window.previous",
        "window.left",
        "window.right",
        "window.up",
        "window.down",
        "window.close",
        "buffer.next",
        "buffer.previous",
        "syntax.next_function",
        "syntax.previous_call",
        "lsp.definition",
        "lsp.next_diagnostic",
        "editor.follow_link",
        "editor.follow_link_in_split",
        "edit.undo",
    ] {
        assert!(withheld.iter().any(|one| one == id), "{id}: {withheld:?}");
    }
}

#[tokio::test]
async fn an_edit_follows_the_focus_or_does_not_happen() {
    let (mut h, left, right) = two_files().await;
    let texts = |h: &Harness| (h.text(left), h.text(right));
    let before = texts(&h);
    let windows = h.geometry();
    // Named windows count too: going to it first is not yet moving to the right of it.
    for step in ["window.right", &format!("window.right w{right}")] {
        for from in [left, right] {
            if from == left && step == "window.right" {
                continue;
            }
            h.editor.focus_target(&FocusTarget::Window(WindowId(from)));
            h.ask("x").await;
            h.answer(&format!(
                ">do {step}\n>do edit.join 2\n>do window.close\nDone."
            ))
            .await;
            assert_eq!(texts(&h), before, "{step}: {:#?}", h.rows());
            assert_eq!(h.geometry(), windows, "{step}: {:#?}", h.rows());
            assert_eq!(h.active(), from, "{step}");
            assert!(h.shows("no window to the right"), "{:#?}", h.rows());
            assert!(h.shows("because of the step before"), "{:#?}", h.rows());
        }
    }

    h.editor.focus_target(&FocusTarget::Window(WindowId(right)));
    h.ask("x").await;
    h.answer(">do window.left\n>do edit.join 2\nDone.").await;
    assert_eq!(h.text(left), "one two\nthree\n", "{:#?}", h.rows());
    assert_eq!(h.text(right), before.1);
}

#[tokio::test]
async fn what_was_so_already_does_not_stop_the_next_step() {
    for step in ["view.enable_wrap", "window.only", "window.focus"] {
        let mut h = Harness::new();
        h.run(Action::SetWrap(true)).await;
        let file = h.active();
        h.ask("x").await;
        let window = if step == "window.focus" {
            format!(" w{file}")
        } else {
            String::new()
        };
        h.answer(&format!(">do {step}{window}\n>do edit.join 2\nDone."))
            .await;
        assert_eq!(h.text(file).lines().count(), 1, "{step}: {:#?}", h.rows());
    }
}

/// A terminal beside the file is no reason to edit the file that the focus just left.
#[tokio::test]
async fn an_edit_needs_a_file_after_the_focus_went_to_a_terminal() {
    let (mut h, file) = with_code().await;
    let before = h.text(file);
    let terminal = h.terminal().handle;
    h.editor.focus_target(&FocusTarget::Window(WindowId(file)));
    h.ask("x").await;
    h.answer(&format!(
        ">do window.focus w{terminal}\n>do edit.comment\nDone."
    ))
    .await;
    assert_eq!(h.text(file), before);
    assert!(h.shows("not done, because the focus is"), "{:#?}", h.rows());

    // Opening a terminal is not about where to edit.
    let mut h = Harness::new();
    let file = h.active();
    h.ask("x").await;
    h.answer(">do terminal.new right\n>do edit.join 2\nDone.")
        .await;
    assert_eq!(h.text(file).lines().count(), 1, "{:#?}", h.rows());
}

/// What a program prints moves the cursor of its window. No command did that.
#[tokio::test]
async fn output_in_a_terminal_is_not_the_work_of_a_step() {
    let mut h = Harness::new();
    h.run(Action::ToggleTerminal).await;
    h.settle().await;
    let before = (h.editor.guide_fingerprint(), h.editor.guide_place());
    h.editor.window_mut().cy += 1;
    h.editor.window_mut().cx += 7;
    let after = (h.editor.guide_fingerprint(), h.editor.guide_place());
    assert_eq!(after, before);
}

/// A check mark and a step that is withheld because of it do not go together.
#[tokio::test]
async fn an_edit_runs_after_a_step_that_only_shows_a_message() {
    let mut messages = 0;
    for entry in Harness::new().commands() {
        if entry.effect != Some(Effect::Opens) || entry.id == sight::OWN_COMMAND {
            continue;
        }
        for (action, problem) in [
            (Action::Print("Only words".into()), false),
            (Action::PrintWarning("It failed".into()), true),
        ] {
            let mut h = Harness::new();
            let file = h.active();
            let before = h.text(file);
            h.set_action(&entry.id, action);
            h.ask("x").await;
            h.answer(&format!(">do {}\n>do edit.join 2\nDone.", entry.id))
                .await;
            let fact = h.editor.guide.layer.exchange.facts[0].clone();
            let failed = problem || reach::is_a_choice(&entry.id);
            assert_eq!(fact.done, !failed, "{}: {fact:?}", entry.id);
            assert_eq!(h.text(file) == before, failed, "{}", entry.id);
        }
        messages += 1;
    }
    assert!(messages > 25, "{messages}");
}

#[tokio::test]
async fn an_edit_after_a_split_acts_at_the_cursor() {
    let mut h = Harness::new();
    h.show("/private/place/a.txt", "one\ntwo\nthree\nfour\nfive\n")
        .await;
    h.run(Action::MoveTo(3, 3)).await;
    let (window, place) = (h.active(), h.editor.guide_place());
    h.ask("split, then join lines").await;
    h.answer(">do window.split_vertical\n>do edit.join 2\nDone.")
        .await;
    assert_eq!(h.text(window), "one\ntwo\nthree four\nfive\n");
    h.short_key('u').await;
    assert_eq!(h.editor.guide_place(), place);
}

/// A selection has text above and below it, and undo takes some of that text away again.
async fn with_selection(mode: Mode) -> Harness {
    let mut h = Harness::new();
    let code = "fn a() {}\n\nfn b() { a(); }\n\nfn c() { a(); }\n";
    h.show("/private/place/code.rs", code).await;
    h.run(Action::MoveToBottom).await;
    h.run(Action::EnterMode(Mode::Insert)).await;
    h.run(Action::InsertString("one\ntwo\nthree\nfour\n".into()))
        .await;
    h.run(Action::EnterMode(Mode::Normal)).await;
    h.run(Action::EnterMode(mode)).await;
    h.run(Action::MoveUp).await;
    h.settle().await;
    h
}

/// Every command of the menu, also one that is added later, and every action that a key
/// can run on a selection. The first frame after it can hide what the second one meets.
async fn draw_after_every_command_in(mode: Mode) {
    let mut actions = [
        Action::Delete,
        Action::Yank,
        Action::Paste,
        Action::PasteBefore,
        Action::ChangeSelection,
        Action::InsertBlock,
        Action::AppendBlock,
        Action::DeleteCurrentLine,
        Action::IndentSelection(1),
        Action::UnindentSelection(1),
        Action::ToggleCommentSelection,
        Action::FormatSelection,
        Action::TransformSelection(crate::editor::CaseTransform::Upper),
        Action::ReplaceSelection('x'),
        Action::RestoreLastVisualSelection,
        Action::Command("1,2join".into()),
    ]
    .map(|action| (format!("{action:?}"), action))
    .to_vec();
    for entry in Harness::new().commands() {
        // This one asks a server for a new version.
        if entry.id != "editor.update" {
            actions.push((entry.id, entry.action));
        }
    }
    assert!(actions.len() > 100, "{}", actions.len());
    for (name, action) in actions {
        let mut h = with_selection(mode).await;
        // Names the command in the output if one of the next lines panics.
        println!("{name}");
        h.run(action).await;
        h.settle().await;
        h.settle().await;
        h.run(Action::MoveDown).await;
        h.settle().await;
        let editor = &h.editor;
        let whole = editor.selection.is_some() && editor.selection_start.is_some();
        assert!(!editor.is_visual() || whole);
    }
}

#[tokio::test]
async fn red_can_draw_after_every_command_in_visual_mode() {
    draw_after_every_command_in(Mode::Visual).await;
}

#[tokio::test]
async fn red_can_draw_after_every_command_in_visual_line_mode() {
    draw_after_every_command_in(Mode::VisualLine).await;
}

#[tokio::test]
async fn red_can_draw_after_every_command_in_visual_block_mode() {
    draw_after_every_command_in(Mode::VisualBlock).await;
}

#[tokio::test]
async fn joining_selected_lines_ends_visual_mode() {
    for mode in [Mode::Visual, Mode::VisualLine, Mode::VisualBlock] {
        for id in ["edit.join", "edit.join_keep_spaces"] {
            let mut h = with_selection(mode).await;
            let file = h.active();
            let before = h.text(file);
            h.ask("join these lines").await;
            h.answer(&format!(">do {id} 2\nDone.")).await;
            assert_ne!(h.text(file), before, "{id} in {mode:?}");
            assert_eq!(h.editor.mode, Mode::Normal, "{id} in {mode:?}");
            h.settle().await;
            h.run(Action::Undo).await;
            assert_eq!(h.text(file), before, "{id} in {mode:?}");
        }
    }
}
