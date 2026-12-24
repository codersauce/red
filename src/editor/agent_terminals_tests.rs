use super::*;
use crate::{
    agent_backend::{
        ids::TurnId,
        testing::{open_scripted, Call, Script, ScriptedProcess},
    },
    agent_tools::EditorToolRequest,
    config::Config,
    embedded_terminal::ProcessControl,
    lsp::LspManager,
    theme::Theme,
};
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::oneshot;

const SESSION: &str = "chat";

type Reply = oneshot::Receiver<Result<Value, String>>;

struct Harness {
    editor: Editor,
    script: Script,
    turn: TurnId,
    cancelled: Arc<AtomicBool>,
    root: tempfile::TempDir,
    now: Instant,
}

impl Harness {
    fn new() -> Self {
        let mut config: Config = toml::from_str(include_str!("../../default_config.toml")).unwrap();
        config.lsp.servers.clear();
        config.clipboard.enabled = false;
        let lsp = Box::new(LspManager::new(config.lsp.clone()));
        let source = Buffer::new(Some("source.txt".into()), "my draft\n".into());
        let mut editor =
            Editor::with_size(lsp, 130, 24, config, Theme::default(), vec![source]).unwrap();
        editor.test_disable_terminal_output();
        let (agents, script) = open_scripted();
        editor.agent_manager.replace_agents(agents);
        let root = tempfile::tempdir().unwrap();
        let path = std::fs::canonicalize(root.path()).unwrap();
        editor.agent_manager.set_root(Some(path));
        let turn = TurnId::mint();
        editor.agent_manager.mark_session_active(SESSION);
        editor
            .agent_manager
            .set_turn_id(SESSION, turn.as_uuid().to_string());
        Self {
            editor,
            script,
            turn,
            cancelled: Arc::new(AtomicBool::new(false)),
            root,
            now: Instant::now(),
        }
    }

    fn call_from(&mut self, session: &str, name: &str, arguments: Value) -> Reply {
        let (sender, reply) = oneshot::channel();
        let request = EditorToolRequest {
            session_id: SessionId::from_raw(session.to_string()),
            turn: Some(self.turn),
            call: EditorToolCall::parse(name, arguments).unwrap(),
        };
        let response = EditorToolReply::for_turn(sender, Arc::clone(&self.cancelled));
        self.editor
            .dispatch_agent_terminal_at(PendingEditorTool { request, response }, self.now);
        reply
    }

    fn call(&mut self, name: &str, arguments: Value) -> Reply {
        self.call_from(SESSION, name, arguments)
    }

    fn run(&mut self, command: &str) -> (Reply, ScriptedProcess) {
        let reply = self.call("run_in_terminal", json!({"command": command}));
        let process = self.script.take_process().expect("nothing was started");
        (reply, process)
    }

    fn wait(&mut self, ms: u64) {
        self.now += Duration::from_millis(ms);
        self.editor.service_agent_terminals_at(self.now);
    }
}

fn print(process: &ScriptedProcess, text: &str) {
    process
        .process
        .output
        .try_send(text.as_bytes().to_vec())
        .unwrap();
}

fn exit(process: ScriptedProcess, code: u32) {
    process.process.exit.send(ExitStatus { code }).unwrap();
}

fn answer(reply: &mut Reply) -> Value {
    reply.try_recv().expect("no answer yet").unwrap()
}

#[test]
fn a_finished_command_reports_its_exit_output_and_unsaved_files() {
    let mut h = Harness::new();
    let root = std::fs::canonicalize(h.root.path()).unwrap();
    std::fs::create_dir(root.join("sub")).unwrap();
    for name in ["edited.rs", ".env"] {
        let path = root.join(name).to_string_lossy().into_owned();
        let mut buffer = Buffer::new(Some(path), "one\n".into());
        buffer.insert_str(0, 0, "new ");
        h.editor.buffer_manager.push_buffer(buffer);
    }
    let mut reply = h.call(
        "run_in_terminal",
        json!({"command": "cargo test", "directory": "sub"}),
    );
    let calls = h.script.calls();
    let Some(Call::RunInTerminal { session, command }) = calls.last() else {
        panic!("{calls:?}");
    };
    assert_eq!(session.as_str(), SESSION);
    assert_eq!(command.command, "cargo test");
    assert_eq!(command.directory, root.join("sub"));
    let process = h.script.take_process().unwrap();
    h.wait(100);
    print(&process, "\u{1b}[32mok\u{1b}[0m 1\r\n50%\r100%\r\n");
    h.wait(1000);
    assert!(reply.try_recv().is_err());
    exit(process, 101);
    h.wait(100);
    assert_eq!(
        answer(&mut reply),
        json!({
            "ok": true,
            "terminal_id": "terminal-1",
            "status": "exited",
            "exit_code": 101,
            "elapsed_ms": 1200,
            // As on screen: no colors, and only the last state of a progress line.
            "output": "ok 1\n100%",
            "output_truncated": false,
            "unsaved_files": ["edited.rs"],
        })
    );
    // It can still be read after it ended.
    let mut again = h.call("read_terminal", json!({"terminal_id": "terminal-1"}));
    h.wait(1);
    assert_eq!(answer(&mut again)["output"], "ok 1\n100%");
}

