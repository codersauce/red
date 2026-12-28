use super::*;
use crate::{config::Config, editor::EventRenderMode, lsp::LspManager, theme::Theme};
use crossterm::event::MouseButton;

const WIDTH: usize = 60;
const HEIGHT: usize = 24;

struct Harness {
    editor: Editor,
    screen: RenderBuffer,
    runtime: Runtime,
}

impl Harness {
    fn new() -> Self {
        Self::with_config(|_| {})
    }

    fn with_config(change: impl FnOnce(&mut Config)) -> Self {
        let mut config: Config = toml::from_str(include_str!("../../default_config.toml")).unwrap();
        config.lsp.servers.clear();
        config.clipboard.enabled = false;
        config.terminal.shell = Some("/bin/sh".to_string());
        change(&mut config);
        let lsp = Box::new(LspManager::new(config.lsp.clone()));
        let source = Buffer::new(Some("source.txt".into()), "source\nsecond\n".into());
        let mut editor =
            Editor::with_size(lsp, WIDTH, HEIGHT, config, Theme::default(), vec![source]).unwrap();
        editor.test_disable_terminal_output();
        Self {
            editor,
            screen: RenderBuffer::new(WIDTH, HEIGHT, &Style::default()),
            runtime: Runtime::new(),
        }
    }

    async fn event(&mut self, event: Event) -> bool {
        self.editor
            .process_editor_event(
                event,
                &mut self.screen,
                &mut self.runtime,
                EventRenderMode::Immediate,
            )
            .await
            .unwrap()
            .quit
    }

    async fn press(&mut self, code: KeyCode, modifiers: KeyModifiers) {
        self.event(Event::Key(KeyEvent::new(code, modifiers))).await;
    }

    async fn ctrl(&mut self, c: char) {
        self.press(KeyCode::Char(c), KeyModifiers::CONTROL).await;
    }

    async fn chars(&mut self, text: &str) {
        for c in text.chars() {
            self.press(KeyCode::Char(c), KeyModifiers::NONE).await;
        }
    }

    async fn line(&mut self, text: &str) {
        self.chars(text).await;
        self.press(KeyCode::Enter, KeyModifiers::NONE).await;
    }

    async fn run(&mut self, action: Action) {
        self.editor
            .execute(&action, &mut self.screen, &mut self.runtime)
            .await
            .unwrap();
    }

    async fn mouse(&mut self, kind: MouseEventKind, column: usize, row: usize) {
        self.event(Event::Mouse(MouseEvent {
            kind,
            column: column as u16,
            row: row as u16,
            modifiers: KeyModifiers::NONE,
        }))
        .await;
    }

    fn rows(&self) -> Vec<String> {
        self.screen
            .cells
            .chunks(self.screen.width)
            .map(|row| {
                let text: String = row.iter().map(|cell| cell.text.to_string()).collect();
                text.trim_end().to_string()
            })
            .collect()
    }

    fn row(&self, text: &str) -> Option<usize> {
        self.rows().iter().position(|row| row.trim() == text)
    }

    async fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(15);
        while !done(self) {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {what}: {:#?}",
                self.rows()
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
            self.editor
                .service_terminals(&mut self.screen)
                .await
                .unwrap();
        }
    }

    async fn until_row(&mut self, text: &str) {
        self.until(text, |harness| harness.row(text).is_some())
            .await;
    }

    /// A program that shows the bytes it reads, so tests see exactly what was sent.
    async fn open_echo(&mut self) {
        self.run(Action::RunInTerminal(
            "stty raw -echo; printf 'ready\\r\\n'; exec cat -v".to_string(),
        ))
        .await;
        self.until_row("ready").await;
    }

    /// Opens the user's shell. Keys sent before its prompt shows are echoed twice.
    async fn open_shell(&mut self) {
        self.run(Action::OpenTerminal).await;
        self.until_prompt().await;
    }

    async fn until_prompt(&mut self) {
        self.until("an idle prompt", |red| {
            let has_prompt = |row: &String| row.ends_with(['$', '#']);
            red.editor.busy_terminals().is_empty() && red.rows().iter().any(has_prompt)
        })
        .await;
    }

