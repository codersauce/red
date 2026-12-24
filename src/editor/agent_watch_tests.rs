use super::*;
use crate::{
    config::Config,
    lsp::LspManager,
    plugin::{PanelConfig, PanelSide, TextPanelComposerConfig},
    theme::Theme,
};

const WIDTH: usize = 130;
const HEIGHT: usize = 24;
const SESSION: &str = "chat";

struct Harness {
    editor: Editor,
    screen: RenderBuffer,
    now: Instant,
}

impl Harness {
    fn new() -> Self {
        let mut config: Config = toml::from_str(include_str!("../../default_config.toml")).unwrap();
        config.lsp.servers.clear();
        config.clipboard.enabled = false;
        config.agent.follow_tool_calls = true;
        config.agent.reduced_motion = false;
        let lsp = Box::new(LspManager::new(config.lsp.clone()));
        let source = Buffer::new(Some("source.txt".into()), "my draft\nsecond\n".into());
        let mut editor =
            Editor::with_size(lsp, WIDTH, HEIGHT, config, Theme::default(), vec![source]).unwrap();
        editor.test_disable_terminal_output();
        editor.test_create_text_panel(
            "agent-conversation",
            PanelConfig {
                title: Some("Agent".into()),
                side: PanelSide::Left,
                width: 40,
                composer: Some(TextPanelComposerConfig {
                    placeholder: String::new(),
                    rows: 3,
                }),
                ..Default::default()
            },
        );
        editor.test_focus_text_panel_composer("agent-conversation");
        editor.agent_manager.mark_session_active(SESSION);
        Self {
            editor,
            screen: RenderBuffer::new(WIDTH, HEIGHT, &Style::default()),
            now: Instant::now(),
        }
    }

    fn event(&mut self, event: CommandEvent) {
        self.editor.agent_command_event_at(SESSION, event, self.now);
    }

    fn start(&mut self, id: &str, command: &str) {
        self.event(CommandEvent::Started {
            id: id.into(),
            command: command.into(),
            cwd: "/work".into(),
        });
    }

    fn output(&mut self, id: &str, text: &str) {
        self.event(CommandEvent::Output {
            id: id.into(),
            text: text.into(),
        });
    }

    fn finish(&mut self, id: &str, outcome: CommandOutcome) {
        self.event(CommandEvent::Finished {
            id: id.into(),
            output: None,
            outcome,
            elapsed: None,
        });
    }

    /// Moves the clock, then does what the main loop does. Returns whether it painted.
    fn wait(&mut self, ms: u64) -> bool {
        self.now += Duration::from_millis(ms);
        if !self.editor.poll_agent_watch_at(self.now) {
            return false;
        }
        self.screen = RenderBuffer::new(WIDTH, HEIGHT, &Style::default());
        self.editor.paint_agent_watch_at(&mut self.screen, self.now);
        true
    }

    fn rows(&self) -> Vec<String> {
        let row = |row: &[crate::editor::render_buffer::Cell]| -> String {
            row.iter().map(|cell| cell.c).collect()
        };
        self.screen
            .cells
            .chunks(WIDTH)
            .map(|cells| row(cells).trim_end().to_string())
            .collect()
    }

    /// The preview without what is left of the active window.
    fn preview(&self) -> Vec<String> {
        let left = self.editor.window().position.x;
        let top = self.editor.window().position.y;
        self.rows()[top..]
            .iter()
            .map(|row| row.chars().skip(left).collect())
            .collect()
    }

    fn shown(&self) -> Option<&str> {
        Some(self.editor.agent_watch.shown.as_ref()?.id.as_str())
    }

    fn background(&self, row: usize) -> Option<Color> {
        let window = self.editor.window();
        let at = (window.position.y + row) * WIDTH + window.position.x + 40;
        self.screen.cells[at].style.bg
    }
}

#[test]
fn a_command_takes_over_only_after_running_for_a_moment() {
    let mut h = Harness::new();
    h.start("a", "cargo test");
    assert!(!h.wait(200));
    assert_eq!(h.shown(), None);
    h.output("a", "running 3 tests\n");
    assert!(h.wait(100));
    assert_eq!(h.shown(), Some("a"));
    h.wait(600);
    let preview = h.preview();
    assert!(
        preview[0].contains("Agent terminal · Running · 0s"),
        "{preview:?}"
    );
    assert!(preview[0].contains("Alt-t open"), "{preview:?}");
    assert_eq!(preview[1], "◆ $ cargo test");
    assert_eq!(preview[2], "  running 3 tests");
}