#[test]
fn a_long_command_goes_on_after_its_call_and_can_be_read_and_stopped() {
    let mut h = Harness::new();
    let (mut started, mut server) = h.run("npm run dev");
    print(&server, "ready\r\n");
    h.wait(29_000);
    assert!(started.try_recv().is_err());
    h.wait(1_000);
    let report = answer(&mut started);
    assert_eq!(report["status"], "running");
    assert_eq!(report["output"], "ready");
    assert!(report.get("exit_code").is_none());
    assert_eq!(h.editor.busy_terminals(), ["npm run dev"]);

    // Its turn ends, and it keeps running.
    h.editor.end_agent_commands(SESSION);
    h.wait(1);
    let message = h.editor.last_error.clone().unwrap_or_default();
    assert!(message.contains("Still running: npm run dev"), "{message}");
    assert!(server.requests.try_recv().is_err());

    let id = json!({"terminal_id": "terminal-1", "wait_seconds": 60});
    let mut read = h.call("read_terminal", id);
    h.wait(1);
    assert!(read.try_recv().is_err(), "it waits for more");
    let mut stop = h.call("stop_terminal", json!({"terminal_id": "terminal-1"}));
    assert_eq!(server.requests.try_recv(), Ok(ProcessControl::Stop));
    print(&server, "bye\r\n");
    exit(server, 1);
    h.wait(1);
    for report in [answer(&mut read), answer(&mut stop)] {
        assert_eq!(report["status"], "stopped");
        assert_eq!(report["output"], "ready\nbye");
        assert!(report.get("exit_code").is_none());
    }
    assert!(h.editor.busy_terminals().is_empty());
}

#[test]
fn stopping_the_turn_ends_only_the_command_the_agent_waits_for() {
    let mut h = Harness::new();
    let (mut server_reply, mut server) = h.run("npm run dev");
    print(&server, "ready\r\n");
    h.wait(30_000);
    answer(&mut server_reply);
    let (_reply, mut tests) = h.run("cargo test");
    h.wait(100);
    h.cancelled.store(true, Ordering::Relaxed);
    h.wait(1);
    assert_eq!(tests.requests.try_recv(), Ok(ProcessControl::Stop));
    assert!(server.requests.try_recv().is_err());
    exit(tests, 1);
    h.wait(1);
    assert_eq!(h.editor.busy_terminals(), ["npm run dev"]);
    // The turn is over, so its late calls do nothing.
    let mut late = h.call("run_in_terminal", json!({"command": "ls"}));
    assert!(late.try_recv().unwrap().is_err());
    assert!(h.script.take_process().is_none());

    // Losing the agent ends the rest.
    h.editor.forget_agent_commands();
    assert_eq!(server.requests.try_recv(), Ok(ProcessControl::Stop));
    assert!(h.editor.busy_terminals().is_empty());
}

#[test]
fn a_question_returns_early_and_asks_for_the_user() {
    let mut h = Harness::new();
    let (mut reply, process) = h.run("npm init");
    print(&process, "resolving packages (3/7) ");
    h.wait(1);
    h.wait(1_900);
    assert!(reply.try_recv().is_err());
    h.wait(100);
    // Not a question, so it only looks slow.
    assert!(reply.try_recv().is_err());
    print(&process, "\r\npackage name: (red) ");
    h.wait(1);
    h.wait(2_000);
    let report = answer(&mut reply);
    assert_eq!(report["status"], "running");
    assert_eq!(report["waiting_for_input"], true);
    let message = h.editor.last_error.clone().unwrap_or_default();
    assert!(message.contains("npm init needs you"), "{message}");
}