    /// Whether a command ends Red.
    async fn quits(&mut self, command: &str) -> bool {
        let command = Action::Command(command.into());
        self.editor
            .execute(&command, &mut self.screen, &mut self.runtime)
            .await
            .unwrap()
    }

    fn windows(&self) -> usize {
        self.editor.window_manager.window_count()
    }

    fn in_terminal(&self) -> bool {
        self.editor.current_buffer().terminal
    }

    fn message(&self) -> &str {
        self.editor.last_error.as_deref().unwrap_or_default()
    }
}

/// `Ctrl-w Enter` and `Ctrl-w Tab` as the user bound them.
fn bind_own_keys(config: &mut Config) {
    let Some(KeyAction::Nested(keys)) = config.keys.normal.get_mut("Ctrl-w") else {
        panic!("Ctrl-w opens the window keys");
    };
    for key in ["Enter", "Tab"] {
        let action = KeyAction::Single(Action::Print(key.to_string()));
        keys.insert(key.to_string(), action);
    }
}

#[tokio::test]
async fn a_terminal_that_is_not_shared_keeps_the_users_own_keys() {
    let mut red = Harness::with_config(bind_own_keys);
    red.run(Action::ToggleTerminal).await;
    for is_frozen in [false, true] {
        if is_frozen {
            red.ctrl('w').await;
            red.chars("[").await;
        }
        for (code, name) in [(KeyCode::Enter, "Enter"), (KeyCode::Tab, "Tab")] {
            red.ctrl('w').await;
            red.press(code, KeyModifiers::NONE).await;
            assert_eq!(red.editor.last_error.as_deref(), Some(name), "{is_frozen}");
            red.editor.last_error = None;
        }
    }

    // In frozen output, a prefix that means something else in Normal mode keeps that.
    let mut red = Harness::with_config(|config| config.terminal.prefix = "Ctrl-b".into());
    red.run(Action::ToggleTerminal).await;
    red.ctrl('b').await;
    assert!(red.editor.is_waiting_for_key_sequence());
    red.chars("[").await;
    red.ctrl('b').await;
    assert!(!red.editor.is_waiting_for_key_sequence());
}

#[tokio::test]
async fn every_key_but_the_prefix_reaches_the_program() {
    let mut red = Harness::new();
    red.open_echo().await;
    assert!(red.in_terminal());
    // `:`, Escape, Ctrl-c, Ctrl-p and F1 all mean something to Red elsewhere.
    red.chars(":i").await;
    red.press(KeyCode::Esc, KeyModifiers::NONE).await;
    red.ctrl('c').await;
    red.ctrl('p').await;
    red.press(KeyCode::F(1), KeyModifiers::NONE).await;
    red.until_row("ready").await;
    red.until_row(":i^[^C^P^[OP").await;
    assert_eq!(red.editor.mode, Mode::Normal);
    assert!(red.in_terminal());
}

#[tokio::test]
async fn the_prefix_runs_window_commands_and_twice_sends_itself() {
    let mut red = Harness::new();
    red.open_echo().await;
    red.ctrl('w').await;
    red.ctrl('w').await;
    red.until_row("^W").await;
    red.ctrl('w').await;
    red.chars(".").await;
    red.until_row("^W^W").await;
    assert!(red.in_terminal());

    red.ctrl('w').await;
    red.chars("k").await;
    assert!(!red.in_terminal());
    // Outside a terminal the double prefix still cycles windows.
    red.ctrl('w').await;
    red.ctrl('w').await;
    assert!(red.in_terminal());
    red.ctrl('w').await;
    red.chars(":").await;
    assert!(red.editor.is_command());
}

