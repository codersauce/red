use super::*;

#[tokio::test]
async fn an_offer_runs_without_the_model_and_belongs_to_the_same_undo() {
    let mut h = Harness::new();
    h.run(Action::ToggleTerminal).await;
    h.settle().await;
    let before = h.geometry();
    let id = h.terminal().handle;
    h.ask("make the terminal horizontal").await;
    h.answer(&format!(
        ">do window.move_to_right w{id}\n>offer window.move_to_top w{id} | Put it on top\nThey \
         are side by side now."
    ))
    .await;
    assert!(h.shows("1 Put it on top"), "{:#?}", h.rows());
    h.short_key('1').await;
    let terminal = h.terminal();
    assert_eq!((terminal.x, terminal.y), (0, 0));
    assert!(h.speaker.say.try_recv().is_err(), "no request was needed");
    h.short_key('u').await;
    assert_eq!(h.geometry(), before);
}

#[tokio::test]
async fn a_new_question_replaces_a_running_answer_and_late_text_is_dropped() {
    let mut h = Harness::new();
    h.ask("one").await;
    let old = h.editor.guide.request.turn;
    h.stream(old, "First ans").await;
    assert!(h.shows("First ans"));
    h.ask("two").await;
    h.stream(old, "wer.\n>do terminal.toggle\n").await;
    assert_eq!(h.geometry().len(), 1);
    assert!(!h.shows("First ans"));
    h.press(KeyCode::Char('c'), KeyModifiers::CONTROL).await;
    assert!(h.shows("Stopped."));
}

#[tokio::test]
async fn made_up_shortcuts_and_commands_do_not_get_through() {
    let mut h = Harness::new();
    h.ask("quit everything").await;
    for _ in 0..2 {
        h.answer(">do editor.no_such_command\nPress `Ctrl-Alt-q` to leave.")
            .await;
        assert!(!h.shows("Ctrl-Alt-q"));
    }
    assert!(h.shows("Red has no command for that"), "{:#?}", h.rows());
}

#[tokio::test]
async fn it_cannot_claim_what_did_not_happen() {
    let mut h = Harness::new();
    h.run(Action::ToggleTerminal).await;
    h.settle().await;
    let id = h.terminal().handle;
    for (step, says) in [
        ("window.close w99".to_string(), "not open any more"),
        (format!("window.move_to_bottom w{id}"), "nothing to change"),
    ] {
        h.ask("do it").await;
        h.answer(&format!(">do {step}\nI did what you wanted."))
            .await;
        assert_eq!(h.geometry().len(), 2);
        assert!(h.shows(says), "{:#?}", h.rows());
        assert!(!h.shows("I did what you wanted"), "{:#?}", h.rows());
    }
}

#[tokio::test]
async fn steps_wait_while_the_user_types_in_the_editor() {
    let (mut h, file) = with_code().await;
    h.ask("comment out the main function").await;
    h.click_into(file).await;
    h.chars("i").await;
    h.answer(">do cursor.go_to | main\n>do edit.comment all\nDone.")
        .await;
    h.chars("dd").await;
    assert!(h.editor.is_insert());
    let typed = h.text(file);
    assert!(typed.contains("dd"));
    assert!(!typed.contains("// fn main() {"));
    assert!(h.shows("I'll go on when you are back"), "{:#?}", h.rows());

    h.guide_key().await;
    h.settle().await;
    assert!(h.text(file).contains("// fn main() {"), "{:#?}", h.rows());
    h.short_key('u').await;
    assert_eq!(h.text(file), typed);
}

#[tokio::test]
async fn nothing_is_edited_after_a_step_that_red_could_not_read() {
    let (mut h, file) = with_code().await;
    let before = h.text(file);
    h.ask("comment out main").await;
    for _ in 0..2 {
        // Without the bar, this names no place.
        h.answer(">do cursor.go_to main\n>do edit.comment\nCommented out.")
            .await;
        assert_eq!(h.text(file), before);
    }
    assert!(
        h.shows("could not read one of the steps"),
        "{:#?}",
        h.rows()
    );
    assert!(!h.shows("Commented out."));

    // A pointer that leads nowhere changes nothing for the others.
    h.ask("comment out main").await;
    h.answer(">point nowhere | here\n>do cursor.go_to | main\n>do edit.comment\nDone.")
        .await;
    assert_ne!(h.text(file), before, "{:#?}", h.rows());
}