#[test]
fn an_agent_reaches_only_its_own_terminals_inside_the_workspace() {
    let mut h = Harness::new();
    let (_reply, _process) = h.run("npm run dev");
    let id = json!({"terminal_id": "terminal-1"});
    h.editor.agent_manager.mark_session_active("other");
    h.editor
        .agent_manager
        .set_turn_id("other", h.turn.as_uuid().to_string());
    for name in ["read_terminal", "stop_terminal"] {
        let mut reply = h.call_from("other", name, id.clone());
        assert!(reply.try_recv().unwrap().is_err(), "{name}");
    }
    for directory in ["..", "/", "missing"] {
        let arguments = json!({"command": "ls", "directory": directory});
        let mut reply = h.call("run_in_terminal", arguments);
        assert!(reply.try_recv().unwrap().is_err(), "{directory}");
        assert!(h.script.take_process().is_none());
    }
}

#[test]
fn only_so_many_commands_run_at_once() {
    let mut h = Harness::new();
    let running: Vec<_> = (0..RUNNING_LIMIT).map(|_| h.run("sleep 60")).collect();
    let mut reply = h.call("run_in_terminal", json!({"command": "ls"}));
    let error = reply.try_recv().unwrap().unwrap_err();
    assert!(error.contains("terminal-1, terminal-2"), "{error}");
    for (_, mut process) in running {
        assert!(process.requests.try_recv().is_err(), "none was dropped");
    }
}

#[tokio::test]
async fn a_window_takes_the_command_over_without_interrupting_it() {
    let mut h = Harness::new();
    let mut screen = RenderBuffer::new(130, 24, &Style::default());
    let (mut reply, mut process) = h.run("cargo test");
    print(&process, "one\r\n\u{1b}]52;c;c2VjcmV0\u{7}");
    h.wait(10);
    h.editor.handle_watch_key(KeyCode::Char('t'));
    assert!(h.editor.current_buffer().terminal);
    assert_eq!(h.editor.busy_terminals(), ["cargo test"]);
    h.editor.render(&mut screen).unwrap();
    // The window has another size, and typing in it does not reach the program.
    assert!(matches!(
        process.requests.try_recv(),
        Ok(ProcessControl::Resize { .. })
    ));
    let key = Event::Key(KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE));
    h.editor.terminal_key_event(&key);
    h.editor.terminal_key_event(&Event::Paste("typed".into()));
    assert!(process.requests.try_recv().is_err());

    print(&process, "two\r\n");
    exit(process, 0);
    h.editor.service_terminals(&mut screen).await.unwrap();
    h.wait(10);
    let report = answer(&mut reply);
    assert_eq!(report["exit_code"], 0);
    assert_eq!(report["output"], "one\ntwo");
    assert_eq!(h.editor.current_buffer().contents(), "one\ntwo\n");
}

#[test]
fn long_output_keeps_its_start_and_end() {
    let lines: Vec<_> = (0..1000).map(|line| line.to_string()).collect();
    let text = lines.join("\n");
    let (clipped, missing) = clip(&text, 100, 40);
    assert!(missing);
    let clipped: Vec<_> = clipped.lines().collect();
    assert_eq!(clipped.len(), 101);
    assert_eq!(clipped[39..42], ["39", "[900 lines not shown]", "940"]);
    assert_eq!(clipped[100], "999");
    assert_eq!(clip("a\nb\n\n", 5, 0), ("a\nb".to_string(), false));
    let (tail, _) = clip(&text, 2, 0);
    assert_eq!(tail, "[998 lines not shown]\n998\n999");
    let wide = "x".repeat(1000);
    let (clipped, missing) = clip(&vec![wide.as_str(); 100].join("\n"), 200, 40);
    assert!(missing && clipped.len() < OUTPUT_BYTES + 100);
}