#[cfg(feature = "helix")]
#[tokio::test]
async fn helix_keys_drive_terminals_too() {
    let mut red = Harness::with_config(|config| {
        config.editing_model = crate::config::EditingModel::Helix;
    });
    red.ctrl('w').await;
    red.press(KeyCode::Char('T'), KeyModifiers::SHIFT).await;
    assert!(red.in_terminal());
    red.until_prompt().await;
    red.line("echo a$((1+1))b").await;
    red.until_row("a2b").await;
    red.ctrl('w').await;
    red.chars("[").await;
    assert!(red.editor.current_buffer().contents().contains("a2b"));
    red.chars("gg").await;
    assert_eq!(red.editor.buffer_line(), 0);
    red.chars("i").await;
    assert_eq!(red.editor.current_buffer().contents(), "");
    // In Helix this prefix command creates a scratch split; it needs a second key.
    red.ctrl('w').await;
    red.chars("nv").await;
    assert_eq!(red.windows(), 3);
    assert!(!red.in_terminal());
}

#[tokio::test]
async fn an_unmapped_or_canceled_prefix_sends_nothing() {
    let mut red = Harness::new();
    red.open_echo().await;
    for code in [KeyCode::Esc, KeyCode::Char('y')] {
        red.ctrl('w').await;
        red.press(code, KeyModifiers::NONE).await;
    }
    red.chars("x").await;
    red.until_row("x").await;
}

#[tokio::test]
async fn the_prefix_is_configurable_and_a_bad_one_falls_back() {
    let mut red = Harness::with_config(|config| config.terminal.prefix = "Ctrl-b".into());
    red.open_echo().await;
    red.ctrl('w').await;
    red.until_row("^W").await;
    red.ctrl('b').await;
    red.chars("k").await;
    assert!(!red.in_terminal());

    let mut red = Harness::with_config(|config| config.terminal.prefix = "x".into());
    red.open_echo().await;
    red.chars("x").await;
    red.until_row("x").await;
    red.ctrl('w').await;
    red.chars("k").await;
    assert!(!red.in_terminal());
}

#[test]
fn prefixes_that_would_trap_the_user_are_refused() {
    for name in [
        "Ctrl-w",
        "ctrl-W",
        "Alt-Space",
        "Ctrl-Alt-x",
        "F12",
        "Ctrl--",
    ] {
        assert!(parse_prefix(name).is_some(), "{name}");
    }
    assert_eq!(parse_prefix("ctrl-W").unwrap().0, "Ctrl-w");
    for name in [
        "", "w", "C-w", "Esc", "Enter", "Ctrl-", "Ctrl-\\", "Ctrl-4", "F99", "é",
    ] {
        assert!(parse_prefix(name).is_none(), "{name}");
    }
}

#[tokio::test]
async fn toggle_opens_returns_and_comes_back_to_the_same_terminal() {
    let mut red = Harness::new();
    let source = red.editor.window().id;
    red.ctrl('w').await;
    red.chars("t").await;
    assert!(red.in_terminal());
    let terminal = red.editor.current_buffer().id();
    red.ctrl('w').await;
    red.chars("t").await;
    assert_eq!(red.editor.window().id, source);

    // Hidden terminals keep running and come back.
    red.ctrl('w').await;
    red.chars("t").await;
    red.run(Action::Quit(false)).await;
    assert_eq!(red.windows(), 1);
    assert_eq!(red.editor.terminals.panes.len(), 1);
    red.run(Action::ToggleTerminal).await;
    assert_eq!(red.editor.current_buffer().id(), terminal);
    assert_eq!(red.windows(), 2);
}

#[tokio::test]
async fn a_direct_toggle_key_works_inside_a_terminal() {
    let mut red = Harness::with_config(|config| {
        let toggle = KeyAction::Single(Action::ToggleTerminal);
        config.keys.normal.insert("Ctrl-t".into(), toggle.clone());
        // A character stays typeable even when it is bound to the toggle.
        config.keys.normal.insert("T".into(), toggle);
    });
    red.open_echo().await;
    red.press(KeyCode::Char('T'), KeyModifiers::SHIFT).await;
    red.until_row("T").await;
    red.ctrl('t').await;
    assert!(!red.in_terminal());
    red.ctrl('t').await;
    assert!(red.in_terminal());
}