#[tokio::test]
async fn a_model_that_is_gone_is_not_started_again_and_again() {
    let mut h = Harness::new();
    h.guide_key().await;
    let gone = "Codex was not found".to_string();
    h.speaker.heard.send(Heard::Lost(gone)).unwrap();
    h.settle().await;
    h.settle().await;
    assert!(h.editor.guide.session.voice.is_none());
    assert!(h.shows("Codex was not found"), "{:#?}", h.rows());
}

/// Mentioning a terminal to the agent lets it read that terminal.
#[tokio::test]
async fn only_the_request_that_is_handed_over_mentions_a_terminal() {
    let (mut h, _) = with_code().await;
    h.ask("put @shell on the right").await;
    h.answer("@shell is on the right.").await;
    h.ask("which theme is this?").await;
    h.answer("It is red.").await;
    let draft = h.editor.guide_handover();
    assert!(draft.contains("Me: put shell on the right"), "{draft}");
    assert!(!draft.contains('@'), "{draft}");

    let shell = default_shell();
    let shell = shell.rsplit('/').next().unwrap();
    h.ask(&format!("run the tests in @{shell}")).await;
    h.answer(">agent | run the tests in the terminal\nTab hands it to the agent.")
        .await;
    assert!(
        h.shows("Tab continue in the agent window"),
        "{:#?}",
        h.rows()
    );
    let draft = h.editor.guide_handover();
    assert!(draft.contains("Me: run the tests in @shell\n"), "{draft}");
    assert_eq!(draft.matches('@').count(), 1, "{draft}");
}

#[tokio::test]
async fn what_was_said_before_never_mentions_a_terminal_in_the_draft() {
    let said = "@@shell, @@@shell, (@@@@shell-1) and @@shell-@@shell. me@example.com @a/b";
    let (mut h, _) = with_code().await;
    h.ask(said).await;
    h.answer(said).await;
    h.ask("which theme is this?").await;
    h.answer(said).await;
    let draft = h.editor.guide_handover();
    assert_eq!(draft.matches("shell-1").count(), 3, "{draft}");
    assert_eq!(draft.matches("me@example.com @a/b").count(), 3, "{draft}");
    crate::editor::shared_terminals::replace_mentions(&draft, |name| {
        panic!("{name} is mentioned in {draft}")
    });
}

#[tokio::test]
async fn an_answer_that_goes_on_and_on_is_cut_off() {
    let mut h = Harness::new();
    h.ask("open a terminal").await;
    h.answer(&">do terminal.new\n".repeat(60)).await;
    assert_eq!(h.live_terminals(), 3, "{:#?}", h.rows());
    assert!(h.shows("too many steps at once"), "{:#?}", h.rows());
    // Those that did run are taken back together.
    h.short_key('u').await;
    assert_eq!(h.live_terminals(), 0);

    h.ask("split").await;
    h.answer(&format!(
        "{}>do edit.join 2\nDone.",
        ">do view.toggle_wrap\n".repeat(20)
    ))
    .await;
    let file = h.editor.window().id.0;
    assert_eq!(h.text(file).lines().count(), 2, "{:#?}", h.rows());
}

#[tokio::test]
async fn an_arrow_or_an_offer_can_be_the_whole_answer() {
    for (answer, shows, understood) in [
        (">point statusline | Look here", "Look here", true),
        (
            ">offer window.split_vertical | Split it",
            "1 Split it",
            true,
        ),
        (
            ">agent | Look into it",
            "continue in the agent window",
            true,
        ),
        // Nothing is there to point at.
        (">point w999999 | nowhere", "I have no answer", false),
    ] {
        let mut h = Harness::new();
        h.ask("where is the status line?").await;
        h.answer(answer).await;
        assert!(h.shows(shows), "{answer}: {:#?}", h.rows());
        assert_eq!(!h.shows("I have no answer"), understood, "{answer}");
    }
}

impl Harness {
    /// What the model was asked since the last look.
    fn asked(&mut self) -> Vec<String> {
        std::iter::from_fn(|| self.speaker.say.try_recv().ok())
            .filter_map(|say| match say {
                Say::Ask { text, .. } => Some(text),
                Say::Stop => None,
            })
            .collect()
    }
}