#[test]
fn questions_are_told_from_progress() {
    for text in [
        "Continue? ",
        "Password: ",
        "Overwrite [y/N] ",
        ">>> ",
        "Press Enter to go on",
        "version: (1.0.0-a) ",
    ] {
        assert!(is_question(text), "{text}");
    }
    for text in [
        "Compiling red",
        "[====>    ] 40%",
        "[ 40%]",
        "a (b) ",
        "Fetching: (3/5)",
        "downloading a -> b -> c>",
    ] {
        assert!(!is_question(text), "{text}");
    }
}

#[tokio::test]
async fn control_changes_hands_only_when_the_user_says_so() {
    let mut h = Harness::new();
    let mut screen = RenderBuffer::new(130, 24, &Style::default());
    let mut runtime = Runtime::new();
    let (mut reply, mut process) = h.run("npm init");
    print(&process, "name? ");
    h.wait(10);
    h.editor.handle_watch_key(KeyCode::Char('t'));
    h.editor.render(&mut screen).unwrap();
    let sent = |process: &mut ScriptedProcess| {
        let mut input = Vec::new();
        while let Ok(request) = process.requests.try_recv() {
            if let ProcessControl::Input(bytes) = request {
                input.extend(bytes);
            }
        }
        String::from_utf8(input).unwrap()
    };
    let title = |screen: &RenderBuffer, editor: &Editor| -> String {
        let row = editor.window().position.y;
        let cells = &screen.cells[row * 130..(row + 1) * 130];
        cells.iter().map(|cell| cell.c).collect()
    };
    assert!(title(&screen, &h.editor).contains("Agent has control"));
    let key = |code| Event::Key(KeyEvent::new(code, KeyModifiers::NONE));
    // Any typing explains itself, instead of freezing the output.
    let typed = h.editor.terminal_key_event(&key(KeyCode::Char('x')));
    assert_eq!(typed, Some(Some(KeyAction::Single(Action::Refresh))));
    let hint = h.editor.last_error.clone().unwrap_or_default();
    assert!(hint.contains("Ctrl-w Enter takes it"), "{hint}");
    assert_eq!(sent(&mut process), "");

    // The prefix offers it, and the title has the same action as a button.
    let ctrl_w = Event::Key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL));
    let Some(Some(KeyAction::Nested(keys))) = h.editor.terminal_key_event(&ctrl_w) else {
        panic!("no keys after the prefix");
    };
    let toggle = KeyAction::Single(Action::ToggleTerminalControl);
    assert_eq!(keys.get("Enter"), Some(&toggle));
    let row = h.editor.window().position.y as u16;
    let column = title(&screen, &h.editor)
        .chars()
        .take_while(|c| *c != 'T')
        .count() as u16;
    let click = |column| MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column,
        row,
        modifiers: KeyModifiers::NONE,
    };
    let clicked = h.editor.terminal_mouse_event(&click(column));
    assert_eq!(clicked, Some(Some(toggle)));
    let beside = h.editor.terminal_mouse_event(&click(3));
    assert_eq!(beside, Some(Some(KeyAction::Single(Action::Refresh))));

    h.editor
        .change_terminal_control(&mut screen, &mut runtime)
        .await
        .unwrap();
    assert!(title(&screen, &h.editor).contains("You have control"));
    assert!(h
        .editor
        .current_buffer()
        .name()
        .contains("You have control"));
    h.wait(10);
    let report = answer(&mut reply);
    assert_eq!(report["user_has_control"], true);
    assert_eq!(report["output"], "name?");
    h.editor.terminal_key_event(&key(KeyCode::Char('x')));
    assert_eq!(sent(&mut process), "x");
    print(&process, "red\r\nversion? ");
    h.editor.service_terminals(&mut screen).await.unwrap();
    h.wait(10_000);
    let id = json!({"terminal_id": "terminal-1"});
    let mut read = h.call("read_terminal", id.clone());
    h.wait(1);
    let report = answer(&mut read);
    assert_eq!(report["output"], "name? red\nversion?");
    assert!(report.get("waiting_for_input").is_none());
    let mut stop = h.call("stop_terminal", id.clone());
    let refused = stop.try_recv().unwrap().unwrap_err();
    assert!(refused.contains("user has control"), "{refused}");
    assert!(process.requests.try_recv().is_err());

    // Stopping the turn does not take it away from the user either.
    let waiting = json!({"terminal_id": "terminal-1", "wait_seconds": 60});
    let _read = h.call("read_terminal", waiting.clone());
    h.wait(1);
    h.cancelled.store(true, Ordering::Relaxed);
    h.wait(1);
    assert!(process.requests.try_recv().is_err());
    h.cancelled = Arc::new(AtomicBool::new(false));

    // Returning it is what the agent waits for.
    let mut read = h.call("read_terminal", waiting);
    h.wait(1);
    assert!(read.try_recv().is_err());
    h.editor
        .change_terminal_control(&mut screen, &mut runtime)
        .await
        .unwrap();
    h.wait(1);
    let report = answer(&mut read);
    assert_eq!(report["output"], "name? red\nversion?");
    assert!(
        report["note"].as_str().unwrap().contains("returned it"),
        "{report}"
    );
    let mut read = h.call("read_terminal", id);
    h.wait(1);
    assert!(answer(&mut read).get("note").is_none());
    h.editor.terminal_key_event(&key(KeyCode::Char('x')));
    assert_eq!(sent(&mut process), "");
}

