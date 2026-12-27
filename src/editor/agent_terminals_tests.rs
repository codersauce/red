use super::{super::terminal_control::Control, *};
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

pub(in crate::editor) const SESSION: &str = "chat";

pub(in crate::editor) type Reply = oneshot::Receiver<Result<Value, String>>;

pub(in crate::editor) struct Harness {
    pub(in crate::editor) editor: Editor,
    pub(in crate::editor) script: Script,
    pub(in crate::editor) turn: TurnId,
    pub(in crate::editor) cancelled: Arc<AtomicBool>,
    root: tempfile::TempDir,
    pub(in crate::editor) now: Instant,
}

impl Harness {
    pub(in crate::editor) fn new() -> Self {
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

    pub(in crate::editor) fn call_from(
        &mut self,
        session: &str,
        name: &str,
        arguments: Value,
    ) -> Reply {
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

    pub(in crate::editor) fn call(&mut self, name: &str, arguments: Value) -> Reply {
        self.call_from(SESSION, name, arguments)
    }

    fn run(&mut self, command: &str) -> (Reply, ScriptedProcess) {
        let reply = self.call("run_in_terminal", json!({"command": command}));
        let process = self.script.take_process().expect("nothing was started");
        (reply, process)
    }

    pub(in crate::editor) fn wait(&mut self, ms: u64) {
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

pub(in crate::editor) fn answer(reply: &mut Reply) -> Value {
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
            "terminal": "main",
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
    let mut again = h.call("read_terminal", json!({"terminal": "main"}));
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

    let id = json!({"terminal": "main", "wait_seconds": 60});
    let mut read = h.call("read_terminal", id);
    h.wait(1);
    assert!(read.try_recv().is_err(), "it waits for more");
    let mut stop = h.call("stop_terminal", json!({"terminal": "main"}));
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
    let id = json!({"terminal": "main"});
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

/// Ends a command and lets the agent hear about it.
fn finish(h: &mut Harness, process: ScriptedProcess, code: u32) {
    exit(process, code);
    h.wait(1);
}

#[test]
fn a_name_is_used_again_and_each_command_reports_only_itself() {
    let mut h = Harness::new();
    let tests = |command: &str| json!({"command": command, "terminal": "tests"});
    let mut first = h.call("run_in_terminal", tests("cargo test"));
    let process = h.script.take_process().unwrap();
    print(&process, "one failed\r\n");
    h.wait(1);

    // It is busy, so nothing else starts in it. Another name is free.
    let mut busy = h.call("run_in_terminal", tests("ls"));
    let error = busy.try_recv().unwrap().unwrap_err();
    assert!(error.contains("still running `cargo test`"), "{error}");
    assert!(h.script.take_process().is_none());
    let (_server, _process) = h.run("npm run dev");
    finish(&mut h, process, 101);
    let report = answer(&mut first);
    assert_eq!(report["terminal"], "tests");
    assert_eq!(report["output"], "one failed");

    let mut second = h.call("run_in_terminal", tests("cargo test"));
    let process = h.script.take_process().unwrap();
    print(&process, "all passed\r\n");
    h.wait(1);
    finish(&mut h, process, 0);
    let report = answer(&mut second);
    assert_eq!(report["output"], "all passed");
    assert_eq!(report["exit_code"], 0);
    let mut read = h.call("read_terminal", json!({"terminal": "tests"}));
    h.wait(1);
    assert_eq!(answer(&mut read)["output"], "all passed");
    // The user can scroll up to the first.
    let key = h.editor.agent_terminals.runs[0].key.clone();
    let session = h.editor.agent_run_session(&key).unwrap();
    let all = session.transcript().unwrap().text;
    let lines: Vec<_> = all.trim_end().lines().collect();
    assert_eq!(lines.len(), 4, "{all}");
    assert!(lines[1].starts_with("── ✗ cargo test · exit 101 · "));
    assert!(lines[3].starts_with("── ✓ cargo test · "));
    assert!(is_chapter_end(lines[1]) && !is_chapter_end(lines[0]));
}

#[test]
fn a_conversation_keeps_a_few_terminals_and_reuses_the_one_idle_longest() {
    let mut h = Harness::new();
    let mut running = Vec::new();
    for name in ["a", "b", "c", "d"] {
        let call = json!({"command": "sleep 60", "terminal": name});
        let reply = h.call("run_in_terminal", call);
        running.push((reply, h.script.take_process().unwrap()));
    }
    let more = json!({"command": "ls", "terminal": "e"});
    let mut refused = h.call("run_in_terminal", more.clone());
    let error = refused.try_recv().unwrap().unwrap_err();
    assert!(error.contains("a, b, c, d"), "{error}");
    let unnamed = h.call("run_in_terminal", json!({"command": "ls"}));
    assert!({ unnamed }.try_recv().unwrap().is_err());

    for at in [2, 1] {
        let (_, process) = running.remove(at);
        finish(&mut h, process, 0);
    }
    let _reply = h.call("run_in_terminal", more);
    let _process = h.script.take_process().unwrap();
    let names: Vec<_> = h
        .editor
        .agent_terminals
        .runs
        .iter()
        .map(|run| run.key.id.as_str())
        .collect();
    assert_eq!(names, ["a", "b", "e", "d"]);
    let mut gone = h.call("read_terminal", json!({"terminal": "c"}));
    assert!(gone.try_recv().unwrap().is_err());
    for (_, mut process) in running {
        assert!(process.requests.try_recv().is_err(), "none was dropped");
    }
}

#[tokio::test]
async fn a_window_shows_the_next_command_and_leaves_a_reader_alone() {
    let mut h = Harness::new();
    let mut screen = RenderBuffer::new(130, 24, &Style::default());
    let mut runtime = Runtime::new();
    let (_reply, process) = h.run("cargo build");
    print(&process, "built\r\n");
    h.wait(1);
    h.editor.handle_watch_key(KeyCode::Char('t'));
    exit(process, 0);
    h.editor.service_terminals(&mut screen).await.unwrap();
    h.wait(1);
    let window = h.editor.window().id;
    assert_eq!(h.editor.active_terminal_control(), Some(Control::Idle));

    let (_reply, process) = h.run("cargo test");
    print(&process, "testing\r\n");
    h.editor.service_terminals(&mut screen).await.unwrap();
    h.editor.render(&mut screen).unwrap();
    assert_eq!(h.editor.window().id, window);
    assert_eq!(h.editor.active_terminal_control(), Some(Control::Agent));
    let shown = |screen: &RenderBuffer| screen.cells.iter().map(|cell| cell.c).collect::<String>();
    assert!(shown(&screen).contains("testing"));
    assert!(!shown(&screen).contains("built"));
    assert!(
        h.editor.agent_watch_window().is_none(),
        "one view is enough"
    );

    // Someone who searches the output keeps their place when the next one starts.
    h.editor
        .freeze_terminal(&mut screen, &mut runtime)
        .await
        .unwrap();
    exit(process, 1);
    h.editor.service_terminals(&mut screen).await.unwrap();
    h.wait(1);
    let before = h.editor.current_buffer().contents();
    let (_reply, process) = h.run("cargo test");
    print(&process, "again\r\n");
    h.editor.service_terminals(&mut screen).await.unwrap();
    assert_eq!(h.editor.current_buffer().contents(), before);
    h.editor
        .resume_terminal(&mut screen, &mut runtime)
        .await
        .unwrap();
    assert!(shown(&screen).contains("again"));

    // The ends of commands are places to jump to.
    exit(process, 0);
    h.editor.service_terminals(&mut screen).await.unwrap();
    h.wait(1);
    h.editor
        .freeze_terminal(&mut screen, &mut runtime)
        .await
        .unwrap();
    let line = |editor: &Editor| {
        let at = editor.window().vtop + editor.window().cy;
        let text = editor.current_buffer().contents();
        text.lines().nth(at).unwrap_or_default().to_string()
    };
    // The cursor starts on the last one.
    for expected in ["✗ cargo test", "✓ cargo build", "✓ cargo build"] {
        h.editor.go_to_terminal_chapter(false);
        assert!(line(&h.editor).contains(expected), "{}", line(&h.editor));
    }
    h.editor.go_to_terminal_chapter(true);
    assert!(line(&h.editor).contains("✗ cargo test"));
}

#[tokio::test]
async fn one_window_goes_through_the_terminals_and_closing_it_keeps_them() {
    let mut h = Harness::new();
    let mut screen = RenderBuffer::new(130, 24, &Style::default());
    let open = |h: &mut Harness, name: &str| {
        let call = json!({"command": format!("run {name}"), "terminal": name});
        drop(h.call("run_in_terminal", call));
        h.cancelled = Arc::new(AtomicBool::new(false));
        let process = h.script.take_process().unwrap();
        print(&process, &format!("from {name}\r\n"));
        process
    };
    let _tests = open(&mut h, "tests");
    let server = open(&mut h, "server");
    for run in &mut h.editor.agent_terminals.runs {
        run.waiters.clear();
    }
    print(&server, "Local: http://127.0.0.1:5173/app.\r\n");
    h.wait(1);
    h.wait(300);
    h.editor.handle_watch_key(KeyCode::Char('t'));
    h.editor.render(&mut screen).unwrap();
    let rows =
        |screen: &RenderBuffer| -> String { screen.cells.iter().map(|cell| cell.c).collect() };
    let windows = h.editor.window_manager.window_count();
    assert!(rows(&screen).contains("from server"));
    assert!(rows(&screen).contains(" localhost:5173/app ↗ "));
    assert!(rows(&screen).contains(" tests ● "));
    for name in ["tests", "server", "tests"] {
        h.editor.next_terminal();
        h.editor.service_terminals(&mut screen).await.unwrap();
        h.editor.render(&mut screen).unwrap();
        assert!(rows(&screen).contains(&format!("from {name}")), "{name}");
        assert_eq!(h.editor.window_manager.window_count(), windows);
    }
    assert_eq!(h.editor.busy_terminals().len(), 2);

    // A hidden one shows its next command in the preview again.
    finish(&mut h, server, 0);
    h.editor.service_terminals(&mut screen).await.unwrap();
    h.wait(1);
    let _server = open(&mut h, "server");
    h.wait(1);
    let key = h.editor.agent_terminals.runs[1].key.clone();
    assert!(h.editor.agent_watch.has_screen(&key));
}

/// Follows the agent from its pane, beside a file with the cursor on its last line.
fn follow(rows: u16) -> Harness {
    use crate::plugin::{PanelConfig, PanelSide, TextPanelComposerConfig};
    let mut h = Harness::new();
    let mut screen = RenderBuffer::new(130, 24, &Style::default());
    h.editor.config.agent.follow_tool_calls = true;
    h.editor.test_create_text_panel(
        "agent-conversation",
        PanelConfig {
            side: PanelSide::Left,
            width: 40,
            composer: Some(TextPanelComposerConfig {
                placeholder: String::new(),
                rows: 3,
            }),
            ..Default::default()
        },
    );
    h.editor.resize_terminal_surface(130, rows, &mut screen);
    let text: String = (0..80).map(|line| format!("line {line}\n")).collect();
    let index = h
        .editor
        .add_test_buffer(Buffer::new(Some("long.txt".into()), text));
    h.editor.window_mut().vtop = 10;
    h.editor.window_mut().cy = usize::from(rows) - 6;
    assert_eq!(h.editor.window().buffer_index, index);
    h.editor
        .test_focus_text_panel_composer("agent-conversation");
    h
}

/// Starts a command in a terminal and waits until it is worth watching.
fn watch(h: &mut Harness, name: &str) -> (Reply, ScriptedProcess) {
    let call = json!({"command": format!("run {name}"), "terminal": name});
    let reply = h.call("run_in_terminal", call);
    h.cancelled = Arc::new(AtomicBool::new(false));
    let process = h.script.take_process().unwrap();
    print(&process, &format!("from {name}\r\n"));
    assert!(!h.editor.reveal_agent_command_at(h.now), "too early");
    h.wait(300);
    h.editor.reveal_agent_command_at(h.now);
    (reply, process)
}

/// The names of the terminals on screen, in tree order, with a dot for a file.
fn on_screen(h: &Harness) -> Vec<String> {
    let windows = h.editor.window_manager.windows().into_iter();
    windows
        .map(|window| {
            let id = h.editor.window_terminal(window);
            let pane = id.and_then(|id| h.editor.terminals.pane(id));
            pane.and_then(|pane| pane.agent.as_ref())
                .map_or(".".to_string(), |key| key.id.clone())
        })
        .collect()
}

#[tokio::test]
async fn each_new_terminal_gets_a_split_and_taking_control_moves_nothing() {
    let mut h = follow(60);
    let mut screen = RenderBuffer::new(130, 60, &Style::default());
    let mut runtime = Runtime::new();
    let file = h.editor.window().clone();
    let line = file.vtop + file.cy;
    let _tests = watch(&mut h, "tests");
    assert_eq!(on_screen(&h), [".", "tests"]);
    let _repl = watch(&mut h, "repl");
    assert_eq!(on_screen(&h), [".", "tests", "repl"]);

    // The user is where they were: in the Agent pane, with the same line in their file.
    let editor = &h.editor;
    assert_eq!(
        editor.panel_manager.focused_panel_id(),
        Some("agent-conversation")
    );
    let window = editor.window();
    assert_eq!(
        (window.id, window.buffer_index),
        (file.id, file.buffer_index)
    );
    assert_eq!(window.vtop + window.cy, line);
    assert!(window.cy < window.inner_height());
    // The file is not made smaller for the second one.
    assert_eq!(window.size.1, editor.window_manager.windows()[0].size.1);
    assert!(window.size.1 >= 28, "{}", window.size.1);
    h.editor.render(&mut screen).unwrap();
    let shown: String = screen.cells.iter().map(|cell| cell.c).collect();
    for text in ["from tests", "from repl", &format!("line {line}")] {
        assert!(shown.contains(text), "{text}");
    }

    let places = |h: &Harness| -> Vec<_> {
        let windows = h.editor.window_manager.windows().into_iter();
        windows.map(|w| (w.id, w.position, w.size)).collect()
    };
    let before = places(&h);
    h.editor.handle_watch_key(KeyCode::Char('t'));
    h.editor
        .change_terminal_control(&mut screen, &mut runtime)
        .await
        .unwrap();
    assert_eq!(h.editor.active_terminal_control(), Some(Control::User));
    assert_eq!(places(&h), before);
}

#[test]
fn terminals_started_together_each_get_a_split() {
    let mut h = follow(60);
    for name in ["one", "two"] {
        let call = json!({"command": "sleep 50", "terminal": name});
        drop(h.call("run_in_terminal", call));
        h.cancelled = Arc::new(AtomicBool::new(false));
    }
    for run in &mut h.editor.agent_terminals.runs {
        run.waiters.clear();
    }
    h.now += Duration::from_millis(300);
    assert!(h.editor.reveal_agent_command_at(h.now));
    assert_eq!(on_screen(&h), [".", "one", "two"]);
    assert!(h.editor.agent_watch_window().is_none());
    assert!(!h.editor.reveal_agent_command_at(h.now));
}

/// The rows of the last window at `now`, and the background of each.
fn split_rows(h: &mut Harness, now: Instant) -> Vec<(String, Option<crate::color::Color>)> {
    let mut screen = RenderBuffer::new(130, 60, &Style::default());
    h.editor.render(&mut screen).unwrap();
    let window = h.editor.window_manager.windows().pop().unwrap().clone();
    h.editor.render_agent_title_at(&mut screen, &window, now);
    h.editor.render_agent_glow(&mut screen, &window);
    let (left, top) = (window.position.x, window.position.y);
    (top..top + window.inner_height())
        .map(|row| {
            let cells = &screen.cells[row * 130 + left..row * 130 + left + window.inner_width()];
            let text: String = cells.iter().map(|cell| cell.c).collect();
            (text.trim_end().to_string(), cells[60].style.bg)
        })
        .collect()
}

#[tokio::test]
async fn a_split_types_its_command_and_points_at_the_first_error() {
    let mut h = follow(60);
    let mut screen = RenderBuffer::new(130, 60, &Style::default());
    let (_reply, process) = watch(&mut h, "tests");
    let opened = Instant::now();
    let rows = split_rows(&mut h, opened);
    assert!(rows[1].0.starts_with("◆ $"), "{}", rows[1].0);
    assert!(rows[1].0.ends_with('▌'), "{}", rows[1].0);
    let rows = split_rows(&mut h, opened + Duration::from_secs(1));
    assert_eq!(rows[1].0, "◆ $ run tests");
    assert_eq!(rows[2].0, " from tests");
    let plain = rows[2].1;

    // New lines stand out for a moment.
    h.editor.service_terminals(&mut screen).await.unwrap();
    print(&process, "building\r\nerror: no luck\r\nmore\r\n");
    h.editor.service_terminals(&mut screen).await.unwrap();
    let rows = split_rows(&mut h, opened + Duration::from_secs(1));
    assert_eq!(rows[4].0, " error: no luck");
    assert_eq!(rows[2].1, plain);
    assert_ne!(rows[4].1, plain);

    exit(process, 1);
    h.editor.service_terminals(&mut screen).await.unwrap();
    h.wait(1);
    h.editor.service_terminals(&mut screen).await.unwrap();
    std::thread::sleep(Duration::from_millis(600));
    let ended = h.now;
    // The marker leaves the command for the error.
    let rows = split_rows(&mut h, ended);
    assert!(rows[1].0.starts_with("◆ $"), "{}", rows[1].0);
    let rows = split_rows(&mut h, ended + Duration::from_secs(1));
    assert!(
        rows[0].0.contains("Failed with exit code 1"),
        "{}",
        rows[0].0
    );
    assert_eq!(rows[1].0, "  $ run tests");
    assert_eq!(rows[4].0, "◆error: no luck");
    assert_ne!(rows[4].1, plain);
    assert_eq!(rows[3].1, plain);

    // The next one that passes is worth a few sparks.
    let (_reply, process) = watch(&mut h, "tests");
    exit(process, 0);
    h.editor.service_terminals(&mut screen).await.unwrap();
    h.wait(1);
    let ended = h.now;
    let rows = split_rows(&mut h, ended + Duration::from_millis(150));
    assert!(rows[0].0.contains("Passed on try 2"), "{}", rows[0].0);
    assert!(
        rows[0].0.matches(['✧', '✦', '·']).count() > 4,
        "{}",
        rows[0].0
    );
    let rows = split_rows(&mut h, ended + Duration::from_secs(1));
    assert_eq!(rows[1].0, "◆ $ run tests");
    assert_eq!(rows[0].1, plain);
}

/// The next command returns a frozen terminal to its program, wherever the user is.
#[tokio::test]
async fn a_command_in_a_frozen_terminal_leaves_the_users_file_alone() {
    let mut h = follow(60);
    let mut screen = RenderBuffer::new(130, 60, &Style::default());
    let mut runtime = Runtime::new();
    let file = h.editor.window().clone();
    let index = file.buffer_index;
    h.editor.panel_manager.focus_editor();
    let saved = h.editor.current_buffer().contents();
    let edit = Action::InsertString("unsaved ".into());
    h.editor
        .execute(&edit, &mut screen, &mut runtime)
        .await
        .unwrap();
    assert!(h.editor.current_buffer().is_dirty());
    let before = |h: &Harness| {
        let buffer = &h.editor.buffer_manager[index];
        let window = h.editor.window_manager.window(file.id).unwrap();
        (
            buffer.contents(),
            buffer.is_dirty(),
            buffer.revision(),
            (window.cx, window.cy, window.vtop, window.wrap),
        )
    };
    h.editor
        .test_focus_text_panel_composer("agent-conversation");
    let users = before(&h);
    let (_reply, process) = watch(&mut h, "tests");
    finish(&mut h, process, 0);
    h.editor.service_terminals(&mut screen).await.unwrap();
    h.wait(1);
    h.editor.handle_watch_key(KeyCode::Char('t'));
    let terminal = h.editor.current_buffer().id();
    h.editor
        .freeze_terminal(&mut screen, &mut runtime)
        .await
        .unwrap();
    assert!(h.editor.current_buffer().contents().contains("from tests"));
    h.editor.focus_target(&FocusTarget::Window(file.id));
    assert_eq!(
        h.editor.current_buffer().id(),
        h.editor.buffer_manager[index].id()
    );
    let users = (users.0, users.1, users.2, before(&h).3);

    let _again = watch(&mut h, "tests");
    assert_eq!(before(&h), users);
    assert!(!h.editor.terminals.pane(terminal).unwrap().is_frozen());
    let at = h.editor.preview_buffer_index(terminal).unwrap();
    assert_eq!(h.editor.buffer_manager[at].contents().trim(), "");
    h.editor
        .execute(&Action::Undo, &mut screen, &mut runtime)
        .await
        .unwrap();
    assert_eq!(h.editor.current_buffer().contents(), saved);
}

#[tokio::test]
async fn reduced_motion_keeps_a_split_still() {
    let mut h = follow(60);
    let mut screen = RenderBuffer::new(130, 60, &Style::default());
    h.editor.config.agent.reduced_motion = true;
    let (_reply, process) = watch(&mut h, "tests");
    let now = Instant::now();
    assert_eq!(split_rows(&mut h, now)[1].0, "◆ $ run tests");
    h.editor.service_terminals(&mut screen).await.unwrap();
    print(&process, "building\r\n");
    h.editor.service_terminals(&mut screen).await.unwrap();
    let rows = split_rows(&mut h, now);
    assert_eq!(rows[3].0, " building");
    assert_eq!(rows[3].1, rows[5].1);
}

#[tokio::test]
async fn the_preview_never_covers_a_terminal_and_a_closed_one_stays_closed() {
    let mut h = follow(60);
    let mut screen = RenderBuffer::new(130, 60, &Style::default());
    let file = h.editor.window().id;
    let (_reply, process) = watch(&mut h, "tests");
    h.editor.handle_watch_key(KeyCode::Char('t'));
    assert!(h.editor.current_buffer().terminal);
    h.editor
        .test_focus_text_panel_composer("agent-conversation");
    assert_eq!(h.editor.agent_preview_window().unwrap().id, file);

    finish(&mut h, process, 0);
    h.editor.service_terminals(&mut screen).await.unwrap();
    h.wait(1);
    assert!(h.editor.update_window_layout(WindowManager::close_window));
    assert_eq!(on_screen(&h), ["."]);
    let _again = watch(&mut h, "tests");
    assert_eq!(on_screen(&h), ["."]);
    assert_eq!(h.editor.agent_watch_window().unwrap().id, file);
    // The shortcut brings it back.
    h.editor.handle_watch_key(KeyCode::Char('t'));
    assert_eq!(on_screen(&h), [".", "tests"]);
}

#[tokio::test]
async fn without_room_a_new_terminal_takes_the_window_of_a_finished_one() {
    let mut h = follow(28);
    let mut screen = RenderBuffer::new(130, 28, &Style::default());
    let (_one, first) = watch(&mut h, "one");
    let (_two, _second) = watch(&mut h, "two");
    // Both run, so the second has to do with the preview.
    assert_eq!(on_screen(&h), [".", "one"]);
    assert!(h.editor.agent_watch_window().is_some());

    finish(&mut h, first, 0);
    h.editor.service_terminals(&mut screen).await.unwrap();
    h.wait(1);
    let before = h.editor.window().id;
    // How it ended stays in sight until something new starts.
    h.wait(1000);
    assert_eq!(on_screen(&h), [".", "one"]);
    let _three = watch(&mut h, "three");
    assert_eq!(on_screen(&h), [".", "three"]);
    assert_eq!(h.editor.window().id, before);
    assert_eq!(
        h.editor.panel_manager.focused_panel_id(),
        Some("agent-conversation")
    );
    // The one that made room can still be read.
    let key = h.editor.agent_terminals.runs[0].key.clone();
    assert!(h.editor.terminals.has_agent_pane(&key));
}

#[tokio::test]
async fn without_room_or_follow_no_split_opens_by_itself() {
    let mut h = follow(14);
    let _tests = watch(&mut h, "tests");
    assert_eq!(on_screen(&h), ["."]);
    assert!(h.editor.agent_watch_window().is_some());

    let mut h = follow(60);
    h.editor.config.agent.follow_tool_calls = false;
    let _tests = watch(&mut h, "tests");
    assert_eq!(on_screen(&h), ["."]);
}

/// An idle terminal is a place to work for the user, and the agent gets it back.
#[cfg(unix)]
#[tokio::test]
async fn an_idle_terminal_opens_the_users_shell_until_it_is_returned() {
    let mut h = Harness::new();
    let mut screen = RenderBuffer::new(130, 24, &Style::default());
    let mut runtime = Runtime::new();
    h.editor.config.terminal.shell = Some("/bin/sh".to_string());
    let (_reply, process) = h.run("make");
    h.wait(1);
    h.editor.handle_watch_key(KeyCode::Char('t'));
    print(&process, "made it\r\n");
    exit(process, 4);
    h.editor.service_terminals(&mut screen).await.unwrap();
    h.wait(1);
    h.editor
        .change_terminal_control(&mut screen, &mut runtime)
        .await
        .unwrap();
    assert_eq!(h.editor.active_terminal_control(), Some(Control::User));
    let id = h.editor.current_buffer().id();
    let pane = h.editor.terminals.pane_mut(id).unwrap();
    pane.session_mut().paste("echo mine\n");
    let mut busy = h.call(
        "run_in_terminal",
        json!({"command": "ls", "terminal": "main"}),
    );
    let error = busy.try_recv().unwrap().unwrap_err();
    assert!(error.contains("the user is working"), "{error}");
    for _ in 0..500 {
        h.editor.service_terminals(&mut screen).await.unwrap();
        h.wait(1);
        let mut read = h.call("read_terminal", json!({"terminal": "main"}));
        h.wait(1);
        let report = answer(&mut read);
        assert_eq!(report["user_has_control"], true);
        // The agent still learns how its own command went.
        assert_eq!(
            report["previous_command"],
            json!({"command": "make", "exit_code": 4, "output": "made it"})
        );
        let pane = h.editor.terminals.pane(id).unwrap();
        if report["output"].as_str().unwrap().contains("\nmine") && !pane.session.is_busy() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    h.editor
        .change_terminal_control(&mut screen, &mut runtime)
        .await
        .unwrap();
    for _ in 0..500 {
        h.editor.service_terminals(&mut screen).await.unwrap();
        h.wait(1);
        if h.editor.active_terminal_control() == Some(Control::Idle) {
            let (_reply, _process) = h.run("make");
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("the agent did not get its terminal back");
}

#[test]
fn only_an_address_on_this_computer_becomes_a_link() {
    for (text, expected) in [
        (
            "  Local:   http://localhost:5173/",
            Some("http://localhost:5173/"),
        ),
        ("on http://0.0.0.0:8000.", Some("http://localhost:8000")),
        (
            "(https://[::1]:3000/a_b?x=1)",
            Some("https://localhost:3000/a_b"),
        ),
        ("http://localhost.evil.com:80/ http://10.0.0.2:80/", None),
        ("http://localhost:99999/", None),
        ("file://localhost:80/", None),
    ] {
        assert_eq!(local_address(text).as_deref(), expected, "{text}");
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
    // It stays live for the next command, and reads like a buffer once frozen.
    let mut runtime = Runtime::new();
    h.editor
        .freeze_terminal(&mut screen, &mut runtime)
        .await
        .unwrap();
    let text = h.editor.current_buffer().contents();
    assert!(text.starts_with("one\ntwo\n── ✓ cargo test · "), "{text}");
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
    let id = json!({"terminal": "main"});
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
    let waiting = json!({"terminal": "main", "wait_seconds": 60});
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
    assert_eq!(h.editor.active_terminal_control(), Some(Control::User));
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
    assert_eq!(h.editor.active_terminal_control(), Some(Control::Agent));
    for control in [Control::User, Control::Agent] {
        h.editor
            .change_terminal_control(&mut screen, &mut runtime)
            .await
            .unwrap();
        assert_eq!(h.editor.active_terminal_control(), Some(control));
    }

    // After the conversation, there is nobody to hand it over to.
    exit(process, 3);
    h.editor.service_terminals(&mut screen).await.unwrap();
    h.wait(1);
    let mut read = h.call("read_terminal", json!({"terminal": "main"}));
    h.wait(1);
    assert_eq!(answer(&mut read)["exit_code"], 3);
    h.editor.forget_agent_commands();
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

/// A command can end the moment it has its answer.
#[tokio::test]
async fn the_key_goes_back_even_if_the_answer_ended_the_command() {
    let mut h = Harness::new();
    let mut screen = RenderBuffer::new(130, 24, &Style::default());
    let mut runtime = Runtime::new();
    let file = h.editor.current_buffer().id();
    let (_reply, process) = h.run("npm init");
    print(&process, "name? ");
    h.wait(10);
    h.wait(ASKS_AFTER.as_millis() as u64);
    h.editor.handle_watch_key(KeyCode::Char('t'));
    exit(process, 0);
    h.editor.service_terminals(&mut screen).await.unwrap();
    h.wait(1);
    assert_eq!(h.editor.active_terminal_control(), Some(Control::Idle));
    h.editor.render(&mut screen).unwrap();
    let drawn: String = screen.cells.iter().map(|cell| cell.c).collect();
    assert!(drawn.contains("Go back") && !drawn.contains("Open shell"));
    h.editor
        .change_terminal_control(&mut screen, &mut runtime)
        .await
        .unwrap();
    assert_eq!(h.editor.current_buffer().id(), file);

    // Coming back later is not about the answer any more.
    h.editor.config.terminal.shell = Some("/bin/sh".to_string());
    h.editor.handle_watch_key(KeyCode::Char('t'));
    h.editor
        .change_terminal_control(&mut screen, &mut runtime)
        .await
        .unwrap();
    assert_eq!(h.editor.active_terminal_control(), Some(Control::User));
}
