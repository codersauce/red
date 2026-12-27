use super::{
    super::{
        agent_terminals::tests::{answer, Harness, Reply, SESSION},
        terminal_control::Control,
    },
    *,
};
use crate::{
    agent_backend::{
        backend::AgentError,
        events::{Completion, Delivery, Failure, FailureCause, TurnEnd, TurnEventKind},
        ids::TurnId,
        testing::Call,
    },
    clipboard::MemoryClipboardProvider,
    plugin::host::ACTION_DISPATCHER,
};

const WIDTH: usize = 130;
/// Rounds of 5 ms to wait for something. Only a test that fails needs all of them, so there
/// are enough for a busy computer.
const PATIENCE: usize = 6000;

/// An editor with a real shell of the user's, and an agent that knows nothing of it.
struct Shell {
    h: Harness,
    screen: RenderBuffer,
    runtime: Runtime,
    id: BufferId,
    turn: Option<(SessionId, TurnId)>,
}

impl Shell {
    async fn new() -> Self {
        let mut h = Harness::new();
        // Quiet and the same everywhere: no startup files, no history.
        h.editor.config.terminal.shell = Some("/bin/sh".to_string());
        let mut screen = RenderBuffer::new(WIDTH, 24, &Style::default());
        h.editor.open_terminal(None, &mut screen).await.unwrap();
        let id = h.editor.current_buffer().id();
        let error = &h.editor.last_error;
        assert!(h.editor.terminals.pane(id).is_some(), "{error:?}");
        let mut shell = Self {
            h,
            screen,
            runtime: Runtime::new(),
            id,
            turn: None,
        };
        shell
            .until(|s| s.pane().is_idle() && s.pane().session.position().cursor.1 > 0)
            .await;
        shell
    }

    fn pane(&mut self) -> &mut TerminalPane {
        self.h.editor.terminals.pane_mut(self.id).unwrap()
    }