#[test]
fn quick_commands_stay_in_activity_but_can_be_shown_on_request() {
    let mut h = Harness::new();
    h.start("a", "rg needle");
    h.output("a", "src/a.rs: needle\n");
    h.wait(100);
    h.finish("a", CommandOutcome::Passed);
    h.wait(1000);
    assert_eq!(h.shown(), None);
    assert!(h.editor.handle_follow_key(KeyCode::Char('t')));
    assert_eq!(h.shown(), Some("a"));
    h.wait(1000);
    assert_eq!(h.preview()[2], "  src/a.rs: needle");
}

#[test]
fn the_command_types_itself_without_waiting_for_output() {
    let mut h = Harness::new();
    h.start("a", "make all");
    h.output("a", "compiling\n");
    h.wait(300);
    assert_eq!(h.preview()[2], "  compiling");
    assert!(h.preview()[1].contains("$ ▌"));
    h.wait(200);
    assert!(h.preview()[1].contains("$ make▌"), "{:?}", h.preview()[1]);
    h.wait(300);
    assert!(h.preview()[1].ends_with("$ make all"));
}

#[test]
fn an_idle_command_only_repaints_for_its_clock_and_breath() {
    let mut h = Harness::new();
    h.start("a", "sleep 100");
    h.wait(300);
    h.wait(1000);
    let painted = (0..100).filter(|_| h.wait(10)).count();
    assert!(painted <= 3, "{painted}");
    h.finish("a", CommandOutcome::Passed);
    h.wait(1000);
    // Nothing moves once it is done.
    assert_eq!((0..100).filter(|_| h.wait(10)).count(), 0);
}

#[test]
fn fresh_output_is_tinted_until_it_dries() {
    let mut h = Harness::new();
    h.start("a", "make");
    h.wait(300);
    let plain = h.background(2);
    h.output("a", "one\n");
    h.wait(40);
    let fresh = h.background(2);
    assert_ne!(fresh, plain);
    assert_eq!(h.background(3), plain);
    h.wait(700);
    assert_eq!(h.background(2), plain);

    // A flood is motion enough.
    h.output("a", &"line\n".repeat(500));
    h.wait(40);
    assert!((2..20).all(|row| h.background(row) == plain));
}

#[test]
fn a_failure_points_at_its_first_error_and_steps_through_the_rest() {
    let mut h = Harness::new();
    h.start("a", "cargo build");
    h.wait(300);
    let filler = "   Compiling something\n".repeat(30);
    h.output(
        "a",
        &format!("error[E0425]: first\n{filler}error: second\n"),
    );
    h.wait(1000);
    h.finish("a", CommandOutcome::Failed(Some(101)));
    h.wait(50);
    let row = |h: &Harness, text: &str| h.preview().iter().position(|row| row.contains(text));
    assert!(h.preview()[0].contains("✗ Agent terminal · Failed with exit code 101"));
    // The marker leaves the command line for the error.
    let target = row(&h, "first").unwrap();
    h.wait(1000);
    assert!(h.preview()[target].starts_with("◆ error[E0425]: first"));
    assert!(h.editor.handle_follow_key(KeyCode::Char('j')));
    h.wait(1000);
    let second = row(&h, "error: second").unwrap();
    assert!(h.preview()[second].starts_with("◆"), "{:?}", h.preview());
    assert!(h.editor.handle_follow_key(KeyCode::Char('j')));
    h.wait(1000);
    assert!(row(&h, "first").is_some());
}