#[tokio::test]
async fn the_model_is_asked_once_more_when_red_cannot_use_its_answer() {
    for (wrong, problem) in [
        (">do editor.quit", "no command `editor.quit`"),
        (">offer editor.quit | Quit", "no command `editor.quit`"),
        ("Splitting.\n>split it", "split it: unknown step"),
        (">point nowhere | here", "point nowhere | here"),
    ] {
        let mut h = Harness::new();
        let before = h.geometry();
        h.ask("split this").await;
        let first = h.editor.guide.request.turn;
        h.answer(wrong).await;
        let asked = h.asked();
        assert_eq!(asked.len(), 1, "{wrong}");
        assert!(asked[0].contains(problem), "{asked:?}");
        assert!(asked[0].ends_with("<user>split this</user>"), "{asked:?}");
        // The user sees nothing of it.
        for hidden in [
            "no command",
            "could not read",
            "Splitting",
            "I have no answer",
        ] {
            assert!(!h.shows(hidden), "{wrong}: {:#?}", h.rows());
        }
        assert_eq!(h.editor.guide.layer.exchange.phase, Phase::Waiting);

        // What is left of the first answer does not count.
        h.stream(first, "\n>do window.split_horizontal\nLate.\n")
            .await;
        h.speaker.heard.send(Heard::Done { turn: first }).unwrap();
        h.settle().await;
        assert_eq!(h.geometry(), before);
        assert!(h.editor.guide.request.is_running());

        h.answer(">do window.split_vertical\nSide by side.").await;
        assert_eq!(h.geometry().len(), 2, "{:#?}", h.rows());
        assert!(!h.shows("Late"));
        h.short_key('u').await;
        assert_eq!(h.geometry(), before);
    }
}

#[tokio::test]
async fn the_model_is_not_asked_once_more_when_something_came_of_its_answer() {
    for before in [
        ">do window.split_vertical",
        ">do window.close w99",
        ">do file.force_quit",
        ">offer window.split_vertical | Split it",
        ">point statusline | here",
        ">agent | look into it",
    ] {
        let mut h = Harness::new();
        h.ask("do it").await;
        h.answer(&format!("{before}\n>do editor.quit\nDone.")).await;
        assert_eq!(h.asked(), Vec::<String>::new(), "{before}");
        assert!(!h.editor.guide.request.is_running());
    }
    // Text is enough, when only an arrow is wrong.
    let mut h = Harness::new();
    h.ask("where is it?").await;
    h.answer(">point nowhere | here\nAt the bottom.").await;
    assert!(h.asked().is_empty());
    assert!(h.shows("At the bottom."), "{:#?}", h.rows());
}

#[tokio::test]
async fn the_second_try_can_be_stopped_like_the_first() {
    for key in ["escape", "stop", "u", "question"] {
        let mut h = Harness::new();
        let start = h.geometry();
        h.ask("split this").await;
        h.answer(">do window.split_vertical\nDone.").await;
        let split = h.geometry();
        h.ask("quit").await;
        h.answer(">do editor.quit").await;
        assert_eq!(h.asked().len(), 1);
        let second = h.editor.guide.request.turn;
        match key {
            "escape" => h.press(KeyCode::Esc, KeyModifiers::NONE).await,
            "stop" => {
                h.press(KeyCode::Char('c'), KeyModifiers::CONTROL).await;
                assert!(h.shows("Stopped."), "{:#?}", h.rows());
            }
            // As in a first answer that has done nothing yet, it is a letter.
            "u" => {
                h.short_key('u').await;
                assert_eq!(h.geometry(), split);
                assert!(h.editor.guide.layer.has_text());
                h.answer(">do window.balance\nDone.").await;
                assert!(!h.editor.guide.request.is_running());
                continue;
            }
            _ => {
                h.ask("which theme is this?").await;
            }
        }
        h.stream(second, ">do window.split_vertical\nLate.\n").await;
        assert_eq!(h.geometry(), split, "{key}");
        assert!(!h.shows("Late."), "{key}: {:#?}", h.rows());
        if key == "question" {
            // A new question has its own second try.
            h.answer(">do editor.quit").await;
            assert_eq!(h.asked().len(), 1);
            h.answer("Red.").await;
            assert!(h.shows("Red."), "{:#?}", h.rows());
        }
        assert_ne!(h.geometry(), start);
    }
}

/// A new session would not know what the second try is about.
#[tokio::test]
async fn a_worn_session_stays_for_the_second_try() {
    let mut h = Harness::new();
    for _ in 1..super::super::requests::TURNS_PER_SESSION {
        h.ask("hello").await;
        h.answer("Hello.").await;
    }
    h.ask("quit").await;
    h.answer(">do editor.quit").await;
    assert_eq!(h.asked().len(), 1);
    h.answer("I can't.").await;
    assert!(h.shows("I can't."), "{:#?}", h.rows());
    // Now it is replaced.
    h.settle().await;
    let text = "too late".to_string();
    assert!(h
        .speaker
        .heard
        .send(Heard::Text { turn: 99, text })
        .is_err());
}