    /// Lets real time pass until something is so.
    async fn until(&mut self, done: impl Fn(&mut Self) -> bool) {
        for _ in 0..PATIENCE {
            self.h.now = Instant::now();
            self.h
                .editor
                .service_terminals(&mut self.screen)
                .await
                .unwrap();
            self.h.wait(0);
            if done(self) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("timed out: {}", self.text());
    }

    /// Lets real time pass until a prompt shows below `row`, where the cursor was. An older
    /// prompt says nothing about what the shell still does.
    async fn until_prompt_below(&mut self, row: usize) {
        self.until(|s| s.pane().session.position().cursor.0 > row && s.is_at_prompt())
            .await;
    }

    /// An idle shell alone can still be about to show its prompt.
    fn is_at_prompt(&mut self) -> bool {
        self.pane().is_idle() && self.pane().session.prompt().is_some()
    }

    /// Sets when the agent's line began to appear at the prompt, if it is there.
    fn line_appears_from(&mut self, start: Instant) -> bool {
        let step = self.pane().job.as_mut().map(|job| &mut job.step);
        let Some(Step::Typed(at, _)) = step else {
            return false;
        };
        *at = start;
        true
    }

    /// Lets the agent's line arrive at the prompt, but not appear or run. A slow computer
    /// could otherwise look too late.
    async fn until_line_is_held(&mut self) {
        self.until(|s| s.line_appears_from(Instant::now() + Duration::from_secs(3600)))
            .await;
        self.until(|s| {
            let line = s.pane().job.as_ref().map(|job| job.line.clone());
            line.is_some_and(|line| s.text().contains(&line))
        })
        .await;
    }

    async fn reply(&mut self, mut reply: Reply) -> Result<Value, String> {
        for _ in 0..PATIENCE {
            if let Ok(result) = reply.try_recv() {
                return result;
            }
            self.h.now = Instant::now();
            self.h
                .editor
                .service_terminals(&mut self.screen)
                .await
                .unwrap();
            self.h.wait(0);
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("no answer: {}", self.text());
    }

    fn text(&mut self) -> String {
        self.pane().session.transcript().unwrap().text
    }

    fn run(&mut self, command: &str) -> Reply {
        let call = json!({"command": command, "terminal": "@shell"});
        self.h.call("run_in_terminal", call)
    }

    fn read(&mut self) -> Reply {
        self.h.call("read_terminal", json!({"terminal": "@shell"}))
    }

    fn request(&mut self, access: &str) -> Reply {
        let call = json!({"terminal": "@shell", "access": access});
        self.h.call("request_terminal", call)
    }

    fn drawn(&mut self) -> String {
        self.h.editor.render(&mut self.screen).unwrap();
        let rows = self.screen.cells.chunks(WIDTH);
        rows.map(|row| row.iter().map(|cell| cell.c).collect::<String>() + "\n")
            .collect()
    }

    fn hand_over(&mut self) {
        self.h
            .editor
            .share_terminal(self.id, SESSION, TerminalAccess::Run)
            .unwrap();
    }

    /// Ends the turn that the harness began, so that the pane's conversation can begin.
    fn begin_conversation(&mut self) {
        while ACTION_DISPATCHER.try_recv_request().is_some() {}
        let editor = &mut self.h.editor;
        editor.agent_manager.finish_turn(SESSION);
        let created = json!({"session_id": SESSION});
        editor.agent_pane.observe("agent:session_created", &created);
        self.h.script.open_session();
    }

    /// Does what the pane or a plugin asks for, until nothing is left to do.
    async fn settle(&mut self) {
        for _ in 0..4 {
            let editor = &mut self.h.editor;
            let done = editor.service_background(&mut self.screen, &mut self.runtime);
            done.await.unwrap();
        }
    }

    async fn ask(&mut self, request: PluginRequest) {
        ACTION_DISPATCHER.send_request(request);
        self.settle().await;
    }

    async fn submit(&mut self, text: &str) {
        let (text, transcript) = (text.to_string(), String::new());
        self.ask(PluginRequest::AgentSubmit { text, transcript })
            .await;
    }

    async fn send_queued(&mut self) {
        let transcript = String::new();
        self.ask(PluginRequest::AgentSendQueued { transcript })
            .await;
    }

    async fn resolve(&mut self, choice: &str) {
        let (choice, transcript) = (choice.to_string(), String::new());
        self.ask(PluginRequest::AgentResolveInterruption { choice, transcript })
            .await;
    }

    /// The one message that went out since the last call: its conversation, text and context.
    fn sent(&mut self) -> (SessionId, String, String) {
        let calls = self.h.script.take_calls();
        let mut prompts = calls.into_iter().filter_map(|call| match call {
            Call::Prompt {
                session,
                turn,
                prompt,
            } => Some((session, turn, prompt)),
            _ => None,
        });
        let (session, turn, prompt) = prompts.next().expect("nothing was sent");
        assert!(prompts.next().is_none());
        self.h.turn = turn;
        self.turn = Some((session.clone(), turn));
        (session, prompt.text, prompt.context.unwrap().text)
    }

    /// Whether the message that went out has this text, and the terminal's text with it.
    fn sent_with_terminal(&mut self, text: &str) -> bool {
        let (_, sent, context) = self.sent();
        assert!(sent.contains(text), "{sent}");
        let has_name = context.contains("@shell");
        assert_eq!(has_name, context.contains("\nsesame"), "{context}");
        has_name
    }

    async fn end_turn(&mut self, end: TurnEnd) {
        let (session, turn) = self.turn.take().unwrap();
        self.h
            .script
            .emit_turn(&session, turn, TurnEventKind::End(end));
        self.settle().await;
    }

    async fn complete(&mut self) {
        self.end_turn(TurnEnd::Completed(Completion::EndTurn)).await;
    }

    async fn break_off(&mut self) {
        self.end_turn(TurnEnd::Failed(Failure {
            message: "broken".into(),
            cause: FailureCause::Agent,
            delivery: Delivery::Accepted,
        }))
        .await;
    }

    fn is_readable(&mut self) -> bool {
        self.pane().is_shared_with(SESSION).is_some()
    }

    fn decline(&mut self) {
        let entry = (SESSION.to_string(), self.id);
        self.h.editor.shared_terminals.declined.push(entry);
    }

    fn is_declined(&mut self) -> bool {
        !self.h.editor.shared_terminals.declined.is_empty()
    }

    async fn take_back(&mut self) {
        self.h
            .editor
            .change_terminal_control(&mut self.screen, &mut self.runtime)
            .await
            .unwrap();
    }

    fn type_text(&mut self, text: &str) {
        for c in text.chars() {
            let code = if c == '\n' {
                KeyCode::Enter
            } else {
                KeyCode::Char(c)
            };
            let key = Event::Key(KeyEvent::new(code, KeyModifiers::NONE));
            self.h.editor.terminal_key_event(&key);
        }
    }
}

#[test]
fn a_mention_is_a_word_after_an_at_sign() {
    let found: Vec<_> =
        mentions("look at @shell, (@npm-2) and @Shell. me@shell a.@b @ @- @shell/tools").collect();
    assert_eq!(found, ["shell", "npm-2", "Shell"]);
}

#[tokio::test]
async fn an_agent_sees_a_name_and_a_folder_until_the_user_agrees() {
    let mut s = Shell::new().await;
    s.type_text("echo sesame\n");
    s.until(|s| s.text().contains("\nsesame") && s.pane().is_idle())
        .await;

    let mut list = s.h.call("list_terminals", json!({}));
    let list = answer(&mut list);
    let own = &list["the_users"][0];
    assert_eq!(
        (&own["terminal"], &own["access"]),
        (&json!("@shell"), &json!("none"))
    );
    assert_eq!(own["status"], "idle");
    assert!(own["folder"]
        .as_str()
        .is_some_and(|folder| !folder.is_empty()));
    assert!(!list.to_string().contains("sesame"));
    for mut refused in [s.read(), s.run("ls")] {
        let error = refused.try_recv().unwrap().unwrap_err();
        assert!(error.contains("request_terminal"), "{error}");
    }

    // The question names the terminal, and Enter or Esc declines.
    let mut asked = s.request("run");
    assert!(asked.try_recv().is_err());
    s.h.editor.last_user_input_at = None;
    s.h.editor
        .service_agent_edit_decision(&mut s.screen)
        .unwrap();
    let drawn = s.drawn();
    for part in [
        "use your terminal @shell?",
        "Decline",
        "Let it read",
        "Hand over",
        "without a sandbox",
    ] {
        assert!(drawn.contains(part), "{part}: {drawn}");
    }
    std::thread::sleep(Duration::from_millis(400));
    let enter = Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let dialog = s.h.editor.current_dialog.as_mut().unwrap();
    let Some(KeyAction::Multiple(actions)) = dialog.handle_event(&enter) else {
        panic!("Enter did nothing");
    };
    let Some(Action::AgentTerminalAccess { id, access: None }) = actions.last() else {
        panic!("{actions:?}");
    };
    s.h.editor.current_dialog = None;
    s.h.editor.answer_terminal_request(*id, None);
    assert_eq!(answer(&mut asked)["declined"], true);
    assert!(s.read().try_recv().unwrap().is_err());

    // Only Codex's rules apply there. With Claude Code the question says so, and nobody hands
    // the terminal over before that was in sight.
    let press = |code| Event::Key(KeyEvent::new(code, KeyModifiers::NONE));
    let size = s.h.editor.size;
    for (kind, access, says_so) in [
        (BackendKind::Claude, TerminalAccess::Run, true),
        (BackendKind::Claude, TerminalAccess::Read, false),
        (BackendKind::Codex, TerminalAccess::Run, false),
    ] {
        s.h.script.set_kind(kind);
        for (width, height) in [(80, 24), (40, 12)] {
            s.h.editor.size = (width as u16, height as u16);
            let id = uuid::Uuid::new_v4();
            let dialog = s.h.editor.own_terminal_dialog(id, "@shell", access);
            let mut dialog = dialog.unwrap();
            let is_shown = |dialog: &Confirmation| {
                let mut screen = RenderBuffer::new(width, height, &Style::default());
                dialog.draw(&mut screen).unwrap();
                let text: String = screen.cells.iter().map(|cell| cell.c).collect();
                let words: Vec<_> = text.split([' ', '│']).filter(|w| !w.is_empty()).collect();
                let text = words.join(" ");
                text.contains("Your Claude Code rules for Bash do not apply there.")
            };
            let hands_over = |dialog: &mut Confirmation| {
                let action = dialog.handle_event(&press(KeyCode::Enter));
                matches!(action, Some(KeyAction::Multiple(actions)) if matches!(
                    actions.last(),
                    Some(Action::AgentTerminalAccess { access: Some(TerminalAccess::Run), .. })
                ))
            };
            let fits = width == 80;
            assert_eq!(is_shown(&dialog), says_so && fits, "{kind:?} {width}");
            std::thread::sleep(Duration::from_millis(400));
            dialog.handle_event(&press(KeyCode::Tab));
            dialog.handle_event(&press(KeyCode::Tab));
            let is_free = access == TerminalAccess::Run && (fits || !says_so);
            assert_eq!(hands_over(&mut dialog), is_free, "{kind:?} {width}");
            let mut was_shown = is_shown(&dialog);
            for _ in 0..20 {
                dialog.handle_event(&press(KeyCode::Down));
                was_shown |= is_shown(&dialog);
            }
            assert_eq!(was_shown, says_so, "{kind:?} {width}");
            let can_run = access == TerminalAccess::Run;
            assert_eq!(hands_over(&mut dialog), can_run, "{kind:?} {width}");
        }
    }
    s.h.editor.size = size;
    s.h.script.set_kind(BackendKind::Codex);

    // It cannot ask again before the user's next message.
    let mut again = s.request("read");
    assert_eq!(answer(&mut again)["declined"], true);
    assert!(!s.h.editor.agent_edit_decisions.is_waiting());
    s.h.editor.allow_terminal_requests();
    let mut again = s.request("read");
    assert!(again.try_recv().is_err());
    assert!(s.h.editor.agent_edit_decisions.is_waiting());
}

#[tokio::test]
async fn a_message_that_was_not_taken_shares_nothing() {
    let mut s = in_conversation().await;
    for _ in 0..crate::editor::agent_pane::MAX_QUEUED_PROMPTS {
        s.submit("go on").await;
    }
    s.decline();
    s.submit("look at @shell").await;
    let message = s.h.editor.last_error.clone().unwrap_or_default();
    assert_eq!(message, "Agent follow-up queue is full");
    assert!(s.is_declined());
    s.ask(PluginRequest::AgentDiscardQueued).await;
    s.submit("look at @shell").await;
    assert!(s.is_declined() && !s.is_readable());
    s.complete().await;
    assert!(s.sent_with_terminal("look at @shell"));
    assert!(s.is_readable() && !s.is_declined());
}

#[tokio::test]
async fn a_terminal_can_be_taken_back_before_the_message_that_names_it_is_sent() {
    let mut s = in_conversation().await;
    s.submit("look at @shell").await;
    for expected in ["no longer shares @shell", "mention @shell to share it"] {
        s.take_back().await;
        let message = s.h.editor.last_error.clone().unwrap_or_default();
        assert!(message.contains(expected), "{message}");
    }
    s.complete().await;
    assert!(!s.sent_with_terminal("look at @shell"));
    assert!(!s.is_readable());
}

/// A shell with some text, and a conversation whose first turn runs.
async fn in_conversation() -> Shell {
    let mut s = Shell::new().await;
    s.type_text("echo sesame\n");
    s.until(|s| s.text().contains("\nsesame") && s.pane().is_idle())
        .await;
    s.begin_conversation();
    s.submit("begin").await;
    assert!(!s.sent_with_terminal("begin"));
    s
}

#[tokio::test]
async fn a_waiting_message_shares_only_when_it_is_sent() {
    let mut s = in_conversation().await;
    s.submit("go on").await;
    s.submit("what went wrong in @shell?").await;
    s.complete().await;
    assert!(!s.sent_with_terminal("go on"));
    assert!(!s.is_readable());
    let error = s.read().try_recv().unwrap().unwrap_err();
    assert!(error.contains("request_terminal"), "{error}");

    s.complete().await;
    assert!(s.sent_with_terminal("what went wrong"));
    let mut read = s.read();
    assert!(answer(&mut read)["output"].to_string().contains("sesame"));
    // It stays readable in later turns, until the user takes it back.
    s.complete().await;
    s.submit("and now?").await;
    assert!(!s.sent_with_terminal("and now?"));
    assert!(s.is_readable());
    s.take_back().await;
    assert!(!s.is_readable());
}

#[tokio::test]
async fn a_discarded_message_shares_nothing() {
    let mut s = in_conversation().await;
    s.submit("go on").await;
    s.submit("what went wrong in @shell?").await;
    s.complete().await;
    assert!(!s.sent_with_terminal("go on"));
    s.ask(PluginRequest::AgentDiscardQueued).await;
    s.complete().await;
    s.submit("something else").await;
    assert!(!s.sent_with_terminal("something else"));
    assert!(!s.is_readable());
}

#[tokio::test]
async fn a_terminal_taken_back_is_not_shared_by_an_earlier_message() {
    let mut s = in_conversation().await;
    s.submit("look at @shell").await;
    s.submit("go on").await;
    s.submit("look at @shell again").await;
    s.complete().await;
    assert!(s.sent_with_terminal("look at @shell"));
    s.take_back().await;
    s.complete().await;
    assert!(!s.sent_with_terminal("go on"));
    s.complete().await;
    assert!(!s.sent_with_terminal("look at @shell again"));
    assert!(!s.is_readable());
    s.submit("look at @shell now").await;
    s.complete().await;
    assert!(s.sent_with_terminal("look at @shell now"));
    assert!(s.is_readable());
}

#[tokio::test]
async fn a_declined_request_stays_declined_until_the_users_next_message_is_sent() {
    let mut s = in_conversation().await;
    s.decline();
    s.submit("go on").await;
    assert!(s.is_declined());
    s.complete().await;
    assert!(!s.sent_with_terminal("go on"));
    assert!(!s.is_declined());
}

#[tokio::test]
async fn a_broken_turn_shares_what_its_message_names_only_if_it_is_sent_again() {
    let mut s = in_conversation().await;
    for choice in ["retry", "continue", "dismiss"] {
        s.submit("go on").await;
        s.submit("what went wrong in @shell?").await;
        s.break_off().await;
        s.decline();
        s.resolve(choice).await;
        if choice == "dismiss" {
            s.send_queued().await;
        } else {
            assert!(!s.sent_with_terminal(""));
            assert!(s.is_declined(), "{choice}");
            s.complete().await;
        }
        assert!(!s.sent_with_terminal("go on"));
        assert!(!s.is_readable(), "{choice}");
        s.complete().await;
        assert!(s.sent_with_terminal("what went wrong"));
        assert!(s.is_readable(), "{choice}");
        s.take_back().await;
    }

    // Retry sends the message with its terminal, unless the user took that back.
    for taken_back in [false, true] {
        s.complete().await;
        s.submit("look at @shell").await;
        assert!(s.sent_with_terminal("look at @shell"));
        s.break_off().await;
        if taken_back {
            s.take_back().await;
        }
        s.resolve("retry").await;
        assert_eq!(s.sent_with_terminal("look at @shell"), !taken_back);
        assert_eq!(s.is_readable(), !taken_back);
    }
}

#[tokio::test]
async fn a_message_that_did_not_arrive_shares_its_terminal_with_the_new_conversation() {
    let mut s = in_conversation().await;
    s.complete().await;
    s.h.script.fail_next(AgentError::Unavailable("gone".into()));
    s.submit("look at @shell").await;
    let (session, _, _) = s.sent();
    assert_eq!(session.as_str(), SESSION);
    assert!(!s.is_readable());
    let created = json!({"session_id": "other"});
    s.h.editor
        .agent_pane
        .observe("agent:session_created", &created);
    // The test has no agent that could start, so the message waits for the user.
    s.send_queued().await;
    let (session, text, context) = s.sent();
    assert_eq!(session.as_str(), "other");
    assert!(text.contains("look at @shell") && context.contains("\nsesame"));
    assert!(!s.is_readable());
    assert!(s.pane().is_shared_with("other").is_some());
}

#[tokio::test]
async fn a_prompt_of_a_plugin_shares_nothing() {
    let mut s = in_conversation().await;
    s.submit("look at @shell").await;
    s.decline();
    let prompt = PluginRequest::AgentPrompt {
        session_id: "inline".into(),
        text: "look at @shell".into(),
    };
    s.h.script.take_calls();
    s.ask(prompt).await;
    let turn = s.turn.take();
    assert!(!s.sent_with_terminal("look at @shell"));
    s.turn = turn;
    assert!(s.is_declined() && s.pane().share.is_none());
    s.complete().await;
    assert!(s.sent_with_terminal("look at @shell"));
    assert!(s.is_readable());
}

#[tokio::test]
async fn a_mention_lets_the_agent_read_and_no_more() {
    let mut s = Shell::new().await;
    s.type_text("echo look\n");
    s.until(|s| s.text().contains("\nlook") && s.pane().is_idle())
        .await;
    let named = s.h.editor.terminals_named_in("what went wrong in @shell?");
    let (shared, note) = s.h.editor.terminals_to_share(SESSION, &named);
    assert!(note.contains("@shell") && note.contains("\nlook"), "{note}");
    assert!(!s.is_readable());
    s.h.editor.share_named_terminals(SESSION, &shared);
    let message = s.h.editor.last_error.clone().unwrap_or_default();
    assert_eq!(message, "Codex can read @shell");
    let mut read = s.read();
    assert!(answer(&mut read)["output"]
        .as_str()
        .unwrap()
        .contains("look"));
    assert!(s.run("ls").try_recv().unwrap().is_err());
    assert!(s.drawn().contains("@shell · The agent can read this"));
    // It is still the user's to type in.
    s.type_text("echo mine\n");
    s.until(|s| s.text().contains("\nmine")).await;

    s.take_back().await;
    assert!(s.read().try_recv().unwrap().is_err());
    assert!(!s.drawn().contains("The agent can read"));
}

#[tokio::test]
async fn a_shell_handed_over_runs_whole_lines_until_it_is_taken_back() {
    let mut s = Shell::new().await;
    s.type_text("half a tho");
    s.until(|s| s.text().contains("half a tho")).await;
    s.hand_over();
    assert_eq!(s.h.editor.active_terminal_control(), Some(Control::Agent));
    // The user's keys stay out, and say why.
    s.type_text("ught\n");
    let message = s.h.editor.last_error.clone().unwrap_or_default();
    assert!(message.contains("Ctrl-w Enter takes it back"), "{message}");

    let reply = s.run("cd / && pwd && echo \"it's done\"");
    // The line uncovers itself before it runs.
    s.until_line_is_held().await;
    let first = s.drawn();
    assert!(!first.contains("it's done"), "{first}");
    assert!(s.line_appears_from(Instant::now()));
    let report = s.reply(reply).await.unwrap();
    assert_eq!(report["terminal"], "@shell");
    assert_eq!(report["folder"], "/");
    assert!(
        report["output"]
            .as_str()
            .unwrap()
            .contains("\n/\nit's done\n"),
        "{report}"
    );
    assert!(
        report.get("note").is_some(),
        "sh does not tell its exit codes"
    );
    // The draft was never run, and is still in sight.
    assert!(s.text().contains("half a tho") && !s.text().contains("ught"));

    // One at a time, and taking it back does not stop what runs.
    let reply = s.run("printf 'go? '; read -r x; echo \"got $x\"");
    s.until(|s| s.text().contains("\ngo? ")).await;
    let mut busy = s.run("ls");
    assert!(busy.try_recv().unwrap().unwrap_err().contains("busy"));
    s.take_back().await;
    let report = s.reply(reply).await.unwrap();
    assert_eq!(report["user_has_control"], true);
    s.type_text("on\n");
    s.until(|s| s.text().contains("\ngot on")).await;
    assert!(s.run("ls").try_recv().unwrap().is_err());
    let read = s.read();
    let report = s.reply(read).await.unwrap();
    assert!(report["output"].as_str().unwrap().contains("got on"));
}

#[tokio::test]
async fn nothing_runs_if_the_prompt_does_not_show_the_line() {
    let mut s = Shell::new().await;
    let row = s.pane().session.position().cursor.0;
    s.type_text("stty -echo\n");
    s.until_prompt_below(row).await;
    s.hand_over();
    let reply = s.run("echo unseen > /dev/null; echo ran");
    let error = s.reply(reply).await.unwrap_err();
    assert!(error.contains("nothing ran"), "{error}");
    std::thread::sleep(Duration::from_millis(100));
    s.until(|_| true).await;
    assert!(!s.text().contains("ran\n"));
    for command in ["a\nb", "echo !!"] {
        assert!(s.run(command).try_recv().unwrap().is_err(), "{command}");
    }
}

#[tokio::test]
async fn sharing_ends_with_the_conversation_and_is_for_one_at_a_time() {
    let mut s = Shell::new().await;
    s.hand_over();
    let other =
        s.h.editor
            .share_terminal(s.id, "other", TerminalAccess::Read);
    assert!(other.is_err());
    s.h.script.lose("gone");
    while s.h.editor.agent_manager.agents_mut().poll().is_some() {}
    s.h.wait(1);
    assert!(s.pane().share.is_none());
    s.type_text("echo free\n");
    s.until(|s| s.text().contains("\nfree")).await;
}

#[tokio::test]
async fn every_terminal_of_the_users_has_a_name_to_mention() {
    let mut s = Shell::new().await;
    for command in [None, Some("/bin/cat -u"), Some("cat")] {
        let command = command.map(str::to_string);
        s.h.editor
            .open_terminal(command, &mut s.screen)
            .await
            .unwrap();
    }
    let names: Vec<_> =
        s.h.editor
            .terminals
            .own_terminals()
            .map(TerminalPane::name)
            .collect();
    assert_eq!(names, ["@shell", "@shell-2", "@cat", "@cat-2"]);
    let name = s.h.editor.current_buffer().name().to_string();
    assert!(name.contains("@cat-2"), "{name}");
}

#[tokio::test]
async fn an_unfinished_quote_is_not_an_idle_prompt() {
    let mut s = Shell::new().await;
    s.type_text("echo \"rm -rf /tmp/\n");
    s.until(|s| s.text().contains("\n>")).await;
    s.hand_over();
    let reply = s.run("echo \"alone\"");
    let report = s.reply(reply).await.unwrap();
    assert!(!report["output"].as_str().unwrap().contains("rm -rf"));
    assert!(s.text().contains("\nalone\n"), "{}", s.text());
}

#[tokio::test]
async fn a_question_of_the_shell_itself_is_for_the_user() {
    let mut s = Shell::new().await;
    s.hand_over();
    let reply = s.run("printf 'Which color? '; read -r x; echo \"got $x\"");
    let report = s.reply(reply).await.unwrap();
    assert_eq!(report["waiting_for_input"], true, "{report}");
    let mut busy = s.run("echo sneaky");
    assert!(busy.try_recv().unwrap().unwrap_err().contains("busy"));
    s.take_back().await;
    s.type_text("teal\n");
    s.until(|s| s.text().contains("\ngot teal")).await;
}

#[tokio::test]
async fn a_command_that_did_not_start_never_runs_after_the_user_takes_over() {
    let mut s = Shell::new().await;
    for typed in [true, false] {
        s.hand_over();
        let reply = s.run("echo mis''placed");
        if typed {
            s.until_line_is_held().await;
            // From here on, it would run if nothing stopped it.
            assert!(s.line_appears_from(Instant::now()));
        }
        // The agent's command can already have got a new prompt. Taking the terminal back
        // then leads to another one.
        let row = s.pane().session.position().cursor.0;
        s.take_back().await;
        let error = s.reply(reply).await.unwrap_err();
        assert!(error.contains("before the command ran"), "{error}");
        // The user gets a clean prompt, and longer than the typing takes nothing runs. A
        // shell can drop what arrives while it still handles the Ctrl-C.
        s.until_prompt_below(row).await;
        s.type_text("echo mi''ne\n");
        s.until(|s| s.text().contains("mine")).await;
        std::thread::sleep(TYPING + Duration::from_millis(100));
        s.until(|_| true).await;
        assert!(!s.text().contains("misplaced"), "{}", s.text());
        assert!(s.pane().job.is_none());
        s.type_text("clear\n");
        s.take_back().await;
        s.until(|s| s.is_at_prompt() && !s.text().contains("mine"))
            .await;
    }
}

/// The reply closes when the user stops the turn.
#[tokio::test]
async fn a_command_that_did_not_start_never_runs_after_the_turn_is_stopped() {
    let mut s = Shell::new().await;
    for typed in [false, true] {
        s.type_text("draft");
        s.until(|s| s.text().ends_with("draft")).await;
        s.hand_over();
        let reply = s.run("echo mis''placed");
        if typed {
            s.until_line_is_held().await;
            // From here on, it would run if nothing stopped it.
            assert!(s.line_appears_from(Instant::now()));
        }
        let row = s.pane().session.position().cursor.0;
        drop(reply);
        let stopped = Instant::now();
        let enough = CLEARING + TYPING + Duration::from_millis(200);
        s.until(|_| stopped.elapsed() > enough).await;
        assert!(!s.text().contains("misplaced"), "{}", s.text());
        assert!(s.pane().job.is_none());

        // The terminal is still the agent's, with a clean prompt.
        s.until_prompt_below(row).await;
        let reply = s.run("echo fi''ne");
        let report = s.reply(reply).await.unwrap();
        assert!(
            report["output"].as_str().unwrap().contains("\nfine"),
            "{report}"
        );
        s.take_back().await;
        s.type_text("clear\n");
        s.until(|s| s.is_at_prompt() && !s.text().contains("fine"))
            .await;
    }
}

#[tokio::test]
async fn a_command_stopped_by_the_agent_before_it_started_never_runs() {
    let mut s = Shell::new().await;
    s.type_text("draft");
    s.until(|s| s.text().ends_with("draft")).await;
    s.hand_over();
    let reply = s.run("echo mis''placed");
    let stop = s.h.call("stop_terminal", json!({"terminal": "@shell"}));
    let error = s.reply(reply).await.unwrap_err();
    assert!(error.contains("stopped before it ran"), "{error}");
    assert!(s.reply(stop).await.is_ok());
    let stopped = Instant::now();
    s.until(|_| stopped.elapsed() > CLEARING + TYPING * 2).await;
    assert!(!s.text().contains("misplaced"), "{}", s.text());
}

/// Such as one that asks Git first, or any on a busy computer.
#[tokio::test]
async fn a_command_waits_for_a_prompt_that_is_slow_to_return() {
    let mut s = Shell::new().await;
    s.type_text("PS1='$(sleep 0.3)slow $ '\n");
    s.until(|s| s.pane().is_idle() && s.text().contains("\nslow"))
        .await;
    s.type_text("draft");
    s.until(|s| s.text().ends_with("draft")).await;
    s.hand_over();
    let reply = s.run("echo fi''ne");
    let report = s.reply(reply).await.unwrap();
    assert!(
        report["output"].as_str().unwrap().contains("fine"),
        "{report}"
    );
}

/// Otherwise stopping the turn could no longer reach a command that has yet to start.
#[tokio::test]
async fn the_agent_hears_that_a_command_runs_only_once_it_does() {
    let mut s = Shell::new().await;
    s.hand_over();
    let call = json!({"command": "sleep 5", "terminal": "@shell", "wait_seconds": 0});
    let reply = s.h.call("run_in_terminal", call);
    let report = s.reply(reply).await.unwrap();
    assert_eq!(report["status"], "running", "{report}");
    let step = s.pane().job.as_ref().map(|job| job.step);
    assert!(matches!(step, Some(Step::Running(..))), "{step:?}");
}

/// Without marks, only what looks like the prompt says that the shell is back.
#[tokio::test]
async fn text_before_a_read_is_not_taken_for_a_prompt() {
    let mut s = Shell::new().await;
    s.hand_over();
    let reply = s.run("printf 'Enter a value '; read -r x; echo \"got $x\"");
    s.until(|s| s.text().contains("\nEnter a value ")).await;
    let started = Instant::now();
    s.until(|_| started.elapsed() > SETTLED * 2).await;
    let mut busy = s.run("echo sneaky");
    assert!(busy.try_recv().unwrap().unwrap_err().contains("busy"));
    s.take_back().await;
    s.type_text("teal\n");
    s.until(|s| s.text().contains("\ngot teal\n") && s.is_at_prompt())
        .await;
    drop(reply);

    // One the user left waiting does not get the agent's command either. Some shells never
    // edit their line, so that alone does not say that this one reads.
    let row = s.pane().session.position().cursor.0;
    s.type_text("read -r y\n");
    s.until(|s| s.pane().session.position().cursor.0 > row && !s.pane().session.edits_line())
        .await;
    s.hand_over();
    let reply = s.run("echo \"y is $y.\"");
    let report = s.reply(reply).await.unwrap();
    assert!(
        report["output"].as_str().unwrap().contains("\ny is .\n"),
        "{report}"
    );
}

/// A prompt with the folder in it changes with `cd`.
#[tokio::test]
async fn a_prompt_that_changes_still_says_the_shell_is_back() {
    let mut s = Shell::new().await;
    s.type_text("PS1='in $PWD $ '\n");
    s.until(|s| s.pane().is_idle() && s.text().contains("\nin "))
        .await;
    if !s.pane().session.edits_line() {
        // Such a shell has a prompt without the folder, or is told apart by its marks.
        return;
    }
    s.hand_over();
    let reply = s.run("cd /");
    let report = s.reply(reply).await.unwrap();
    assert_eq!(report["folder"], "/", "{report}");
    assert!(report.get("note").is_some(), "{report}");
    assert!(s.pane().is_idle());
}

#[tokio::test]
async fn a_shell_that_ends_answers_the_agent() {
    let mut s = Shell::new().await;
    s.hand_over();
    let mut reply = s.run("exit");
    // Its window closes with it, as after any `exit`.
    let mut result = None;
    for _ in 0..PATIENCE {
        s.h.now = Instant::now();
        s.h.editor.service_terminals(&mut s.screen).await.unwrap();
        s.h.wait(0);
        result = reply.try_recv().ok();
        if result.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let error = result.unwrap().unwrap_err();
    assert!(error.contains("the user's"), "{error}");
    let mut list = s.h.call("list_terminals", json!({}));
    assert_eq!(answer(&mut list)["the_users"], json!([]));
}

#[tokio::test]
async fn output_cannot_pose_as_the_marks_of_the_shell() {
    let mut s = Shell::new().await;
    s.hand_over();
    let forged = r"/usr/bin/printf '\033]133;A\007\033]133;C\007\033]133;D;0\007'; false";
    for _ in 0..2 {
        let reply = s.run(forged);
        let report = s.reply(reply).await.unwrap();
        assert!(report["exit_code"].is_null(), "{report}");
        assert!(s.pane().is_idle());
    }
    let reply = s.run("echo two");
    let report = s.reply(reply).await.unwrap();
    assert!(report["output"].as_str().unwrap().contains("\ntwo"));
    assert!(s.pane().is_idle());
}

#[tokio::test]
async fn a_program_that_replaced_the_shell_never_gets_the_agents_line() {
    let mut s = Shell::new().await;
    s.type_text("exec cat\n");
    s.until(|s| s.text().contains("exec cat\n") && !s.pane().session.edits_line())
        .await;
    s.type_text("mark\n");
    s.until(|s| s.text().contains("mark\nmark")).await;
    s.hand_over();
    let mut reply = s.run("echo agent");
    let error = reply.try_recv().map(|reply| reply.unwrap_err());
    assert!(error.is_ok_and(|error| error.contains("busy")));
    // Closing it would end a program, so Red asks first.
    assert!(s.pane().session.is_busy());
}

/// Programs copy with OSC 52.
#[tokio::test]
async fn the_agents_commands_never_write_the_users_clipboard() {
    const COPY: &str = r"printf '\033]52;c;YWdlbnQ=\007'";
    let mut s = Shell::new().await;
    let clipboard = Arc::new(std::sync::Mutex::new(None));
    s.h.editor.config.clipboard.enabled = true;
    s.h.editor.clipboard = Box::new(MemoryClipboardProvider::from(Arc::clone(&clipboard)));
    let nothing_copied = || clipboard.lock().unwrap().is_none();

    // While the agent has the terminal.
    s.hand_over();
    let reply = s.run(&format!("{COPY}; echo sho''wn"));
    s.reply(reply).await.unwrap();
    assert!(s.text().contains("\nshown"));
    assert!(nothing_copied());

    // Taken back while the command waits for an answer: the user's Enter starts nothing
    // new, whether the agent can still read the terminal or not.
    for (answer, taken) in [("one", 1), ("two", 2)] {
        let reply = s.run(&format!(
            "printf '{answer}? '; read -r x; {COPY}; echo \"got-$x\""
        ));
        s.until(|s| s.text().contains(&format!("\n{answer}? ")))
            .await;
        for _ in 0..taken {
            s.take_back().await;
        }
        assert_eq!(s.reply(reply).await.is_ok(), taken == 1);
        s.type_text(&format!("{answer}\n"));
        s.until(|s| s.text().contains(&format!("\ngot-{answer}\n")) && s.is_at_prompt())
            .await;
        assert!(nothing_copied(), "{answer}");
        s.hand_over();
    }

    // After the command ended, from something it left in the background.
    let folder = tempfile::tempdir().unwrap();
    let go = folder.path().join("go");
    let reply = s.run(&format!(
        "(until [ -e '{}' ]; do sleep 0.05; done; {COPY}; echo la''te) &",
        go.display()
    ));
    s.reply(reply).await.unwrap();
    s.take_back().await;
    s.take_back().await;
    assert!(s.pane().share.is_none() && s.pane().job.is_none());
    std::fs::write(&go, "").unwrap();
    s.until(|s| s.text().contains("late\n")).await;
    assert!(nothing_copied());

    // The user's own command copies as before.
    s.type_text("printf '\\033]52;c;bWluZQ==\\007'; echo mi''ne\n");
    s.until(|s| s.text().contains("\nmine")).await;
    assert_eq!(clipboard.lock().unwrap().as_deref(), Some("mine"));
}

#[tokio::test]
async fn a_paste_is_a_command_of_the_users_only_if_it_runs() {
    let mut s = Shell::new().await;
    let paste = Event::Paste("true\ntrue\n".to_string());
    s.pane().agent_ran = true;
    s.h.editor.terminal_key_event(&paste);
    assert!(s.pane().may_copy());

    // What a shell prints that takes a paste as text. It runs nothing before Enter.
    s.pane().agent_ran = true;
    s.pane().session.feed("\u{1b}[?2004h");
    s.h.editor.terminal_key_event(&paste);
    assert!(!s.pane().may_copy());
    s.type_text("\n");
    assert!(s.pane().may_copy());
}