#[test]
fn red_to_green_celebrates_even_a_quick_pass() {
    let mut h = Harness::new();
    for id in ["a", "b"] {
        h.start(id, "cargo test");
        h.wait(400);
        h.finish(id, CommandOutcome::Failed(Some(1)));
    }
    h.start("c", "cargo test");
    h.wait(50);
    h.finish("c", CommandOutcome::Passed);
    h.wait(10);
    assert_eq!(h.shown(), Some("c"));
    h.wait(200);
    assert!(
        h.preview()[0].contains("Passed on try 3"),
        "{:?}",
        h.preview()[0]
    );
    let title = &h.preview()[0];
    assert!(title.matches(['·', '✧', '✦']).count() > 6, "{title:?}");
    let party = h.background(0);
    // The sparks sit on the tint.
    let window = h.editor.window();
    let start = window.position.y * WIDTH + window.position.x;
    let cells = &h.screen.cells[start..start + window.inner_width()];
    assert!(cells.iter().all(|cell| cell.style.bg == party));
    h.wait(1000);
    assert_ne!(h.background(0), party);
    assert!(h.preview()[0].starts_with(" ✓"));

    // The streak is over, and another conversation or folder has its own.
    h.start("d", "cargo test");
    h.wait(400);
    h.finish("d", CommandOutcome::Passed);
    h.wait(1000);
    assert!(h.preview()[0].contains("✓ Agent terminal · Passed · "));
}

#[test]
fn reduced_motion_shows_the_same_facts_without_effects() {
    let mut h = Harness::new();
    h.editor.config.agent.reduced_motion = true;
    h.start("a", "cargo test");
    h.output("a", "error: no\n");
    h.wait(300);
    assert_eq!(h.preview()[1], "◆ $ cargo test");
    let plain = h.background(10);
    assert_eq!(h.background(2), plain);
    h.finish("a", CommandOutcome::Failed(None));
    h.wait(10);
    assert_eq!(h.preview()[2], "◆ error: no");
    h.start("b", "cargo test");
    h.finish("b", CommandOutcome::Passed);
    h.wait(10);
    let title = h.preview()[0].clone();
    assert!(title.starts_with(" ✓ Agent terminal · Passed on try 2 · "));
    assert!(!h.wait(500));
}

#[test]
fn a_stream_cut_short_is_replaced_by_the_full_output() {
    let mut h = Harness::new();
    h.start("a", "make");
    h.output("a", "one\n");
    h.wait(400);
    h.event(CommandEvent::Finished {
        id: "a".into(),
        output: Some("one\ntwo\nthree\n".into()),
        outcome: CommandOutcome::Passed,
        elapsed: Some(Duration::from_millis(2100)),
    });
    h.wait(1000);
    let preview = h.preview();
    assert_eq!(preview[2..6], ["  one", "  two", "  three", ""]);
    assert!(preview[0].contains("Passed · 2.1s"), "{preview:?}");
}

#[test]
fn a_command_still_running_when_the_turn_ends_says_so() {
    let mut h = Harness::new();
    h.start("a", "npm run dev");
    h.wait(400);
    h.editor.end_agent_commands(SESSION);
    h.wait(100);
    assert!(h.preview()[0].contains("Turn ended · May still be running"));
}

#[test]
fn waiting_for_an_approval_is_not_running_time() {
    let mut h = Harness::new();
    h.start("a", "npm install");
    h.now += Duration::from_secs(20);
    h.editor.agent_watch.approved(SESSION, h.now);
    assert!(!h.wait(100));
    h.wait(300);
    assert!(h.preview()[0].contains("Running · 0s"));
}

#[test]
fn unwatched_output_keeps_its_end_and_its_characters() {
    let mut command = Harness::new();
    command.start("a", "yes");
    let watch = &mut command.editor.agent_watch;
    let now = Instant::now();
    for _ in 0..300 {
        watch.commands[0].receive(&"é—line\n".repeat(1000), now);
    }
    watch.commands[0].receive("the end\n", now);
    let pending = &watch.commands[0].pending;
    assert!(pending.len() <= PENDING_LIMIT);
    assert!(pending.starts_with("é—line\n") && pending.ends_with("the end\n"));

    for id in 0..20 {
        command.start(&format!("n{id}"), "ls");
    }
    assert_eq!(command.editor.agent_watch.commands.len(), COMMANDS_KEPT);
}