#[tokio::test]
async fn freezing_keeps_the_picture_and_yields_an_ordinary_buffer() {
    let mut red = Harness::new();
    let long = "abcdefghij".repeat(8);
    red.run(Action::RunInTerminal(format!(
        "seq 1 40; printf '\\033[31mred\\033[0m\\n'; echo {long}; printf 'end'; exec cat"
    )))
    .await;
    red.until_row("end").await;
    let live = red.rows();
    let red_cell = |red: &Harness| {
        let y = red.row("red").unwrap();
        red.screen.cells[y * WIDTH + 1].style.fg
    };
    let color = red_cell(&red);
    assert_ne!(color, Theme::default().style.fg);

    red.ctrl('w').await;
    red.chars("[").await;
    let frozen = red.rows();
    let bar = HEIGHT - 2;
    assert_eq!(live[..bar], frozen[..bar]);
    assert_eq!(red_cell(&red), color);
    // A wrapped line is one line again, so yanks and searches see it whole.
    assert!(red.editor.current_buffer().contents().contains(&long));

    red.chars("gg").await;
    assert!(red.row("1").is_some());
    red.chars("i").await;
    assert_eq!(red.editor.current_buffer().contents(), "");
    assert_eq!(red.rows()[..bar], live[..bar]);
    red.chars("Z").await;
    red.until_row("endZ").await;
}

#[tokio::test]
async fn frozen_output_is_read_only_and_never_reaches_a_session_snapshot() {
    let mut red = Harness::new();
    red.run(Action::RunInTerminal("echo s3cret; exec cat".into()))
        .await;
    red.until_row("s3cret").await;
    red.run(Action::FreezeTerminal).await;
    red.chars("x").await;
    red.chars("o").await;
    assert!(red.editor.current_buffer().contents().contains("s3cret"));
    assert!(red.message().contains("read-only"), "{}", red.message());
    assert_eq!(red.editor.mode, Mode::Normal);
    let snapshot = red.editor.test_session_snapshot();
    let text = serde_json::to_string(&snapshot.buffers).unwrap();
    assert!(text.contains("source") && !text.contains("s3cret"));
}

#[tokio::test]
async fn running_programs_guard_quit_and_delete() {
    let mut red = Harness::new();
    red.run(Action::RunInTerminal("exec cat".into())).await;
    red.run(Action::DeleteBuffer(false)).await;
    assert!(red.message().contains("Still running"), "{}", red.message());
    assert!(red.in_terminal());

    red.run(Action::ToggleTerminal).await;
    let quit = Action::Quit(false);
    let quits = red
        .editor
        .execute(&quit, &mut red.screen, &mut red.runtime)
        .await
        .unwrap();
    assert!(!quits);
    assert!(red.message().contains("exec cat"), "{}", red.message());

    red.run(Action::ToggleTerminal).await;
    red.run(Action::DeleteBuffer(true)).await;
    red.until("the terminal to go", |red| {
        red.editor.terminals.panes.is_empty()
    })
    .await;
    assert!(!red.editor.buffer_manager.iter().any(|b| b.terminal));
}

#[tokio::test]
async fn quitting_all_from_a_terminal_quits_red() {
    let mut red = Harness::new();
    red.open_shell().await;
    red.run(Action::Quit(false)).await;
    assert_eq!((red.windows(), red.in_terminal()), (1, false));
    red.run(Action::ToggleTerminal).await;
    assert!(red.in_terminal());
    for command in ["qa", "wqa"] {
        assert!(red.quits(command).await, "{command}");
    }

    // The usual guards stay, and leave the windows alone.
    red.run(Action::RunInTerminal("exec cat".into())).await;
    let windows = red.windows();
    assert!(!red.quits("qa").await);
    assert!(red.message().contains("exec cat"), "{}", red.message());
    assert!(red.in_terminal());
    assert_eq!(red.windows(), windows);
    assert!(red.quits("qa!").await);
}

#[tokio::test]
async fn an_idle_shell_does_not_block_quitting() {
    let mut red = Harness::new();
    red.open_shell().await;
    red.run(Action::ToggleTerminal).await;
    let quits = red
        .editor
        .execute(&Action::Quit(false), &mut red.screen, &mut red.runtime)
        .await
        .unwrap();
    assert!(quits);
}

