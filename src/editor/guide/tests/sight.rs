use super::*;
use crate::guide::sight;

#[tokio::test]
async fn sees_the_layout_but_no_contents_paths_or_secrets() {
    let mut h = Harness::new();
    let asked = h.ask("where am I?").await;
    let told = sight::briefing(&h.editor.guide.catalog) + &asked;
    assert!(asked.contains(": file \"source.txt\""), "{asked}");
    for private in [
        "private text",
        "second\n",
        "/private/place",
        "secret-value",
        "TOKEN",
    ] {
        assert!(!told.contains(private), "it was told {private:?}");
    }
}

/// Red's messages can have paths and terminal titles in them, and a key can run a
/// command with a password in it.
#[tokio::test]
async fn messages_and_own_commands_stay_on_this_computer() {
    let mut h = Harness::with_config(|config| {
        let secret = Action::RunInTerminal("psql postgres://me:hunter2@db".into());
        config
            .keys
            .normal
            .insert("Alt-y".into(), KeyAction::Single(secret));
    });
    let briefing = sight::briefing(&h.editor.guide.catalog);
    assert!(briefing.contains("Run a command in a terminal"));
    assert!(!briefing.contains("hunter2"));

    h.run(Action::JoinLines(2)).await;
    h.ask("quit").await;
    h.answer(">do file.quit\nBye.").await;
    h.say_yes().await;
    assert!(h.shows("– Quit"), "{:#?}", h.rows());
    let next = h.ask("why not?").await;
    assert!(next.contains("Quit (this did not happen)"), "{next}");
    assert!(!next.contains("/private/place"), "{next}");
}

#[tokio::test]
async fn it_knows_terminals_by_the_name_the_user_mentions() {
    let (mut h, file) = with_code().await;
    let id = h.terminal().handle;
    let asked = h.ask("put @shell on the left").await;
    assert!(
        asked.contains(&format!("w{id}: terminal \"@shell\"")),
        "{asked}"
    );
    h.answer(&format!(">do window.move_to_left w{id}\nThere."))
        .await;
    assert_eq!(h.terminal().x, 0);
    h.ask("go to it").await;
    h.answer(&format!(
        ">do window.focus w{file}\n>do window.focus w{id}\nThere."
    ))
    .await;
    assert!(h.shows("Focus on @shell"), "{:#?}", h.rows());

    // Closing the window keeps the shell, and it can still be found.
    h.press(KeyCode::Esc, KeyModifiers::NONE).await;
    h.editor.focus_target(&FocusTarget::Window(WindowId(id)));
    h.run(Action::CloseWindow).await;
    let asked = h.ask("where is my terminal?").await;
    assert!(asked.contains("without a window: @shell"), "{asked}");
}

#[tokio::test]
async fn no_part_of_an_assignment_reaches_the_model() {
    for (command, name) in [
        ("TOKEN=s3cretvalue sleep 5", "@sleep"),
        ("TOKEN='s3cret value' PORT=1 sleep 5", "@sleep"),
        ("TOKEN=$(echo s3cret) sleep 5", "@terminal"),
        ("TOKEN=x;login s3cret", "@terminal"),
        ("TOKEN=x login;s3cret", "@terminal"),
        ("login<s3cret", "@terminal"),
        ("TOKEN=x && login s3cret", "@terminal"),
        ("TOKEN='s3cret;s3cret' sleep 5", "@terminal"),
        ("TOKEN=\"s3cret", "@terminal"),
        ("/usr/bin/env sleep 5", "@env"),
        ("env TOKEN=s3cretvalue sleep 5", "@env"),
    ] {
        let mut h = Harness::new();
        h.run(Action::RunInTerminal(command.into())).await;
        h.settle().await;
        let asked = h.ask("hello").await;
        assert!(asked.contains(name), "{command}: {asked}");
        for secret in ["s3cret", "TOKEN"] {
            assert!(!asked.contains(secret), "{command}: {asked}");
        }
    }
}

#[tokio::test]
async fn names_of_secret_files_follow_the_agents_setting() {
    for allowed in [false, true] {
        let mut h = Harness::with_config(|config| config.agent.allow_sensitive_paths = allowed);
        let file = Buffer::new(Some("/private/place/.env.prod".into()), "a\nb\n".into());
        let index = h.editor.buffer_manager.add_buffer(file);
        h.editor
            .set_current_buffer(&mut h.screen, index)
            .await
            .unwrap();
        h.settle().await;
        let asked = h.ask("save it").await;
        assert_eq!(asked.contains(".env"), allowed, "{asked}");
        h.answer(">do file.save\nSaved.").await;
        // The user sees which file it is.
        assert!(h.shows("Save file: .env.prod"), "{:#?}", h.rows());
        h.say_yes().await;
        let asked = h.ask("and?").await;
        assert_eq!(asked.contains(".env"), allowed, "{asked}");
    }
}

#[tokio::test]
async fn the_model_hears_that_a_dialog_is_open_and_not_its_title() {
    let mut h = Harness::new();
    h.run(Action::CommandPalette).await;
    assert_eq!(h.editor.guide_sight().menu, Some("a menu or a dialog"));
}

/// It could use the number again after an edit that made it wrong.
#[tokio::test]
async fn the_model_hears_no_line_numbers() {
    let (mut h, _) = with_code().await;
    h.ask("comment out main").await;
    h.answer(">do cursor.go_to | main\n>do edit.comment all\nDone.")
        .await;
    assert!(h.shows("main, line 63 of code.rs"), "{:#?}", h.rows());
    let told = h.ask("and now?").await;
    assert!(told.contains("main of code.rs"), "{told}");
    assert!(!told.contains("line 63"), "{told}");
}
