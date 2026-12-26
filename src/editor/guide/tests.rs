//! The guide with a scripted assistant: no model, no network, real editor.

mod commands;
mod consent;
mod drawing;
mod keys;
mod late;
mod places;
mod real;
mod requests;
mod search;
mod sight;
mod undo;

use std::time::{Duration, Instant};

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers, MouseEventKind};
use ropey::Rope;

use super::{commands::FORMAT, keys::KEY_OR_WORD, motion::Place, places::line_after_changes};
use crate::{
    buffer::{Buffer, BufferId},
    command_palette::{CommandPaletteEntry, Effect},
    config::Config,
    editor::{
        agent_edit_decision::TYPING_PAUSE, render_buffer::RenderBuffer,
        terminal_windows::default_shell, Action, Editor, EventRenderMode, FocusTarget, KeyAction,
        Mode, PendingLspEdit, PendingLspFormatSave, PluginRequest,
    },
    guide::{
        reach,
        script::Target,
        sight::SeenWindow,
        voice::{Heard, Say, Speaker, Voice},
    },
    lsp::LspManager,
    plugin::Runtime,
    theme::{Style, Theme},
    ui::{
        guide::Phase,
        guide_light::{Tone, FLY},
    },
    window::{Direction, WindowId},
};

const WIDTH: usize = 100;
const HEIGHT: usize = 32;

struct Harness {
    editor: Editor,
    screen: RenderBuffer,
    runtime: Runtime,
    speaker: Speaker,
}

impl Harness {
    fn new() -> Self {
        Self::with_config(|_| {})
    }

    fn with_config(change: impl FnOnce(&mut Config)) -> Self {
        let mut config: Config =
            toml::from_str(include_str!("../../../default_config.toml")).unwrap();
        config.lsp.servers.clear();
        config.clipboard.enabled = false;
        // Tests of the movement turn it on again.
        config.agent.reduced_motion = true;
        config.terminal.shell = Some("/bin/sh".to_string());
        config.agent.env = [("TOKEN".to_string(), "secret-value".to_string())].into();
        change(&mut config);
        let lsp = Box::new(LspManager::new(config.lsp.clone()));
        let source = Buffer::new(
            Some("/private/place/source.txt".into()),
            "private text\nsecond\n".into(),
        );
        let mut editor =
            Editor::with_size(lsp, WIDTH, HEIGHT, config, Theme::default(), vec![source]).unwrap();
        editor.test_disable_terminal_output();
        let runtime = Runtime::new();
        let (voice, speaker) = Voice::pair();
        editor.guide.session.voice = Some(voice);
        editor.refresh_guide_catalog(&runtime);
        Self {
            editor,
            screen: RenderBuffer::new(WIDTH, HEIGHT, &Style::default()),
            runtime,
            speaker,
        }
    }

    async fn event(&mut self, event: Event) {
        self.editor
            .process_editor_event(
                event,
                &mut self.screen,
                &mut self.runtime,
                EventRenderMode::Immediate,
            )
            .await
            .unwrap();
        self.settle().await;
    }