#[tokio::test]
async fn exiting_the_shell_closes_its_window_and_returns() {
    let mut red = Harness::new();
    let source = red.editor.window().id;
    red.open_shell().await;
    red.line("exit").await;
    red.until("the window to close", |red| red.windows() == 1)
        .await;
    assert_eq!(red.editor.window().id, source);
    assert_eq!(red.editor.buffer_manager.len(), 1);
    assert!(red.row("source").is_some() || red.rows()[0].contains("source"));
}

#[tokio::test]
async fn a_shell_that_exits_in_the_only_window_leaves_a_buffer() {
    let mut red = Harness::new();
    red.open_shell().await;
    red.run(Action::OnlyWindow).await;
    red.line("exit").await;
    red.until("the terminal to go", |red| !red.in_terminal())
        .await;
    assert_eq!(red.windows(), 1);
    assert_eq!(red.editor.current_buffer().name(), "source.txt");
}

#[tokio::test]
async fn a_finished_command_keeps_its_output_until_closed() {
    let mut red = Harness::new();
    red.run(Action::RunInTerminal("echo built; exit 2".into()))
        .await;
    red.until("the exit", |red| red.message().contains("code 2"))
        .await;
    assert!(red.editor.current_buffer().contents().contains("built"));
    assert!(red.row("built").is_some());
    red.chars("i").await;
    assert!(red.message().contains(":q"), "{}", red.message());
    red.run(Action::Quit(false)).await;
    red.until("the buffer to go", |red| {
        red.editor.terminals.panes.is_empty()
    })
    .await;
    assert_eq!(red.editor.buffer_manager.len(), 1);
}

#[tokio::test]
async fn a_shell_that_cannot_start_leaves_the_layout_alone() {
    let mut red = Harness::with_config(|config| {
        config.terminal.shell = Some("/nonexistent/shell".into());
    });
    let source = red.editor.window().id;
    red.run(Action::OpenTerminal).await;
    assert_eq!(red.windows(), 1);
    assert_eq!(red.editor.window().id, source);
    assert_eq!(red.editor.buffer_manager.len(), 1);
    assert!(
        red.message().contains("/nonexistent/shell"),
        "{}",
        red.message()
    );
}

#[tokio::test]
async fn a_paste_is_typed_even_after_the_prefix() {
    let mut red = Harness::new();
    red.open_echo().await;
    red.ctrl('w').await;
    red.event(Event::Paste("a\tb".into())).await;
    red.until("the paste", |red| {
        red.rows()
            .iter()
            .any(|row| row.trim_start().starts_with('a') && row.ends_with('b'))
    })
    .await;
    assert!(!red.editor.is_waiting_for_key_sequence());
}

#[tokio::test]
async fn the_wheel_scrolls_and_typing_returns_to_the_prompt() {
    let mut red = Harness::new();
    red.run(Action::RunInTerminal("seq 1 90; exec cat".into()))
        .await;
    red.until_row("90").await;
    let row = red.row("90").unwrap();
    // The pointer decides what scrolls, so this works from another window too.
    red.run(Action::ToggleTerminal).await;
    for _ in 0..8 {
        red.mouse(MouseEventKind::ScrollUp, 5, row).await;
    }
    red.until("history", |red| red.row("90").is_none()).await;
    assert!(!red.in_terminal());
    red.run(Action::ToggleTerminal).await;
    red.chars("k").await;
    red.until_row("90").await;
}