#[test]
fn opening_a_command_keeps_following_it_in_a_read_only_window() {
    let mut h = Harness::new();
    h.start("a", "cargo test");
    h.output("a", "one\n");
    h.wait(400);
    assert!(h.editor.handle_follow_key(KeyCode::Char('t')));
    assert_eq!(h.shown(), None);
    assert!(h.editor.current_buffer().terminal);
    assert!(!h.editor.panel_manager.has_focused_panel());
    // It is the provider's process, so quitting Red does not stop it.
    assert!(h.editor.busy_terminals().is_empty());

    h.output("a", "two\n");
    let mut screen = RenderBuffer::new(WIDTH, HEIGHT, &Style::default());
    h.editor.render(&mut screen).unwrap();
    h.screen = screen;
    let text = h.rows().join("\n");
    assert!(text.contains("one") && text.contains("two"), "{text}");

    // Asking again goes to the window instead of opening another one.
    h.editor
        .test_focus_text_panel_composer("agent-conversation");
    let windows = h.editor.window_manager.window_count();
    assert!(h.editor.handle_follow_key(KeyCode::Char('t')));
    assert_eq!(h.editor.window_manager.window_count(), windows);
    assert!(h.editor.current_buffer().terminal);

    // Closing the window only hides a command that still runs.
    h.editor.update_window_layout(WindowManager::close_window);
    assert!(!h.editor.current_buffer().terminal);
    h.editor
        .test_focus_text_panel_composer("agent-conversation");
    assert!(h.editor.handle_follow_key(KeyCode::Char('t')));
    assert!(h.editor.current_buffer().terminal);
    assert_eq!(h.editor.window_manager.window_count(), windows);
}

#[tokio::test]
async fn an_opened_command_can_be_read_but_not_typed_into() {
    let mut h = Harness::new();
    let mut runtime = Runtime::new();
    h.start("a", "cargo test");
    h.output("a", "one\ntwo\n");
    h.wait(400);
    h.editor.handle_follow_key(KeyCode::Char('t'));
    let key = |code| Event::Key(KeyEvent::new(code, KeyModifiers::NONE));
    let typed = h.editor.terminal_key_event(&key(KeyCode::Char('i')));
    assert_eq!(typed, Some(Some(KeyAction::Single(Action::Refresh))));
    let moved = h.editor.terminal_key_event(&key(KeyCode::Char('k')));
    assert_eq!(
        moved,
        Some(Some(KeyAction::Multiple(vec![
            Action::FreezeTerminal,
            Action::MoveUp
        ])))
    );
    h.editor
        .freeze_terminal(&mut h.screen, &mut runtime)
        .await
        .unwrap();
    assert_eq!(h.editor.current_buffer().contents(), "one\ntwo\n");

    // What arrives after freezing is there once the command is done.
    h.output("a", "three\n");
    h.finish("a", CommandOutcome::Failed(Some(1)));
    h.editor.service_terminals(&mut h.screen).await.unwrap();
    assert_eq!(h.editor.current_buffer().contents(), "one\ntwo\n");
    h.editor
        .resume_terminal(&mut h.screen, &mut runtime)
        .await
        .unwrap();
    assert_eq!(h.editor.current_buffer().contents(), "one\ntwo\nthree\n");
}

#[test]
fn the_preview_needs_follow_and_the_agent_pane() {
    let mut h = Harness::new();
    h.editor.config.agent.follow_tool_calls = false;
    h.start("a", "cargo test");
    assert!(!h.wait(1000));
    assert_eq!(h.shown(), None);
    h.editor.config.agent.follow_tool_calls = true;
    h.wait(10);
    assert_eq!(h.shown(), Some("a"));
    h.editor.panel_manager.focus_editor();
    assert!(!h.wait(1000));
    assert!(!h.editor.paint_agent_watch_at(&mut h.screen, h.now));
}

#[test]
fn error_lines_are_recognized_across_tools() {
    for line in [
        "error[E0308]: mismatched types",
        "  error: could not compile",
        "test a::b ... FAILED",
        "thread 'main' panicked at src/main.rs:1:1:",
        "src/a.c:3:1: error: expected ';'",
        "src/a.ts(1,2): error TS2322: no",
        "FAILED tests/test_a.py::test_b - assert 1 == 2",
        "--- FAIL: TestThing (0.00s)",
        "Traceback (most recent call last):",
        "fatal: not a git repository",
        "✗ renders",
    ] {
        assert!(is_error_line(line), "{line}");
    }
    for line in [
        "test result: ok. 3 passed; 0 failed",
        "   Compiling error-chain v0.1",
        "Finished in 2s",
        "test failed_login_is_logged ... ok",
        "",
    ] {
        assert!(!is_error_line(line), "{line}");
    }
}

