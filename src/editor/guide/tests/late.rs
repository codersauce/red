use super::*;

#[tokio::test]
async fn a_result_that_comes_late_counts_and_the_next_step_waits_for_it() {
    let mut h = Harness::new();
    let file = h.editor.window().id.0;
    let before = h.text(file);
    // Without a server, red says so and the assistant's claim is not shown.
    h.ask("format this and turn wrapping off").await;
    h.answer(">do lsp.format\n>do view.disable_wrap\nFormatted.")
        .await;
    assert!(h.shows("no language server"), "{:#?}", h.rows());
    assert!(!h.shows("Formatted."));
    h.short_key('u').await;

    // Like the real command with a server: it asks and changes nothing yet.
    let commands = &mut h.editor.guide.catalog.commands;
    let format = commands.iter_mut().find(|c| c.id == "lsp.format").unwrap();
    format.action = Action::Refresh;
    h.expect_formatting(7);
    h.ask("format this and turn wrapping off").await;
    h.answer(">do lsp.format\n>do view.disable_wrap\nFormatted.")
        .await;
    assert!(h.editor.guide.late.is_some(), "{:#?}", h.rows());
    assert!(h.editor.window().wrap);
    assert!(!h.shows("Formatted."));

    // Stands in for the edits that the language server sends.
    h.editor.pending_lsp_edit_requests.clear();
    h.run(Action::JoinLines(2)).await;
    h.settle().await;
    assert!(!h.editor.window().wrap);
    assert!(h.shows("Formatted."), "{:#?}", h.rows());
    h.short_key('u').await;
    assert_eq!(h.text(file), before);
    assert!(h.editor.window().wrap);
}

/// Formatting before a save changes the text first. Writing it can still fail.
#[tokio::test]
async fn a_save_that_waits_for_formatting_counts_only_when_the_file_is_written() {
    for (command, written) in [
        ("file.save", false),
        ("file.save_all", false),
        ("file.save", true),
        ("file.save_all", true),
    ] {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("notes.txt");
        std::fs::write(&path, "one\ntwo\nthree\n").unwrap();
        let mut h = Harness::new();
        h.run(Action::OpenFile(path.to_string_lossy().into_owned()))
            .await;
        h.run(Action::JoinLines(2)).await;
        // The other file has no changes that could be lost.
        h.editor.buffer_manager[0].dirty = false;
        let index = h.editor.buffer_manager.active_index();

        // Like the real command with a language server: it asks and writes nothing yet.
        let commands = &mut h.editor.guide.catalog.commands;
        let save = commands.iter_mut().find(|c| c.id == command).unwrap();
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
        h.answer(&format!(">do {command}\n>do file.force_quit\nBye."))
            .await;
        h.choose_yes().await;
        assert!(h.editor.guide.late.is_some(), "{:#?}", h.rows());

        // The server's edits arrive while the file is not written yet.
        h.run(Action::JoinLines(2)).await;
        h.settle().await;
        assert!(h.editor.guide.late.is_some(), "{:#?}", h.rows());
        assert!(!h.editor.take_deferred_quit());

        h.editor.pending_lsp_edit_requests.clear();
        if written {
            h.editor.buffer_manager[index].write(None, false).unwrap();
        }
        h.settle().await;
        assert!(h.editor.guide.late.is_none());
        assert_eq!(h.editor.take_deferred_quit(), written, "{command}");
        assert_eq!(h.editor.buffer_manager[index].is_dirty(), !written);
        if !written {
            assert!(h.shows("not saved yet"), "{:#?}", h.rows());
            assert!(h.shows("Not done: "), "{:#?}", h.rows());
        }
    }
}

#[tokio::test]
async fn the_users_own_move_is_not_a_late_result() {
    let (mut h, file) = with_code().await;
    let commands = &mut h.editor.guide.catalog.commands;
    let format = commands.iter_mut().find(|c| c.id == "lsp.format").unwrap();
    format.action = Action::Refresh;
    h.expect_formatting(7);
    h.ask("format this").await;
    h.answer(">do lsp.format\nFormatted.").await;
    assert!(h.editor.guide.late.is_some());
    h.click_into(file).await;
    h.run(Action::DeleteCurrentLine).await;
    h.settle().await;
    let text = h.text(file);
    assert!(h.shows("not done yet when you went on"), "{:#?}", h.rows());
    h.guide_key().await;
    assert!(!h.editor.guide_can_undo());
    assert_eq!(h.text(file), text);
}

/// A formatter that finds nothing to change has done its work.
#[tokio::test]
async fn a_formatted_file_is_saved_after_formatting_it() {
    let nothing = serde_json::json!([]);
    for (server, answer, saves) in [
        (true, Some(nothing.clone()), true),
        (true, Some(serde_json::Value::Null), true),
        // It never answers.
        (true, None, false),
        // It answers with nonsense.
        (true, Some(serde_json::json!("nonsense")), false),
        (
            false,
            Some(serde_json::json!("already formatted with rustfmt")),
            true,
        ),
        (
            false,
            Some(serde_json::json!(
                "formatter rustfmt is not installed or not executable"
            )),
            false,
        ),
        // Nothing was asked and nothing was said.
        (false, None, false),
    ] {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("notes.txt");
        std::fs::write(&path, "one\ntwo\n").unwrap();
        let mut h = Harness::new();
        h.run(Action::OpenFile(path.to_string_lossy().into_owned()))
            .await;
        h.run(Action::JoinLines(2)).await;
        let said = answer.as_ref().and_then(|answer| answer.as_str());
        h.set_action(
            FORMAT,
            match said.filter(|_| !server) {
                Some(text) => Action::Print(text.into()),
                None => Action::Refresh,
            },
        );
        if server {
            h.expect_formatting(7);
        }
        h.ask("format and save").await;
        h.answer(">do lsp.format\n>do file.save\nDone.").await;
        assert_eq!(h.editor.guide.late.is_some(), server, "{answer:?}");
        assert!(h.editor.guide.consent.asking.is_none() || !server);
        if server {
            if let Some(result) = &answer {
                let response = crate::lsp::ResponseMessage {
                    id: 7,
                    result: result.clone(),
                    request: None,
                };
                assert!(h.editor.formatting_action(&response).is_none());
            }
            h.settle().await;
            h.give_up_waiting().await;
        }
        if saves {
            assert!(h.shows("✓ Format document"), "{answer:?} {:#?}", h.rows());
            h.say_yes().await;
        } else {
            assert!(h.editor.guide.consent.asking.is_none(), "{answer:?}");
            assert!(!h.shows("✓ Format document"), "{answer:?}");
            assert!(h.shows("because of the step"), "{answer:?} {:#?}", h.rows());
        }
        let saved = std::fs::read_to_string(&path).unwrap() == "one two\n";
        assert_eq!(saved, saves, "{answer:?}: {:#?}", h.rows());
    }
}