#[tokio::test]
async fn a_click_focuses_and_a_drag_selects_output() {
    let mut red = Harness::new();
    red.run(Action::RunInTerminal("echo pick-this; exec cat".into()))
        .await;
    red.until_row("pick-this").await;
    let row = red.row("pick-this").unwrap();
    red.run(Action::ToggleTerminal).await;
    let left = MouseButton::Left;
    red.mouse(MouseEventKind::Down(left), 1, row).await;
    red.mouse(MouseEventKind::Up(left), 1, row).await;
    assert!(red.in_terminal());
    assert_eq!(red.editor.current_buffer().contents(), "");

    red.mouse(MouseEventKind::Down(left), 1, row).await;
    red.mouse(MouseEventKind::Drag(left), 4, row).await;
    red.mouse(MouseEventKind::Up(left), 4, row).await;
    assert_eq!(red.editor.mode, Mode::Visual);
    red.chars("y").await;
    let yanked = &red.editor.registers[&crate::editor::DEFAULT_REGISTER];
    assert_eq!(yanked.text, "pick");
}

#[tokio::test]
async fn a_program_that_tracks_the_mouse_receives_it() {
    let mut red = Harness::new();
    red.run(Action::RunInTerminal(
        "stty raw -echo; printf 'ready\\033[?1000h\\033[?1006h\\r\\n'; exec cat -v".into(),
    ))
    .await;
    red.until_row("ready").await;
    let row = red.row("ready").unwrap();
    let left = MouseButton::Left;
    red.mouse(MouseEventKind::Down(left), 3, row).await;
    // Releasing outside the window still ends the program's gesture.
    red.mouse(MouseEventKind::Up(left), 3, 0).await;
    red.until_row("^[[<0;3;1M^[[<0;3;1m").await;
    assert_eq!(red.editor.mode, Mode::Normal);
}

#[tokio::test]
async fn the_terminal_follows_its_window_size() {
    let mut red = Harness::new();
    red.open_shell().await;
    red.run(Action::OnlyWindow).await;
    let (_, _, cols, rows) = red.editor.terminal_area(red.editor.window());
    red.line("stty size").await;
    red.until_row(&format!("{rows} {cols}")).await;
    red.run(Action::SplitVertical).await;
    let (_, _, half, rows) = red.editor.terminal_area(red.editor.window());
    assert!(half < cols);
    red.line("clear; stty size").await;
    red.until("the smaller size", |red| {
        let size = format!("{rows} {}", red.smallest_width());
        red.rows().iter().any(|row| row.contains(&size))
    })
    .await;
}

impl Harness {
    fn smallest_width(&self) -> usize {
        let windows = self.editor.window_manager.windows();
        let widths = windows
            .into_iter()
            .map(|window| self.editor.terminal_area(window).2);
        widths.min().unwrap()
    }
}

impl Harness {
    /// Shows a terminal that keeps running until it is told a line.
    async fn open_waiting(&mut self, name: &str) {
        let command = format!("echo '{name} is up'; read -r x");
        self.run(Action::RunInTerminal(command)).await;
        self.until_row(&format!("{name} is up")).await;
    }

    fn sizes(&self) -> Vec<usize> {
        let windows = self.editor.window_manager.windows().into_iter();
        windows.map(|window| window.size.1).collect()
    }
}

#[tokio::test]
async fn running_a_command_again_reuses_its_window_when_there_is_no_room() {
    let mut red = Harness::new();
    let wrap = red.editor.window().wrap;
    for _ in 0..4 {
        red.run(Action::RunInTerminal("echo hi".into())).await;
        red.until("the exit", |red| red.message().contains("finished"))
            .await;
        assert!(red.in_terminal());
        assert!(red.row("hi").is_some(), "{:#?}", red.rows());
        assert_eq!(red.windows(), 2);
        assert!(red.sizes().iter().all(|rows| *rows >= MIN_ROWS));
    }
    // The ones it replaced are gone.
    red.run(Action::Refresh).await;
    red.editor.service_terminals(&mut red.screen).await.unwrap();
    assert_eq!(red.editor.terminals.panes.len(), 1);
    assert_eq!(red.editor.buffer_manager.len(), 2);
    red.open_shell().await;
    assert_eq!(red.windows(), 2);
    assert_eq!(red.editor.window().wrap, wrap);
}