    /// Runs the background service and paints, without waiting for the frame time.
    async fn settle(&mut self) {
        loop {
            self.editor
                .service_guide(&mut self.screen, &mut self.runtime)
                .await
                .unwrap();
            if self.editor.guide.search.is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        self.editor.render(&mut self.screen).unwrap();
    }

    async fn press(&mut self, code: KeyCode, modifiers: KeyModifiers) {
        self.event(Event::Key(KeyEvent::new(code, modifiers))).await;
    }

    async fn guide_key(&mut self) {
        self.press(KeyCode::Char('g'), KeyModifiers::ALT).await;
    }

    async fn chars(&mut self, text: &str) {
        for c in text.chars() {
            self.press(KeyCode::Char(c), KeyModifiers::NONE).await;
        }
    }

    async fn run(&mut self, action: Action) {
        self.editor
            .execute(&action, &mut self.screen, &mut self.runtime)
            .await
            .unwrap();
    }

    /// Asks, and returns what the model would receive.
    async fn ask(&mut self, question: &str) -> String {
        if !self.editor.guide_has_keyboard() {
            self.guide_key().await;
        }
        self.chars(question).await;
        self.press(KeyCode::Enter, KeyModifiers::NONE).await;
        loop {
            match self.speaker.say.try_recv() {
                Ok(Say::Ask { text, .. }) => return text,
                Ok(Say::Stop) => {}
                Err(error) => panic!("nothing was asked: {error}"),
            }
        }
    }

    async fn answer(&mut self, text: &str) {
        let turn = self.editor.guide.request.turn;
        for piece in text.as_bytes().chunks(5) {
            self.stream(turn, std::str::from_utf8(piece).unwrap()).await;
        }
        self.speaker.heard.send(Heard::Done { turn }).unwrap();
        self.settle().await;
    }

    async fn stream(&mut self, turn: u64, text: &str) {
        let text = text.to_string();
        self.speaker.heard.send(Heard::Text { turn, text }).unwrap();
        self.settle().await;
    }

    /// Presses a key that waits to see whether a word follows.
    async fn short_key(&mut self, c: char) {
        self.chars(&c.to_string()).await;
        tokio::time::sleep(KEY_OR_WORD).await;
        // Red looks for more input once more before it takes the key as a shortcut.
        self.settle().await;
        self.settle().await;
    }

    async fn until_terminal_is_busy(&mut self, id: BufferId, busy: bool) {
        let deadline = Instant::now() + Duration::from_secs(15);
        while self.editor.terminal_is_busy(id) != busy {
            assert!(Instant::now() < deadline, "{:#?}", self.rows());
            tokio::time::sleep(Duration::from_millis(5)).await;
            self.editor
                .service_terminals(&mut self.screen)
                .await
                .unwrap();
        }
        self.editor
            .service_terminals(&mut self.screen)
            .await
            .unwrap();
        self.settle().await;
    }

    fn rows(&self) -> Vec<String> {
        self.screen
            .cells
            .chunks(self.screen.width)
            .map(|row| row.iter().map(|cell| cell.text.to_string()).collect())
            .collect()
    }

    fn shows(&self, text: &str) -> bool {
        self.rows().iter().any(|row| row.contains(text))
    }

    /// Handle and rectangle of the only terminal window.
    fn terminal(&self) -> SeenWindow {
        let windows = self.editor.guide_sight().windows;
        let mut terminals = windows.into_iter().filter(|w| w.kind == "terminal");
        let found = terminals.next().expect("a terminal window");
        assert!(terminals.next().is_none());
        found
    }

    fn geometry(&self) -> Vec<(u64, usize, usize, usize, usize)> {
        let windows = self.editor.guide_sight().windows;
        windows
            .iter()
            .map(|w| (w.handle, w.x, w.y, w.width, w.height))
            .collect()
    }
}

/// A file with functions in it, a terminal beside it with the focus.
async fn with_code() -> (Harness, u64) {
    with_code_in(Harness::new()).await
}

async fn with_code_in(mut h: Harness) -> (Harness, u64) {
    let filler = "// fn main() is mentioned here\n".repeat(60);
    let code = format!(
        "{filler}fn quuxly_helper() {{}}\n\nfn main() {{\n    quuxly_helper();\n}}\n{filler}"
    );
    let file = Buffer::new(Some("/private/place/code.rs".into()), code);
    let index = h.editor.buffer_manager.add_buffer(file);
    h.editor
        .set_current_buffer(&mut h.screen, index)
        .await
        .unwrap();
    let file_window = h.editor.window().id.0;
    h.run(Action::ToggleTerminal).await;
    h.settle().await;
    (h, file_window)
}

impl Harness {
    fn text(&self, window: u64) -> String {
        let window = self.editor.window_manager.window(WindowId(window)).unwrap();
        self.editor.buffer_manager[window.buffer_index].contents()
    }

    /// The dialog ignores keys for a moment, because the user may still be typing.
    async fn say_yes(&mut self) {
        tokio::time::sleep(Duration::from_millis(400)).await;
        self.press(KeyCode::Char('y'), KeyModifiers::NONE).await;
    }

    /// For what cannot be taken back, no letter is enough.
    async fn choose_yes(&mut self) {
        tokio::time::sleep(Duration::from_millis(400)).await;
        self.press(KeyCode::Right, KeyModifiers::NONE).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        self.press(KeyCode::Enter, KeyModifiers::NONE).await;
    }
}

#[cfg(feature = "helix")]
fn helix() -> Harness {
    Harness::with_config(|config| {
        config.editing_model = crate::config::EditingModel::Helix;
    })
}

impl Harness {
    /// With movement, but the same on every day of the year.
    fn lively() -> Self {
        let mut h = Self::new();
        h.editor.config.agent.reduced_motion = false;
        h.editor.guide.motion.no_surprises();
        h
    }

    /// Runs until nothing moves any more. Returns how many frames that took.
    async fn rest(&mut self) -> usize {
        let mut frames = 0;
        let started = Instant::now();
        loop {
            self.settle().await;
            if !self.editor.guide_is_moving() {
                return frames;
            }
            assert!(started.elapsed() < Duration::from_secs(5), "never rests");
            frames += 1;
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    }
}

impl Harness {
    fn click(&self, x: usize, y: usize) -> Event {
        Event::Mouse(crossterm::event::MouseEvent {
            kind: MouseEventKind::Down(crossterm::event::MouseButton::Left),
            column: x as u16,
            row: y as u16,
            modifiers: KeyModifiers::NONE,
        })
    }