impl Harness {
    /// Writes a file the way the agent does.
    async fn edit(&mut self, root: &Path) {
        self.editor.test_set_agent_root(root);
        let (reply, mut receiver) = tokio::sync::oneshot::channel();
        let pending = PendingEditorTool {
            request: EditorToolRequest {
                session_id: crate::agent_backend::ids::SessionId::from_raw(SESSION.into()),
                turn: None,
                call: EditorToolCall::WriteFile {
                    path: "garden.txt".into(),
                    expected_revision: 0,
                    content: "seed\nplants\n".into(),
                },
            },
            response: reply.into(),
        };
        let mut runtime = Runtime::new();
        self.editor
            .run_staged_agent_tool(pending, None, &mut self.screen, &mut runtime)
            .await
            .unwrap();
        receiver.try_recv().unwrap().unwrap();
    }

    fn render(&mut self) -> String {
        self.screen = RenderBuffer::new(WIDTH, HEIGHT, &Style::default());
        self.editor.render(&mut self.screen).unwrap();
        self.rows().join("\n")
    }
}

#[tokio::test]
async fn edits_and_commands_take_turns_without_moving_the_user() {
    let root = tempfile::tempdir().unwrap();
    let mut h = Harness::new();
    let own = h.editor.current_buffer().id();
    h.start("a", "npm run dev");
    h.wait(400);
    assert_eq!(h.shown(), Some("a"));

    h.edit(root.path()).await;
    assert_eq!(h.shown(), None);
    let text = h.render();
    assert!(
        text.contains("garden.txt") && text.contains("◇ npm run dev"),
        "{text}"
    );
    // It does not fight the edit for the window.
    h.wait(5000);
    assert_eq!(h.shown(), None);

    h.start("b", "cargo test");
    h.wait(400);
    h.finish("b", CommandOutcome::Passed);
    h.wait(10);
    assert_eq!(h.shown(), Some("b"));
    // The result waits for the turn to end, then for a moment to read it.
    h.wait(60_000);
    assert_eq!(h.shown(), Some("b"));
    h.editor.agent_manager.clear_active_sessions();
    h.wait(10);
    assert_eq!(h.shown(), None);
    assert!(h.render().contains("garden.txt"));

    // A command the user asks for stays, and opens in a window the second time.
    assert!(h.editor.handle_follow_key(KeyCode::Char('t')));
    h.wait(60_000);
    assert_eq!(h.shown(), Some("b"));
    assert_eq!(h.editor.current_buffer().id(), own);
    assert!(h.editor.handle_follow_key(KeyCode::Char('t')));
    assert!(h.editor.current_buffer().terminal);
}

#[tokio::test]
async fn a_failure_stays_after_the_turn() {
    let root = tempfile::tempdir().unwrap();
    let mut h = Harness::new();
    h.edit(root.path()).await;
    h.start("a", "cargo test");
    h.wait(400);
    h.finish("a", CommandOutcome::Failed(Some(1)));
    h.editor.agent_manager.clear_active_sessions();
    h.wait(60_000);
    assert_eq!(h.shown(), Some("a"));
}

#[tokio::test]
async fn an_opened_command_settles_when_the_agent_goes_away() {
    let mut h = Harness::new();
    let mut runtime = Runtime::new();
    h.start("a", "npm run dev");
    h.output("a", "listening\n");
    h.wait(400);
    h.editor.handle_follow_key(KeyCode::Char('t'));
    h.editor.forget_agent_commands();
    h.editor.service_terminals(&mut h.screen).await.unwrap();
    assert_eq!(h.editor.current_buffer().contents(), "listening\n");
    let text = h.render();
    assert!(text.contains("May still be running"), "{text}");
    h.editor
        .resume_terminal(&mut h.screen, &mut runtime)
        .await
        .unwrap();
    assert!(h.render().contains("No more output from npm run dev"));
}