#[tokio::test]
async fn without_room_a_running_terminal_is_covered_and_comes_back() {
    let mut red = Harness::new();
    let file = red.editor.window().id;
    red.open_waiting("one").await;
    red.open_waiting("two").await;
    assert_eq!(red.windows(), 2);
    assert!(
        red.message().contains("Ctrl-w Tab shows @echo"),
        "{}",
        red.message()
    );
    assert!(red.editor.window_manager.window(file).is_some());
    assert_eq!(red.editor.busy_terminals().len(), 2);

    for name in ["one", "two", "one"] {
        red.ctrl('w').await;
        red.press(KeyCode::Tab, KeyModifiers::NONE).await;
        // The editor notes which one was used last while it runs.
        red.editor.service_terminals(&mut red.screen).await.unwrap();
        red.until_row(&format!("{name} is up")).await;
        assert_eq!(red.windows(), 2);
    }
    // The toggle brings a hidden one back the same way.
    red.run(Action::Quit(false)).await;
    assert_eq!(red.windows(), 1);
    red.run(Action::ToggleTerminal).await;
    assert_eq!(red.windows(), 2);
    red.until_row("one is up").await;
}

#[tokio::test]
async fn a_shell_that_ends_returns_the_window_to_the_one_it_covered() {
    let mut red = Harness::new();
    red.open_waiting("server").await;
    red.run(Action::OpenTerminal).await;
    red.until("a prompt", |red| {
        red.rows().iter().any(|row| row.ends_with(['$', '#']))
    })
    .await;
    assert_eq!(red.windows(), 2);
    assert!(red.row("server is up").is_none());
    red.line("exit").await;
    red.until_row("server is up").await;
    assert_eq!(red.windows(), 2);
    assert!(red.in_terminal());
    // It still takes keys.
    red.line("").await;
    red.until("the end", |red| red.message().contains("finished"))
        .await;
}

#[tokio::test]
async fn a_shell_that_cannot_start_leaves_the_covered_terminal_in_place() {
    let mut red = Harness::new();
    red.open_waiting("server").await;
    red.editor.config.terminal.shell = Some("/nonexistent/shell".into());
    red.run(Action::OpenTerminal).await;
    assert_eq!(red.windows(), 2);
    assert!(red.row("server is up").is_some(), "{:#?}", red.rows());
    assert_eq!(red.editor.buffer_manager.len(), 2);
}

/// In a small window, a new one opens beside the terminal with the most space.
#[tokio::test]
async fn a_small_window_leaves_the_split_to_a_larger_terminal() {
    let mut red = Harness::new();
    red.event(Event::Resize(WIDTH as u16, 100)).await;
    red.open_waiting("one").await;
    let file = red.sizes()[0];
    red.open_waiting("two").await;
    red.open_waiting("three").await;
    let before = red.sizes();
    red.open_waiting("four").await;
    let sizes = red.sizes();
    assert_eq!((before.len(), sizes.len()), (4, 5), "{sizes:?}");
    assert!(sizes.iter().all(|rows| *rows >= MIN_ROWS), "{sizes:?}");
    // The first terminal had the most space, and the file keeps its own.
    assert!(sizes[1] < before[1] && sizes[0] == file, "{sizes:?}");
}

#[tokio::test]
async fn terminals_leave_no_empty_windows_in_a_saved_workspace() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().canonicalize().unwrap();
    let file = root.join("notes.txt");
    std::fs::write(&file, "notes\n").unwrap();
    let mut red = Harness::new();
    let mut session = crate::session::WorkspaceSession::new(&root, root.clone());
    assert!(session.claim().unwrap());
    red.editor.set_workspace_session(session, None);
    red.run(Action::OpenFile(file.to_string_lossy().into_owned()))
        .await;
    red.run(Action::RunInTerminal("exec cat".into())).await;
    assert_eq!(red.windows(), 2);

    let recovery = red.editor.test_session_snapshot();
    assert_eq!(recovery.buffers.len(), 2);
    assert!(red.editor.persist_workspace_on_quit());
    drop(red);
    let mut session = crate::session::WorkspaceSession::new(&root, root.clone());
    let saved = session.claim_and_load().unwrap().unwrap();
    assert!(saved.buffers.iter().all(|buffer| buffer.path.is_some()));
    for snapshot in [recovery, saved] {
        assert_eq!(snapshot.window_layout.active_window_id, 0);
        let crate::window::SplitSnapshot::Window { buffer_index, .. } = snapshot.window_layout.root
        else {
            panic!("{:#?}", snapshot.window_layout);
        };
        assert_eq!(snapshot.current_buffer_index, buffer_index);
        let shown = snapshot.buffers.iter().find(|b| b.index == buffer_index);
        assert!(shown.unwrap().path.as_ref().unwrap().ends_with("notes.txt"));
    }
}