    async fn click_into(&mut self, window: u64) {
        let (_, x, y, _, _) = self
            .geometry()
            .into_iter()
            .find(|(id, ..)| *id == window)
            .unwrap();
        let click = self.click(x + 8, y + 3);
        self.event(click).await;
    }

    async fn click_layer(&mut self) {
        let rect = self.editor.guide.layer.rect();
        let click = self.click(rect.x + 3, rect.y + 1);
        self.event(click).await;
    }
}

/// Language servers that are set up but not there.
fn with_missing_servers() -> Harness {
    Harness::with_config(|config| {
        let shipped: Config = toml::from_str(include_str!("../../../default_config.toml")).unwrap();
        config.lsp.servers = shipped.lsp.servers;
        for server in config.lsp.servers.values_mut() {
            server.command = "/not/there/server".into();
        }
    })
}

impl Harness {
    /// Presses a key. Returns whether the editor quits.
    async fn quits_on(&mut self, code: KeyCode) -> bool {
        let done = self
            .editor
            .process_editor_event(
                Event::Key(KeyEvent::new(code, KeyModifiers::NONE)),
                &mut self.screen,
                &mut self.runtime,
                EventRenderMode::Immediate,
            )
            .await
            .unwrap();
        self.settle().await;
        done.quit || self.editor.take_deferred_quit()
    }

    async fn pause(&mut self, time: Duration) {
        tokio::time::sleep(time).await;
        self.settle().await;
    }

    fn live_terminals(&self) -> usize {
        self.editor.terminals.own_terminals().count()
    }
}

impl Harness {
    /// Ends the wait for a language server that will never answer.
    async fn give_up_waiting(&mut self) {
        while let Some(late) = &mut self.editor.guide.late {
            late.until = Instant::now();
            self.settle().await;
        }
    }

    async fn show(&mut self, name: &str, text: &str) {
        let index = self
            .editor
            .buffer_manager
            .add_buffer(Buffer::new(Some(name.into()), text.into()));
        self.editor
            .set_current_buffer(&mut self.screen, index)
            .await
            .unwrap();
        self.settle().await;
    }

    fn commands(&self) -> Vec<CommandPaletteEntry> {
        self.editor.guide.catalog.commands.clone()
    }

    fn active(&self) -> u64 {
        self.editor
            .window_manager
            .active_stable_window_id()
            .unwrap()
            .0
    }
}

/// Two files side by side. Returns their windows, the right one active.
async fn two_files() -> (Harness, u64, u64) {
    let mut h = Harness::with_config(|config| config.wrap_window_navigation = Some(false));
    h.show("/private/place/left.txt", "one\ntwo\nthree\n").await;
    let left = h.active();
    h.run(Action::SplitVertical).await;
    h.show("/private/place/right.txt", "four\nfive\nsix\n")
        .await;
    let right = h.active();
    assert_ne!(left, right);
    (h, left, right)
}

impl Harness {
    /// As after a request to a language server to format the file that is in sight.
    fn expect_formatting(&mut self, request: i64) {
        let index = self.editor.guide_file_windows(None)[0].1;
        let file = &self.editor.buffer_manager[index];
        let uri = file.uri().unwrap().unwrap_or_default();
        let pending = PendingLspEdit::new(file.id(), file.revision(), uri);
        self.editor
            .pending_lsp_edit_requests
            .insert(request, pending);
    }

    fn set_action(&mut self, id: &str, action: Action) {
        let commands = &mut self.editor.guide.catalog.commands;
        let entry = commands.iter_mut().find(|entry| entry.id == id).unwrap();
        entry.action = action;
    }
}

impl Harness {
    /// The language server answers the request to format: the first two lines become one.
    async fn server_formats(&mut self) {
        let index = self.editor.guide_file_windows(None)[0].1;
        let text = self.editor.buffer_manager[index].contents();
        let end = text.lines().next().unwrap().len();
        let response = crate::lsp::ResponseMessage {
            id: 7,
            result: serde_json::json!([{
                "range": {
                    "start": {"line": 0, "character": end},
                    "end": {"line": 1, "character": 0},
                },
                "newText": " ",
            }]),
            request: None,
        };
        if let Some(action) = self.editor.formatting_action(&response) {
            self.run(action).await;
        }
    }

    /// An agent puts a line in front of the active file.
    fn agent_edits(&mut self) {
        let origin = crate::undo::EditOrigin::Agent {
            session_id: "session".into(),
            turn_id: "turn".into(),
        };
        let before = self.editor.current_buffer().contents();
        let after = format!("from the agent\n{before}");
        self.editor
            .begin_transaction_with_origin("agent edit", origin);
        self.editor
            .replace_with_line_hunks(&crate::editing::line_hunks(&before, &after));
        self.editor.commit_transaction_id().expect("a change");
    }
}