#[tokio::test]
async fn one_key_answers_a_question_and_returning_control_goes_back() {
    let mut h = Harness::new();
    let mut screen = RenderBuffer::new(130, 24, &Style::default());
    let mut runtime = Runtime::new();
    let file = h.editor.current_buffer().id();
    let (_reply, process) = h.run("npm init");
    print(&process, "name? ");
    h.wait(10);
    h.wait(ASKS_AFTER.as_millis() as u64);
    let message = h.editor.last_error.clone().unwrap_or_default();
    assert_eq!(message, "npm init needs you · Alt-t answers it");
    h.editor.handle_watch_key(KeyCode::Char('t'));
    assert_eq!(h.editor.active_terminal_control(), Some(true));
    let message = h.editor.last_error.clone().unwrap_or_default();
    assert!(message.contains("Ctrl-w Enter goes back"), "{message}");
    h.editor
        .change_terminal_control(&mut screen, &mut runtime)
        .await
        .unwrap();
    assert_eq!(h.editor.current_buffer().id(), file);

    // Taking control without a question stays in the terminal.
    print(&process, "red\r\n");
    h.editor.service_terminals(&mut screen).await.unwrap();
    h.wait(1);
    h.wait(ASKS_AFTER.as_millis() as u64);
    h.editor.handle_watch_key(KeyCode::Char('t'));
    assert_eq!(h.editor.active_terminal_control(), Some(false));
    for yours in [true, false] {
        h.editor
            .change_terminal_control(&mut screen, &mut runtime)
            .await
            .unwrap();
        assert_eq!(h.editor.active_terminal_control(), Some(yours));
    }

    // It is over, so there is nothing to hand over.
    exit(process, 3);
    h.editor.service_terminals(&mut screen).await.unwrap();
    h.wait(1);
    let mut read = h.call("read_terminal", json!({"terminal_id": "terminal-1"}));
    h.wait(1);
    assert_eq!(answer(&mut read)["exit_code"], 3);
    h.editor
        .change_terminal_control(&mut screen, &mut runtime)
        .await
        .unwrap();
    let message = h.editor.last_error.clone().unwrap_or_default();
    assert!(message.contains("change hands"), "{message}");
}

/// Claude Code leaves running a command to Red.
#[cfg(unix)]
#[test]
fn a_command_red_runs_itself_is_watched_and_ends_with_its_conversation() {
    let mut h = Harness::new();
    h.script.run_locally();
    let mut reply = h.call(
        "run_in_terminal",
        json!({"command": "echo \"$GIT_PAGER $TERM\"; test -t 0 && echo tty; exit 3"}),
    );
    let report = settle(&mut h, &mut reply);
    assert_eq!(report["exit_code"], 3);
    assert_eq!(report["output"], "cat xterm-256color\ntty");

    let _server = h.call("run_in_terminal", json!({"command": "echo up; sleep 600"}));
    assert_eq!(h.editor.busy_terminals().len(), 1);
    h.script.lose("gone");
    while h.editor.agent_manager.agents_mut().poll().is_some() {}
    for _ in 0..500 {
        h.wait(0);
        if h.editor.busy_terminals().is_empty() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("the command outlived its conversation");
}

#[cfg(unix)]
fn settle(h: &mut Harness, reply: &mut Reply) -> Value {
    for _ in 0..500 {
        h.wait(0);
        if let Ok(result) = reply.try_recv() {
            return result.unwrap();
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("no answer");
}