#[tokio::test]
async fn freezing_and_resuming_a_terminal_keeps_what_dot_repeats() {
    let mut red = Harness::new();
    red.chars("x").await;
    assert_eq!(red.editor.current_buffer().contents(), "ource\nsecond\n");
    red.run(Action::RunInTerminal("printf ready; exec cat".into()))
        .await;
    red.until_row("ready").await;
    red.ctrl('w').await;
    red.chars("[").await;
    red.chars("i").await;
    red.ctrl('w').await;
    red.chars("k").await;
    assert!(!red.in_terminal());
    red.chars(".").await;
    assert_eq!(red.editor.mode, Mode::Normal);
    assert_eq!(red.editor.current_buffer().contents(), "urce\nsecond\n");
}

#[tokio::test]
async fn a_terminal_window_is_free_of_pictures() {
    use crate::{
        config::MarkdownImagesMode,
        plugin::{
            panel::draft_images::AGENT_PANEL, PanelConfig, PanelSide, TextPanelBlock,
            TextPanelBlockFormat, TextPanelBlockKind,
        },
    };

    let dir = tempfile::tempdir().unwrap();
    let file = crate::agent_images::save_pasted(dir.path(), 100, 100, &[9; 40_000]).unwrap();
    let picture = crate::agent_images::markdown(&file);
    let document = dir.path().join("page.md");
    std::fs::write(&document, format!("# Page\n\n{picture}\n\nend\n")).unwrap();
    let mut red = Harness::with_config(|config| config.markdown_images = MarkdownImagesMode::Kitty);
    let config = PanelConfig {
        side: PanelSide::Right,
        width: 24,
        ..PanelConfig::default()
    };
    let panels = &mut red.editor.panel_manager;
    panels.create_text_panel(AGENT_PANEL.into(), config);
    let reply = TextPanelBlock {
        id: "reply".into(),
        kind: TextPanelBlockKind::Agent,
        format: TextPanelBlockFormat::Markdown,
        text: picture,
    };
    panels.update_text_panel(AGENT_PANEL, vec![reply], HEIGHT - 2, WIDTH);
    let draw = |red: &mut Harness| -> Vec<(usize, usize, usize, usize)> {
        red.editor.render(&mut red.screen).unwrap();
        red.editor.images.borrow_mut().store.finish_loading();
        red.editor.render(&mut red.screen).unwrap();
        let images = red.editor.images.borrow();
        let images = images.frame.native_images();
        let place = |image: &crate::editor::image_frame::NativeImage| {
            let ((x, y), (width, height)) = (image.origin, image.size);
            (x.into(), y.into(), width.into(), height.into())
        };
        images.iter().map(place).collect()
    };
    red.run(Action::OpenFile(document.display().to_string()))
        .await;
    assert_eq!(draw(&mut red).len(), 2, "one each: {:#?}", red.rows());

    red.run(Action::RunInTerminal("printf ready; exec cat".into()))
        .await;
    let shows = |red: &Harness| red.rows().iter().any(|row| row.starts_with(" ready"));
    red.until("the terminal", shows).await;
    let images = draw(&mut red);
    assert!(!images.is_empty(), "{:#?}", red.rows());
    let terminal = red.editor.window_manager.active_window().unwrap();
    assert!(red.editor.window_terminal(terminal).is_some());
    let (left, top, width, height) = red.editor.terminal_area(terminal);
    for (x, y, cols, rows) in images {
        let beside = x >= left + width || x + cols <= left || y >= top + height || y + rows <= top;
        assert!(beside, "{:#?}", red.rows());
    }
}
