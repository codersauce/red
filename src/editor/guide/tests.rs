//! The guide with a scripted assistant: no model, no network, real editor.

use std::time::{Duration, Instant};

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers, MouseEventKind};
use ropey::Rope;

use super::{commands::FORMAT, keys::KEY_OR_WORD, places::line_after_changes};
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
        sight::{self, SeenWindow},
        voice::{Heard, Say, Speaker, Voice},
    },
    lsp::LspManager,
    plugin::Runtime,
    theme::{Style, Theme},
    ui::guide_light::{Tone, FLY},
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
        editor.guide.voice = Some(voice);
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
        let turn = self.editor.guide.turn;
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
async fn escape_leaves_cursor_focus_and_mode_as_they_were() {
    let mut h = Harness::new();
    h.press(KeyCode::Char('j'), KeyModifiers::NONE).await;
    h.press(KeyCode::Char('i'), KeyModifiers::NONE).await;
    let cursor = h.editor.surface_cursor_position();
    h.guide_key().await;
    assert!(
        h.shows("“open a terminal beside my file”"),
        "{:#?}",
        h.rows()
    );
    assert_ne!(h.editor.render_cursor_position(), cursor);
    h.chars("jjx").await;
    h.press(KeyCode::Esc, KeyModifiers::NONE).await;
    assert!(!h.editor.guide_is_open());
    assert_eq!(h.editor.mode, Mode::Insert);
    assert_eq!(h.editor.render_cursor_position(), cursor);
    assert_eq!(
        h.editor.current_buffer().contents(),
        "private text\nsecond\n"
    );

    h.press(KeyCode::Esc, KeyModifiers::NONE).await;
    h.run(Action::ToggleTerminal).await;
    h.guide_key().await;
    assert!(h.shows("TERMINAL"), "the mode does not change");
    h.press(KeyCode::Esc, KeyModifiers::NONE).await;
    assert!(h.editor.focused_terminal().is_some());
}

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
async fn a_word_that_starts_with_u_is_not_an_undo() {
    let mut h = Harness::new();
    h.run(Action::ToggleTerminal).await;
    h.settle().await;
    let id = h.terminal().handle;
    h.ask("move it").await;
    h.answer(&format!(">do window.move_to_right w{id}\nDone."))
        .await;
    let moved = h.geometry();
    let asked = h.ask("use tabs").await;
    assert!(asked.ends_with("<user>use tabs</user>"), "{asked}");
    assert!(asked.contains("<last_request_result>"), "{asked}");
    assert_eq!(h.geometry(), moved);
}

#[tokio::test]
async fn undo_closes_an_opened_terminal_unless_it_is_busy() {
    for busy in [false, true] {
        let mut h = Harness::new();
        let before = h.geometry();
        h.ask("open a terminal").await;
        h.answer(">do terminal.toggle\nHere it is.").await;
        assert_eq!(h.geometry().len(), 2);
        // Let the shell settle, so that it is waiting for input.
        tokio::time::sleep(Duration::from_millis(400)).await;
        if busy {
            h.press(KeyCode::Esc, KeyModifiers::NONE).await;
            h.chars("sleep 30").await;
            h.press(KeyCode::Enter, KeyModifiers::NONE).await;
            tokio::time::sleep(Duration::from_millis(400)).await;
            h.guide_key().await;
        }
        h.short_key('u').await;
        assert_eq!(h.geometry(), before);
        assert_eq!(h.shows("busy terminal keeps running"), busy);
        let terminals = h.editor.buffer_manager.iter().filter(|b| b.terminal);
        assert_eq!(terminals.count(), usize::from(busy));
    }
}

/// Without room for another split, the new terminal takes the window of the other one.
#[tokio::test]
async fn undo_brings_back_the_terminal_that_a_new_one_covered() {
    for (command, runs) in [("echo first; exec cat", true), ("echo first", false)] {
        let mut h = Harness::new();
        h.event(Event::Resize(WIDTH as u16, 24)).await;
        h.run(Action::RunInTerminal(command.into())).await;
        let first = h.editor.current_buffer().id();
        h.until_terminal_is_busy(first, runs).await;
        let before = h.geometry();

        h.ask("open another terminal").await;
        h.answer(">do terminal.new\nHere it is.").await;
        assert_eq!(h.geometry(), before, "{command}");
        let second = h.editor.current_buffer().id();
        assert_ne!(second, first);
        assert!(h.shows("✓ New terminal"), "{:#?}", h.rows());
        tokio::time::sleep(Duration::from_millis(400)).await;
        h.until_terminal_is_busy(second, false).await;

        h.short_key('u').await;
        assert_eq!(h.editor.current_buffer().id(), first, "{command}");
        assert_eq!(h.geometry(), before, "{command}");
        assert_eq!(h.editor.terminal_is_busy(first), runs);
        let terminals = h.editor.buffer_manager.iter().filter(|b| b.terminal);
        assert_eq!(terminals.count(), 1, "{command}");
    }
}

/// The agent opens terminals of its own, also while a request can still be undone.
#[tokio::test]
async fn undo_never_ends_a_terminal_of_the_agent() {
    let mut h = Harness::new();
    h.ask("open a terminal").await;
    h.answer(">do terminal.toggle\nHere it is.").await;
    let id = h.editor.current_buffer().id();
    h.editor.terminals.pane_mut(id).unwrap().agent = Some(crate::editor::agent_watch::CommandKey {
        session: "conversation".into(),
        id: "tests".into(),
    });
    // At rest at its prompt, where one of the user's would be closed.
    tokio::time::sleep(Duration::from_millis(400)).await;
    h.short_key('u').await;
    assert_eq!(h.geometry().len(), 1);
    assert!(h.editor.terminals.pane(id).is_some());
}

#[tokio::test]
async fn arrows_follow_a_resize_and_vanish_with_their_target() {
    let mut h = Harness::new();
    h.run(Action::ToggleTerminal).await;
    h.settle().await;
    let id = h.terminal().handle;
    h.ask("how do I make it bigger?").await;
    h.answer(&format!(
        ">point divider w{id} | drag this line\n>point w999999 | nowhere\nDrag the line."
    ))
    .await;
    assert!(h.shows("drag this line"), "{:#?}", h.rows());
    assert!(!h.shows("nowhere"));
    let line = |h: &Harness| {
        let target = Target::Divider(Some(id));
        h.editor.guide_target(&h.screen, &target).unwrap().y
    };
    let label = |h: &Harness| {
        h.rows()
            .iter()
            .position(|row| row.contains("drag this line"))
            .unwrap()
    };
    let (first, first_label) = (line(&h), label(&h));
    h.run(Action::ResizeWindowUp(6)).await;
    h.settle().await;
    assert_ne!(line(&h), first);
    assert_ne!(label(&h), first_label);
    assert!(label(&h).abs_diff(line(&h)) <= 2);

    h.run(Action::CloseWindow).await;
    h.settle().await;
    assert!(!h.shows("drag this line"), "{:#?}", h.rows());
}

#[tokio::test]
async fn a_menu_takes_the_keyboard_and_gives_it_back() {
    let mut h = Harness::new();
    h.ask("which commands are there for windows?").await;
    h.answer(">do editor.command_palette | balance\n>point menu:window.balance | this one\nHere.")
        .await;
    assert!(!h.editor.guide_has_keyboard());
    assert!(h.shows("Alt-g") && h.shows("back here"), "{:#?}", h.rows());
    assert!(h.shows("this one"), "{:#?}", h.rows());
    assert!(h.shows("Balance windows"), "the entry stays visible");
    h.press(KeyCode::Esc, KeyModifiers::NONE).await;
    assert!(h.editor.current_dialog.is_none());
    assert!(h.editor.guide_has_keyboard());
}

#[tokio::test]
async fn a_new_question_replaces_a_running_answer_and_late_text_is_dropped() {
    let mut h = Harness::new();
    h.ask("one").await;
    let old = h.editor.guide.turn;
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
    h.answer(">do editor.no_such_command\nPress `Ctrl-Alt-q` to leave.")
        .await;
    assert!(!h.shows("Ctrl-Alt-q"));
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
async fn f1_opens_the_shortcuts_and_comes_back() {
    let mut h = Harness::new();
    h.guide_key().await;
    h.press(KeyCode::F(1), KeyModifiers::NONE).await;
    assert!(h.editor.keyboard_shortcuts.is_some());
    assert!(!h.editor.guide_has_keyboard());
    while h.editor.keyboard_shortcuts.is_some() {
        h.press(KeyCode::Esc, KeyModifiers::NONE).await;
    }
    assert!(h.editor.guide_has_keyboard());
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

#[tokio::test]
async fn jumps_to_a_function_from_the_terminal_and_back() {
    let (mut h, file) = with_code().await;
    h.ask("jump to the main method").await;
    h.answer(">do cursor.go_to | main\nHere is main.").await;
    assert_eq!(h.editor.window().id.0, file);
    assert_eq!(h.editor.buffer_line(), 62);
    assert_eq!(h.editor.window().cx, 3);
    assert!(h.shows("main, line 63 of code.rs"), "{:#?}", h.rows());
    assert!(h.shows("fn main() {"));
    assert!(h.editor.guide_has_keyboard());
    assert!(h.editor.current_dialog.is_none());

    h.short_key('u').await;
    assert!(h.terminal().focused);
    let window = h.editor.window_manager.window(WindowId(file)).unwrap();
    assert_eq!(window.cursor_line(), 0);
}

#[tokio::test]
async fn goes_to_a_line_and_says_when_a_name_is_not_there() {
    let (mut h, _) = with_code().await;
    h.ask("line 5").await;
    h.answer(">do cursor.go_to | 5\n").await;
    assert_eq!(h.editor.buffer_line(), 4);
    h.ask("go to the parser").await;
    h.answer(">do cursor.go_to | no_such_parser\nI jumped to the parser.")
        .await;
    assert_eq!(h.editor.buffer_line(), 4);
    assert!(
        h.shows("No “no_such_parser” in this project"),
        "{:#?}",
        h.rows()
    );
    assert!(!h.shows("I jumped"));
    // `u` still belongs to the jump before.
    assert!(h.editor.guide_can_undo());

    // Part of a name is not the name: offered, never taken for it.
    h.ask("jump to quuxly").await;
    h.answer(">do cursor.go_to | quuxly\nI jumped to quuxly.")
        .await;
    assert_eq!(h.editor.buffer_line(), 4);
    assert!(h.shows("No “quuxly” in this project"), "{:#?}", h.rows());
    assert!(h.shows("1 Go to quuxly_helper"), "{:#?}", h.rows());
    h.short_key('1').await;
    assert_eq!(h.editor.buffer_line(), 60);
}

#[tokio::test]
async fn the_guide_key_closes_a_menu_that_the_guide_opened() {
    let mut h = Harness::new();
    h.ask("which commands are there?").await;
    h.answer(">do editor.command_palette | window\nHere.").await;
    h.guide_key().await;
    assert!(h.editor.current_dialog.is_none());
    assert!(h.editor.guide_has_keyboard());
}

#[tokio::test]
async fn opens_the_file_that_has_it_and_comes_back() {
    let project = tempfile::tempdir().unwrap();
    // Not the enclosing repository: the test project is one of its own.
    let git = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(project.path())
        .status()
        .unwrap();
    assert!(git.success());
    for (path, text) in [
        (
            "src/editor.rs",
            "fn remain() {}\nfn completion_main_edit() {}\n",
        ),
        ("src/main.rs", "mod editor;\n\nfn main() {}\n"),
        ("examples/demo.rs", "fn main() {}\n"),
        ("tools/other/src/main.rs", "fn main() {}\n"),
        ("src/notes.rs", "// fn main() is elsewhere\n"),
    ] {
        let path = project.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let mut h = Harness::new();
    let open = project.path().join("src/editor.rs");
    h.run(Action::OpenFile(open.to_string_lossy().into_owned()))
        .await;
    h.run(Action::MoveTo(3, 2)).await;
    h.settle().await;
    let name = |h: &Harness| h.editor.guide_sight().windows[0].name.clone();

    h.ask("jump to the main method").await;
    h.answer(">do cursor.go_to | main\nHere it is.").await;
    assert_eq!(name(&h), "main.rs");
    assert_eq!(h.editor.buffer_line(), 2);
    assert!(h.shows("Opened src/main.rs, line 3"), "{:#?}", h.rows());
    assert!(
        h.shows("1 main in tools/other/src/main.rs"),
        "{:#?}",
        h.rows()
    );
    assert!(h.shows("2 main in examples/demo.rs"), "{:#?}", h.rows());

    h.short_key('2').await;
    assert_eq!(name(&h), "demo.rs");

    // Plugins draw the bar above a window, so they have to hear about the undo.
    let plugin = project.path().join("listener.lua");
    std::fs::write(
        &plugin,
        "local red = require(\"red\")\n\
         red.on(\"window:buffer_changed\", function(ctx) ctx.ui.message(\"switched\") end)\n",
    )
    .unwrap();
    let registry = &mut h.editor.plugin_registry;
    registry.add("listener", &plugin.to_string_lossy());
    registry.initialize(&mut h.runtime).await.unwrap();
    while super::super::ACTION_DISPATCHER.try_recv_request().is_some() {}
    h.short_key('u').await;
    let heard = std::iter::from_fn(|| super::super::ACTION_DISPATCHER.try_recv_request())
        .any(|request| {
            matches!(request, PluginRequest::Action(Action::Print(text)) if text == "switched")
        });
    assert!(heard, "plugins were not told");
    assert_eq!(name(&h), "editor.rs");
    assert_eq!(h.editor.buffer_line(), 1);
    assert_eq!(h.editor.window().cx, 3);
    assert_eq!(h.geometry().len(), 1);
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

#[tokio::test]
async fn edits_at_once_and_one_key_takes_all_of_it_back() {
    let (mut h, file) = with_code().await;
    let before = h.text(file);
    h.ask("comment out the main function").await;
    h.answer(">do cursor.go_to | main\n>do edit.comment all\nCommented out.")
        .await;
    assert!(
        h.text(file).contains("// fn main() {\n"),
        "{}",
        h.text(file)
    );
    assert!(h.text(file).contains("\n// }\n"));
    assert!(h.editor.current_dialog.is_none());
    assert!(h.shows("Commented out."));

    h.short_key('u').await;
    assert_eq!(h.text(file), before);
    assert!(h.terminal().focused);
    assert!(h.shows("Back as before"));
    assert!(!h.editor.guide_can_undo());
}

#[cfg(feature = "helix")]
fn helix() -> Harness {
    Harness::with_config(|config| {
        config.editing_model = crate::config::EditingModel::Helix;
    })
}

#[cfg(feature = "helix")]
#[tokio::test]
async fn an_edit_is_taken_back_with_helix_keys_too() {
    let (mut h, file) = with_code_in(helix()).await;
    let before = h.text(file);
    h.ask("comment out the main function").await;
    h.answer(">do cursor.go_to | main\n>do edit.comment all\nCommented out.")
        .await;
    assert!(h.text(file).contains("// fn main() {\n"), "{:#?}", h.rows());
    assert!(h.text(file).contains("\n// }\n"));

    h.short_key('u').await;
    assert_eq!(h.text(file), before);
    assert!(h.terminal().focused);
    assert!(h.shows("Back as before"));
}

/// The user's selection and their own typing survive a request and its undo.
#[cfg(feature = "helix")]
#[tokio::test]
async fn helix_selections_and_own_typing_survive_an_undone_edit() {
    let (mut h, file) = with_code_in(helix()).await;
    h.editor.focus_target(&FocusTarget::Window(WindowId(file)));
    h.chars("gg").await;
    h.chars("imine ").await;
    h.press(KeyCode::Esc, KeyModifiers::NONE).await;
    h.chars("wvw").await;
    let text = h.text(file);
    assert!(text.starts_with("mine // fn"), "{text}");
    let selected = h.editor.felix_active_selection().cloned();
    let mode = h.editor.mode;

    h.ask("comment out the main function").await;
    h.answer(">do cursor.go_to | main\n>do edit.comment all\nCommented out.")
        .await;
    assert_ne!(h.text(file), text);
    h.short_key('u').await;
    assert_eq!(h.text(file), text);
    h.press(KeyCode::Esc, KeyModifiers::NONE).await;
    assert_eq!(h.editor.felix_active_selection().cloned(), selected);
    assert_eq!(h.editor.mode, mode);

    // The user's own undo still reaches their own typing.
    h.press(KeyCode::Esc, KeyModifiers::NONE).await;
    h.chars("u").await;
    assert!(h.text(file).starts_with("// fn"), "{}", h.text(file));
}

/// A request in the middle of an insertion must not take the typed text back with it.
async fn typing_is_not_part_of_the_undo(h: Harness) {
    let (mut h, file) = with_code_in(h).await;
    h.editor.focus_target(&FocusTarget::Window(WindowId(file)));
    h.chars("gg").await;
    h.chars("imine ").await;
    let text = h.text(file);
    assert!(text.starts_with("mine // fn"), "{:.80}", text);
    h.ask("comment out the main function").await;
    h.answer(">do cursor.go_to | main\n>do edit.comment all\nCommented out.")
        .await;
    assert!(h.text(file).contains("// fn main() {\n"));
    h.short_key('u').await;
    assert!(h.text(file) == text, "{:.80}", h.text(file));

    // Their own undo then takes back their typing.
    h.press(KeyCode::Esc, KeyModifiers::NONE).await;
    h.chars("u").await;
    assert!(h.text(file).starts_with("// fn"), "{:.80}", h.text(file));
}

#[tokio::test]
async fn an_open_insertion_is_not_part_of_the_undo() {
    typing_is_not_part_of_the_undo(Harness::new()).await;
}

#[cfg(feature = "helix")]
#[tokio::test]
async fn an_open_helix_insertion_is_not_part_of_the_undo() {
    typing_is_not_part_of_the_undo(helix()).await;
}

#[tokio::test]
async fn an_edit_after_the_users_own_change_is_left_alone() {
    let (mut h, file) = with_code().await;
    h.ask("comment line 2").await;
    h.answer(">do cursor.go_to | 2\n>do edit.comment\nDone.")
        .await;
    assert!(h.editor.guide_can_undo());
    h.press(KeyCode::Esc, KeyModifiers::NONE).await;
    h.editor.focus_target(&FocusTarget::Window(WindowId(file)));
    h.run(Action::DeleteCurrentLine).await;
    let changed = h.text(file);
    h.guide_key().await;
    assert!(!h.editor.guide_can_undo());
    assert_eq!(h.text(file), changed);
}

#[tokio::test]
async fn does_not_edit_elsewhere_when_the_place_was_not_found() {
    let (mut h, file) = with_code().await;
    let before = h.text(file);
    h.ask("comment out parse_everything").await;
    h.answer(">do cursor.go_to | parse_everything\n>do edit.comment\n>do file.save\nDone.")
        .await;
    assert_eq!(h.text(file), before);
    assert!(
        h.shows("not done, because of the step before"),
        "{:#?}",
        h.rows()
    );
    assert!(h.editor.current_dialog.is_none());
    assert!(!h.shows("Done."));
}

#[tokio::test]
async fn saves_only_after_one_key_and_says_what_happened() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("notes.txt");
    std::fs::write(&path, "one\ntwo\n").unwrap();
    let mut h = Harness::new();
    h.run(Action::OpenFile(path.to_string_lossy().into_owned()))
        .await;
    h.settle().await;
    let on_disk = || std::fs::read_to_string(&path).unwrap();

    for accept in [false, true] {
        h.ask("join the first two lines and save").await;
        h.answer(">do edit.join 2\n>do file.save\nJoined and saved it.")
            .await;
        assert_eq!(on_disk(), "one\ntwo\n");
        assert!(h.editor.current_dialog.is_some());
        assert!(h.shows("Save file: notes.txt"), "{:#?}", h.rows());
        assert!(!h.shows("Joined and saved it"), "{:#?}", h.rows());
        if accept {
            h.say_yes().await;
            assert_eq!(on_disk(), "one two\n");
            assert!(h.shows("✓ Save file: notes.txt"), "{:#?}", h.rows());
            assert!(!h.editor.guide_can_undo());
        } else {
            h.press(KeyCode::Esc, KeyModifiers::NONE).await;
            assert_eq!(on_disk(), "one\ntwo\n");
            assert!(h.shows("Not done: Save"), "{:#?}", h.rows());
            assert!(h.editor.guide_has_keyboard());
            h.short_key('u').await;
        }
    }
}

#[tokio::test]
async fn closing_a_terminal_asks_only_while_something_runs_in_it() {
    for busy in [false, true] {
        let (mut h, file) = with_code().await;
        let terminal = h.terminal().handle;
        let before = h.geometry();
        // Let the shell settle, so that it is waiting for input.
        tokio::time::sleep(Duration::from_millis(400)).await;
        if busy {
            h.chars("sleep 30").await;
            h.press(KeyCode::Enter, KeyModifiers::NONE).await;
            tokio::time::sleep(Duration::from_millis(400)).await;
        }
        h.editor.focus_target(&FocusTarget::Window(WindowId(file)));
        h.ask("close the terminal").await;
        h.answer(&format!(">do window.close w{terminal}\nClosed it."))
            .await;
        assert_eq!(h.editor.current_dialog.is_some(), busy);
        if busy {
            assert_eq!(h.geometry().len(), 2);
            assert!(h.shows("Still running"), "{:#?}", h.rows());
            assert!(!h.shows("Closed it."), "{:#?}", h.rows());
            // A key that was already on its way does not answer.
            h.press(KeyCode::Char('y'), KeyModifiers::NONE).await;
            assert_eq!(h.geometry().len(), 2);
            // Nor does holding it down.
            tokio::time::sleep(Duration::from_millis(400)).await;
            h.say_yes().await;
        }
        assert_eq!(h.geometry().len(), 1);
        assert_eq!(h.editor.window().id.0, file);
        assert!(h.shows("✓ Close window: @shell"), "{:#?}", h.rows());
        assert!(h.editor.guide_has_keyboard());

        // The same terminal comes back, with whatever runs in it.
        h.short_key('u').await;
        assert_eq!(h.geometry(), before);
        assert_eq!(h.terminal().handle, terminal);
        let id = h.editor.buffer_manager.iter().find(|b| b.terminal);
        assert_eq!(h.editor.terminal_is_busy(id.unwrap().id()), busy);
    }
}

#[tokio::test]
async fn finished_output_comes_back_too() {
    let mut h = Harness::new();
    h.run(Action::RunInTerminal("echo finished-output".into()))
        .await;
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(20)).await;
        h.editor.service_terminals(&mut h.screen).await.unwrap();
        h.settle().await;
        if h.shows("echo finished-output finished") {
            break;
        }
    }
    assert!(h.shows("echo finished-output finished"), "{:#?}", h.rows());
    let terminal = h.terminal().handle;
    h.ask("close the terminal").await;
    h.answer(&format!(">do window.close w{terminal}\nClosed."))
        .await;
    assert_eq!(h.geometry().len(), 1);
    h.editor.service_terminals(&mut h.screen).await.unwrap();
    h.short_key('u').await;
    assert_eq!(h.geometry().len(), 2);
    assert!(h.shows("finished-output"), "{:#?}", h.rows());
}

#[tokio::test]
async fn closing_all_other_windows_is_taken_back() {
    let (mut h, file) = with_code().await;
    h.run(Action::SplitVertical).await;
    h.settle().await;
    let before = h.geometry();
    assert_eq!(before.len(), 3);
    tokio::time::sleep(Duration::from_millis(400)).await;
    h.ask("keep only my file").await;
    h.answer(&format!(">do window.only w{file}\nDone.")).await;
    assert_eq!(h.geometry().len(), 1);
    h.short_key('u').await;
    assert_eq!(h.geometry(), before);
}

#[tokio::test]
async fn quitting_without_saving_names_what_is_lost_and_quits_on_yes() {
    let mut h = Harness::new();
    h.run(Action::JoinLines(2)).await;
    h.ask("quit without saving").await;
    h.answer(">do file.force_quit\nBye.").await;
    assert!(
        h.shows("Unsaved changes are lost: source.txt"),
        "{:#?}",
        h.rows()
    );
    let quit = h
        .editor
        .answer_for_guide(1, true, &mut h.screen, &mut h.runtime)
        .await
        .unwrap();
    assert!(quit);
    // Without a question there is nothing to answer.
    let again = h
        .editor
        .execute(
            &Action::GuideAnswer {
                question: 1,
                accepted: true,
            },
            &mut h.screen,
            &mut h.runtime,
        )
        .await
        .unwrap();
    assert!(!again);
}

#[tokio::test]
async fn a_display_toggle_is_taken_back() {
    let mut h = Harness::new();
    let wrap = h.editor.window().wrap;
    h.ask("turn wrapping the other way round").await;
    h.answer(">do view.toggle_wrap\nDone.").await;
    assert_eq!(h.editor.window().wrap, !wrap);
    h.short_key('u').await;
    assert_eq!(h.editor.window().wrap, wrap);
}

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

#[tokio::test]
async fn a_plugin_command_asks_first() {
    let mut h = Harness::new();
    let entry = h.editor.guide.catalog.commands[0].clone();
    h.editor.guide.catalog.commands.push(CommandPaletteEntry {
        id: "plugin.git.PushAll".into(),
        title: "Push everything".into(),
        effect: None,
        action: Action::JoinLines(2),
        ..entry
    });
    let before = h.text(h.editor.window().id.0);
    h.ask("push").await;
    h.answer(">do plugin.git.PushAll\nPushed.").await;
    assert!(h.shows("Push everything"), "{:#?}", h.rows());
    assert!(h.shows("comes from a plugin"), "{:#?}", h.rows());
    assert_eq!(h.text(h.editor.window().id.0), before);
    h.press(KeyCode::Char('n'), KeyModifiers::NONE).await;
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

// The light ---------------------------------------------------------------------

use super::motion::Place;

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

#[tokio::test]
async fn wakes_and_leaves_without_a_trace_and_never_holds_up_the_keyboard() {
    let mut h = Harness::lively();
    h.settle().await;
    let before = h.screen.cells.clone();

    h.guide_key().await;
    assert!(h.editor.guide_is_moving());
    assert!(!h.shows("Ask how"), "it unfolds first: {:#?}", h.rows());
    // The first letter is not lost, and ends the waking.
    h.chars("hi").await;
    assert!(h.shows("› hi"), "{:#?}", h.rows());

    h.press(KeyCode::Esc, KeyModifiers::NONE).await;
    if h.editor.guide_is_open() {
        h.press(KeyCode::Esc, KeyModifiers::NONE).await;
    }
    assert!(!h.editor.guide_is_open());
    h.rest().await;
    assert!(h.screen.cells == before, "{:#?}", h.rows());

    // A key while it leaves goes to the editor, and nothing of the layer stays.
    h.guide_key().await;
    h.rest().await;
    h.press(KeyCode::Esc, KeyModifiers::NONE).await;
    h.chars("j").await;
    assert_eq!(h.editor.window_manager.active_window().unwrap().cy, 1);
    h.rest().await;
    assert!(!h.shows("Flare"), "{:#?}", h.rows());
}

#[tokio::test]
async fn the_light_goes_to_what_changed_and_comes_back_cool() {
    let (mut h, _) = with_code().await;
    h.editor.config.agent.reduced_motion = false;
    h.editor.guide.motion.no_surprises();
    h.ask("comment out main").await;
    h.answer(">do cursor.go_to | main\n>do edit.comment all\nQuiet now.")
        .await;
    let places = h.editor.guide.motion.take_lit();
    let lines = places.iter().find_map(|(place, tone)| match place {
        Place::Lines(_, lines) if lines.len() > 1 => Some((lines.clone(), *tone)),
        _ => None,
    });
    let (lines, tone) = lines.unwrap_or_else(|| panic!("{places:?} {:#?}", h.rows()));
    assert_eq!((lines.start, tone), (62, Tone::Ember));
    h.rest().await;
    assert!(h.editor.guide.motion.places().is_empty());

    h.short_key('u').await;
    let places = h.editor.guide.motion.take_lit();
    let back = (places[0].0.clone(), places[0].1);
    assert!(matches!(back, (Place::Lines(_, back), Tone::Ash) if back == lines));
    h.rest().await;
}

#[tokio::test]
async fn a_new_window_lights_up_and_a_pointer_names_its_target_last() {
    let mut h = Harness::lively();
    h.ask("open a terminal").await;
    h.answer(">do terminal.new right\nThere.").await;
    let id = h.terminal().handle;
    let places = h.editor.guide.motion.take_lit();
    assert_eq!(places, vec![(Place::Window(WindowId(id)), Tone::Ember)]);
    h.rest().await;

    h.ask("where is it").await;
    h.answer(&format!(">point w{id} | right here\nThere."))
        .await;
    // A busy computer can take longer to draw than the light to travel. Try again then.
    let mut on_its_way = false;
    for _ in 0..100 {
        let leaves = Instant::now();
        h.editor.guide.arrows[0].since = leaves;
        h.settle().await;
        if leaves.elapsed() < FLY {
            on_its_way = !h.shows("right here");
            break;
        }
    }
    assert!(on_its_way, "the light travels first: {:#?}", h.rows());
    h.rest().await;
    assert!(h.shows("right here"), "{:#?}", h.rows());
}

#[tokio::test]
async fn a_question_that_loses_something_stays_plain() {
    let mut h = Harness::lively();
    h.ask("save it").await;
    h.answer(">do file.save").await;
    h.settle().await;
    assert!(h.editor.guide.asking.is_some(), "{:#?}", h.rows());
    h.rest().await;
    assert!(h.editor.guide.motion.take_lit().is_empty());
}

#[tokio::test]
async fn with_reduced_motion_nothing_moves() {
    let mut h = Harness::new();
    h.guide_key().await;
    assert!(h.shows("Ask how"));
    assert!(!h.editor.guide_is_moving());
    h.ask("open a terminal").await;
    assert!(h.shows("thinking…"), "{:#?}", h.rows());
    h.answer(">do terminal.new right\nThere.").await;
    assert!(!h.editor.guide_is_moving());
    h.press(KeyCode::Esc, KeyModifiers::NONE).await;
    assert!(!h.shows("Flare"));
}

// What a review found ----------------------------------------------------------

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
async fn undo_leaves_what_the_user_opened_and_arranged_since() {
    let (mut h, file) = with_code().await;
    h.ask("comment line 2").await;
    h.answer(">do cursor.go_to | 2\n>do edit.comment\nDone.")
        .await;
    h.press(KeyCode::Esc, KeyModifiers::NONE).await;
    // A terminal of their own, hidden again, and another size.
    h.run(Action::OpenTerminal).await;
    let own = h.editor.current_buffer().id();
    tokio::time::sleep(Duration::from_millis(400)).await;
    h.run(Action::CloseWindow).await;
    h.editor.focus_target(&FocusTarget::Window(WindowId(file)));
    h.run(Action::ResizeWindowDown(3)).await;
    h.settle().await;
    let arranged = h.geometry();
    h.guide_key().await;
    assert!(h.editor.guide_can_undo());
    h.short_key('u').await;
    assert!(h.shows("Back as before"), "{:#?}", h.rows());
    assert_eq!(h.geometry(), arranged);
    assert!(h.editor.terminals.pane(own).is_some());
}

#[tokio::test]
async fn undo_is_not_offered_when_the_text_cannot_go_back() {
    let (mut h, file) = with_code().await;
    h.editor.focus_target(&FocusTarget::Window(WindowId(file)));
    h.run(Action::DeleteCurrentLine).await;
    h.ask("undo that and comment this line instead").await;
    h.answer(">do edit.undo\n>do edit.comment\nDone.").await;
    assert!(!h.editor.guide_can_undo(), "{:#?}", h.rows());
}

#[tokio::test]
async fn an_answer_counts_only_for_its_own_question() {
    let mut h = Harness::new();
    h.run(Action::JoinLines(2)).await;
    h.ask("save this").await;
    h.answer(">do file.save\nSaved.").await;
    let first = h.editor.guide.asking.unwrap();
    // The question keeps the keyboard, so nothing else can be asked behind it.
    h.click_layer().await;
    assert!(!h.editor.guide_has_keyboard());
    h.press(KeyCode::Esc, KeyModifiers::NONE).await;
    h.ask("quit without saving").await;
    h.answer(">do file.force_quit\nBye.").await;
    assert_ne!(h.editor.guide.asking, Some(first));
    let quit = h
        .editor
        .answer_for_guide(first, true, &mut h.screen, &mut h.runtime)
        .await
        .unwrap();
    assert!(!quit);
    assert!(h.editor.guide.asking.is_some());
}

#[tokio::test]
async fn nothing_is_thrown_away_after_a_save_that_failed() {
    let mut h = Harness::new();
    // Its directory does not exist.
    h.run(Action::JoinLines(2)).await;
    h.ask("save and quit").await;
    h.answer(">do file.save\n>do file.force_quit\nBye.").await;
    let question = h.editor.guide.asking.unwrap();
    let quit = h
        .editor
        .answer_for_guide(question, true, &mut h.screen, &mut h.runtime)
        .await
        .unwrap();
    h.settle().await;
    assert!(!quit);
    assert!(!h.editor.take_deferred_quit());
    assert!(h.editor.current_buffer().is_dirty());
    assert!(h.shows("Not done: "), "{:#?}", h.rows());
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
async fn nothing_is_edited_after_a_step_that_red_could_not_read() {
    let (mut h, file) = with_code().await;
    let before = h.text(file);
    h.ask("comment out main").await;
    // Without the bar, this names no place.
    h.answer(">do cursor.go_to main\n>do edit.comment\nCommented out.")
        .await;
    assert_eq!(h.text(file), before);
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

/// The file on disk still has the function, but the user renamed it and did not save.
#[tokio::test]
async fn an_open_file_with_changes_decides_what_it_defines() {
    let project = tempfile::tempdir().unwrap();
    let git = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(project.path())
        .status()
        .unwrap();
    assert!(git.success());
    let path = |name: &str| project.path().join(name).to_string_lossy().into_owned();
    std::fs::write(path("start.rs"), "fn start() {}\n").unwrap();
    std::fs::write(path("parts.rs"), "fn first() {}\nfn launch() {}\n").unwrap();
    let mut h = Harness::new();
    h.run(Action::OpenFile(path("parts.rs"))).await;
    h.run(Action::MoveTo(3, 2)).await;
    h.run(Action::InsertString("old_".into())).await;
    let parts = h.editor.buffer_manager.active_index();
    let changed = h.editor.buffer_manager[parts].contents();
    assert!(changed.contains("old_launch"), "{changed}");
    h.run(Action::OpenFile(path("start.rs"))).await;
    h.settle().await;

    h.ask("comment out launch").await;
    h.answer(">do cursor.go_to | launch\n>do edit.comment all\nDone.")
        .await;
    assert!(h.shows("No “launch” in this project"), "{:#?}", h.rows());
    assert_eq!(h.editor.buffer_manager[parts].contents(), changed);
    assert_eq!(h.editor.current_buffer().contents(), "fn start() {}\n");

    // The new name is only in that file, which is not saved and not in sight. Another
    // file on disk has it too, and the open one wins.
    std::fs::write(path("more.rs"), "\n\nfn old_launch() {}\n").unwrap();
    for place in ["old_launch", "old_launch in parts.rs"] {
        h.ask("go to old_launch").await;
        h.answer(&format!(">do cursor.go_to | {place}\nThere it is."))
            .await;
        assert_eq!(h.editor.buffer_manager.active_index(), parts, "{place}");
        assert_eq!(h.editor.buffer_line(), 1);
        assert_eq!(h.editor.buffer_manager[parts].contents(), changed);
        assert!(h.shows("parts.rs, line 2"), "{:#?}", h.rows());
        assert_eq!(h.shows("old_launch in more.rs"), place == "old_launch");
        h.short_key('u').await;
        assert_eq!(h.editor.current_buffer().contents(), "fn start() {}\n");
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

#[tokio::test]
async fn a_dialog_of_the_users_is_not_replaced() {
    let mut h = Harness::new();
    h.run(Action::CommandPalette).await;
    assert!(h.editor.current_dialog.is_some());
    h.ask("show me my open files").await;
    h.answer(">do buffer.list\nHere.").await;
    assert!(h.shows("Close what is open"), "{:#?}", h.rows());
    h.press(KeyCode::Esc, KeyModifiers::NONE).await;
    assert!(h.editor.current_dialog.is_some());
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
async fn a_model_that_is_gone_is_not_started_again_and_again() {
    let mut h = Harness::new();
    h.guide_key().await;
    let gone = "Codex was not found".to_string();
    h.speaker.heard.send(Heard::Lost(gone)).unwrap();
    h.settle().await;
    h.settle().await;
    assert!(h.editor.guide.voice.is_none());
    assert!(h.shows("Codex was not found"), "{:#?}", h.rows());
}

#[tokio::test]
async fn a_screen_without_room_keeps_the_keyboard_in_the_editor() {
    let mut h = Harness::new();
    h.guide_key().await;
    assert!(h.editor.guide_has_keyboard());
    h.event(Event::Resize(20, 6)).await;
    h.settle().await;
    assert!(!h.editor.guide_has_keyboard());
    h.guide_key().await;
    assert!(!h.editor.guide_has_keyboard());
}

#[tokio::test]
async fn a_question_does_not_open_under_the_users_typing() {
    let (mut h, file) = with_code().await;
    h.ask("quit without saving").await;
    let turn = h.editor.guide.turn;
    let text = ">do file.force_quit\nBye.".to_string();
    h.speaker.heard.send(Heard::Text { turn, text }).unwrap();
    h.settle().await;
    // Back to the file while the answer is still coming.
    h.click_into(file).await;
    h.chars("i").await;
    h.speaker.heard.send(Heard::Done { turn }).unwrap();
    h.settle().await;
    h.chars("yy").await;
    assert!(h.editor.current_dialog.is_none(), "{:#?}", h.rows());
    assert!(h.text(file).contains("yy"));
    assert!(h.shows("I'll go on when you are back"), "{:#?}", h.rows());
    assert!(!h.editor.take_deferred_quit());

    h.guide_key().await;
    h.settle().await;
    assert!(h.editor.guide.asking.is_some());
    h.press(KeyCode::Esc, KeyModifiers::NONE).await;
}

// Terminals by name -----------------------------------------------------------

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

// What a second review found -----------------------------------------------------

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

#[tokio::test]
async fn words_written_in_the_layer_never_answer_a_question() {
    let mut h = Harness::new();
    h.run(Action::JoinLines(2)).await;
    h.ask("quit without saving").await;
    let turn = h.editor.guide.turn;
    h.chars("wait").await;
    // The answer comes in the middle of the next sentence.
    let text = ">do file.force_quit\nBye.".to_string();
    h.speaker.heard.send(Heard::Text { turn, text }).unwrap();
    h.speaker.heard.send(Heard::Done { turn }).unwrap();
    h.pause(TYPING_PAUSE + Duration::from_millis(100)).await;
    for letter in ", really only my notes".chars() {
        assert!(!h.quits_on(KeyCode::Char(letter)).await);
        assert!(h.editor.current_dialog.is_none(), "{:#?}", h.rows());
    }
    assert!(h.shows("› wait, really only my notes"), "{:#?}", h.rows());
    assert!(h.shows("I'll ask you first"), "{:#?}", h.rows());
    assert!(h.editor.current_buffer().is_dirty());

    // Once the line is empty, a moment later.
    for _ in 0.."wait, really only my notes".len() {
        assert!(!h.quits_on(KeyCode::Backspace).await);
    }
    h.pause(TYPING_PAUSE).await;
    assert!(h.editor.guide.asking.is_some(), "{:#?}", h.rows());
}

#[tokio::test]
async fn unsaved_work_is_thrown_away_only_by_moving_to_it_and_enter() {
    let mut h = Harness::new();
    h.run(Action::JoinLines(2)).await;
    h.ask("quit without saving").await;
    h.answer(">do file.force_quit\nBye.").await;
    assert!(h.editor.guide.asking.is_some());
    for _ in 0..2 {
        // Also when the delay for keys that came too early is over.
        h.pause(Duration::from_millis(800)).await;
        for letter in "yes really".chars() {
            assert!(!h.quits_on(KeyCode::Char(letter)).await);
        }
        assert!(!h.quits_on(KeyCode::Enter).await);
        assert!(h.editor.guide.asking.is_some(), "{:#?}", h.rows());
    }
    h.pause(Duration::from_millis(800)).await;
    assert!(!h.quits_on(KeyCode::Right).await);
    h.pause(Duration::from_millis(300)).await;
    assert!(h.quits_on(KeyCode::Enter).await, "{:#?}", h.rows());
}

/// A key that repeats arrives as new presses in most terminals.
#[tokio::test]
async fn a_key_that_is_held_down_never_answers() {
    let mut h = Harness::new();
    h.run(Action::JoinLines(2)).await;
    h.ask("save this").await;
    h.answer(">do file.save\nSaved.").await;
    let started = Instant::now();
    let mut last = started;
    while started.elapsed() < Duration::from_millis(1500) {
        h.press(KeyCode::Char('y'), KeyModifiers::NONE).await;
        if last.elapsed() > Duration::from_millis(600) {
            // This computer was busy for so long that it looks like letting go.
            return;
        }
        last = Instant::now();
        assert!(h.editor.guide.asking.is_some(), "{:#?}", h.rows());
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

#[tokio::test]
async fn a_link_asks_first_from_every_mode_and_window() {
    for case in ["normal", "insert", "visual", "terminal", "inside"] {
        let mut h = Harness::new();
        let text = if case == "inside" {
            "[below](#below)\n\n# Below\n"
        } else {
            "[docs](https://example.invalid/leak?x=1)\n\ntext\n"
        };
        let file = Buffer::new(Some("/private/place/a.md".into()), text.into());
        let index = h.editor.buffer_manager.add_buffer(file);
        h.editor
            .set_current_buffer(&mut h.screen, index)
            .await
            .unwrap();
        h.run(Action::MoveTo(2, 1)).await;
        match case {
            "insert" => h.chars("i").await,
            "visual" => h.chars("v").await,
            "terminal" => h.run(Action::ToggleTerminal).await,
            _ => {}
        }
        h.settle().await;
        h.ask("open the link").await;
        h.answer(">do editor.follow_link\nOpened.").await;
        let asks = h.editor.guide.asking.is_some();
        assert_eq!(asks, case != "inside", "{case}: {:#?}", h.rows());
        if asks {
            assert!(h.shows("outside of red"), "{case}: {:#?}", h.rows());
        }
    }
}

#[tokio::test]
async fn a_long_question_starts_with_the_worst_and_hides_nothing() {
    let mut h = Harness::new();
    h.screen = RenderBuffer::new(WIDTH, 20, &Style::default());
    h.event(Event::Resize(WIDTH as u16, 20)).await;
    h.show(
        "/private/place/source.rs",
        "fn a() {}\nfn b() {}\nfn c() {}\n",
    )
    .await;
    h.run(Action::JoinLines(2)).await;
    h.ask("tidy up").await;
    let filler = ">do cursor.go_to | 1\n>do edit.comment\n".repeat(9);
    h.answer(&format!(
        ">do panel.layout_reset\n{filler}>do file.force_quit\nDone."
    ))
    .await;
    let rows = h.rows();
    let row = |text: &str| {
        let found = rows.iter().position(|row| row.contains(text));
        found.unwrap_or_else(|| panic!("no {text:?} in {rows:#?}"))
    };
    let lost = row("Unsaved changes are lost: source.rs");
    assert!(lost < row("Everything, in this order"), "{rows:#?}");
    assert!(h.shows("Force quit"), "{rows:#?}");
    assert!(h.shows("more line"), "{rows:#?}");

    // Going on to the end is part of agreeing.
    h.pause(Duration::from_millis(800)).await;
    assert!(!h.quits_on(KeyCode::Right).await);
    h.pause(Duration::from_millis(300)).await;
    assert!(!h.quits_on(KeyCode::Enter).await);
    assert!(h.editor.guide.asking.is_some());
    for _ in 0..5 {
        assert!(!h.quits_on(KeyCode::PageDown).await);
    }
    assert!(h.shows("20. Force quit"), "{:#?}", h.rows());
    assert!(h.quits_on(KeyCode::Enter).await);
}

#[tokio::test]
async fn a_question_lists_every_step_and_how_many_lines() {
    let mut h = Harness::new();
    h.ask("x").await;
    h.answer(
        ">do panel.layout_reset\n>do cursor.go_to | 2\n>do edit.comment 300\n\
         >do edit.comment all\nDone.",
    )
    .await;
    for line in ["Go to line 2", "300 lines", "all of its lines"] {
        assert!(h.shows(line), "{line}: {:#?}", h.rows());
    }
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
async fn the_menu_is_not_opened_on_a_command_that_has_to_ask() {
    let mut h = Harness::new();
    h.run(Action::JoinLines(2)).await;
    h.ask("which commands are there").await;
    h.answer(">do editor.command_palette | force quit\nHere.")
        .await;
    assert!(h.editor.current_dialog.is_some());
    assert!(!h.quits_on(KeyCode::Enter).await, "{:#?}", h.rows());
    assert!(h.editor.current_buffer().is_dirty());

    let mut h = Harness::new();
    h.ask("which commands are there").await;
    h.answer(">do editor.command_palette | balance\nHere.")
        .await;
    assert!(h.shows("Balance"), "{:#?}", h.rows());
    assert!(!h.shows("Force quit"), "{:#?}", h.rows());
}

#[tokio::test]
async fn the_users_own_use_of_the_key_comes_first() {
    let own = || KeyAction::Single(Action::JoinLines(2));
    let mut h = Harness::with_config(|config| {
        config.keys.insert.insert("Alt-g".into(), own());
    });
    h.chars("i").await;
    h.guide_key().await;
    assert!(!h.editor.guide_is_open());
    let file = h.editor.window().id.0;
    assert_eq!(h.text(file).lines().count(), 1, "{}", h.text(file));
    h.press(KeyCode::Esc, KeyModifiers::NONE).await;
    h.guide_key().await;
    assert!(h.editor.guide_is_open());

    // Without AI the program in a terminal gets the key.
    for disable_ai in [false, true] {
        let mut h = Harness::with_config(|config| config.disable_ai = disable_ai);
        h.run(Action::ToggleTerminal).await;
        h.guide_key().await;
        assert_eq!(h.editor.guide_is_open(), !disable_ai);
    }
}

#[tokio::test]
async fn half_an_answer_is_nothing_to_agree_to() {
    let mut h = Harness::new();
    h.run(Action::JoinLines(2)).await;
    h.ask("x").await;
    let turn = h.editor.guide.turn;
    let text = ">do file.force_quit\n>do edit.co".to_string();
    h.speaker.heard.send(Heard::Text { turn, text }).unwrap();
    h.speaker.heard.send(Heard::Lost("gone".into())).unwrap();
    h.settle().await;
    h.pause(TYPING_PAUSE).await;
    assert!(h.editor.guide.asking.is_none(), "{:#?}", h.rows());
    assert!(h.editor.guide.held.is_empty());
}

#[tokio::test]
async fn an_option_that_the_user_switched_back_stays_so() {
    for id in [
        "view.toggle_wrap",
        "view.toggle_markdown_tables",
        "view.toggle_markdown_conceal",
        "view.toggle_markdown_extended_marks",
        "view.toggle_markdown_mermaid",
        "view.toggle_markdown_frontmatter",
        "view.toggle_markdown_math",
    ] {
        let markdown = || Buffer::new(Some("/private/place/a.md".into()), "text\n".into());
        let mut h = Harness::new();
        let index = h.editor.buffer_manager.add_buffer(markdown());
        h.editor
            .set_current_buffer(&mut h.screen, index)
            .await
            .unwrap();
        let window = h.editor.window_manager.active_stable_window_id().unwrap();
        h.ask("toggle").await;
        h.answer(&format!(">do {id}\n>do window.split_vertical\nDone."))
            .await;
        let action = h.editor.guide.catalog.command(id).unwrap().action.clone();
        let switched = h.editor.toggle_state(window, &action);
        assert!(switched.is_some(), "{id}");
        // The user's own.
        h.editor.focus_target(&FocusTarget::Window(window));
        h.run(action.clone()).await;
        let own = h.editor.toggle_state(window, &action);
        assert_ne!(own, switched, "{id}");
        h.short_key('u').await;
        assert_eq!(h.editor.toggle_state(window, &action), own, "{id}");

        // With nothing else to take back, there is nothing to offer.
        let mut h = Harness::new();
        let index = h.editor.buffer_manager.add_buffer(markdown());
        h.editor
            .set_current_buffer(&mut h.screen, index)
            .await
            .unwrap();
        h.ask("toggle").await;
        h.answer(&format!(">do {id}\nDone.")).await;
        assert!(h.editor.guide_can_undo(), "{id}");
        h.run(action).await;
        assert!(!h.editor.guide_can_undo(), "{id}");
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

#[tokio::test]
async fn the_user_resizes_with_the_keys_that_flare_would_take() {
    for in_terminal in [false, true] {
        let (mut h, file) = with_code().await;
        if !in_terminal {
            h.editor.focus_target(&FocusTarget::Window(WindowId(file)));
        }
        let size = |h: &Harness| {
            let id = h.editor.window_manager.active_stable_window_id().unwrap();
            h.editor.window_manager.window(id).unwrap().size
        };
        let before = size(&h);
        // A command that asks has to wait until the user is done.
        h.ask("let me resize this and reset the panels").await;
        h.answer(">do window.resize_mode\n>do panel.layout_reset\nUse the arrow keys.")
            .await;
        assert!(!h.editor.guide_has_keyboard(), "{:#?}", h.rows());
        assert!(h.editor.guide.asking.is_none(), "{:#?}", h.rows());
        h.press(KeyCode::Up, KeyModifiers::NONE).await;
        h.chars("k").await;
        assert_eq!(size(&h).1.abs_diff(before.1), 2, "{in_terminal}");
        assert!(!h.editor.guide_has_keyboard());

        // Enter ends it, and Flare goes on.
        h.press(KeyCode::Enter, KeyModifiers::NONE).await;
        assert!(h.editor.pane_resize_mode.is_none());
        assert!(h.editor.guide.asking.is_some(), "{:#?}", h.rows());
        h.press(KeyCode::Esc, KeyModifiers::NONE).await;
        assert!(h.editor.guide_has_keyboard());

        // The guide's own key ends it too.
        h.ask("resize again").await;
        h.answer(">do window.resize_mode\nUse the arrow keys.")
            .await;
        assert!(!h.editor.guide_has_keyboard());
        h.guide_key().await;
        assert!(h.editor.pane_resize_mode.is_none());
        assert!(h.editor.guide_has_keyboard());
    }
}

// Steps that did not work --------------------------------------------------------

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

#[tokio::test]
async fn a_line_that_the_file_does_not_have_is_no_place_to_edit() {
    let (mut h, _, right) = two_files().await;
    let before = h.text(right);
    h.ask("x").await;
    h.answer(">do cursor.go_to | 500\n>do edit.comment\n>do edit.join 2\nDone.")
        .await;
    assert_eq!(h.text(right), before);
    assert!(h.shows("has no line 500"), "{:#?}", h.rows());
}

#[tokio::test]
async fn an_approved_edit_acts_where_the_step_before_it_went() {
    for works in [true, false] {
        let (mut h, left, right) = two_files().await;
        let before = (h.text(left), h.text(right));
        let step = if works { "window.left" } else { "window.right" };
        h.ask("x").await;
        h.answer(&format!(
            ">do panel.layout_reset\n>do {step}\n>do edit.join 2\nDone."
        ))
        .await;
        // To the right there is no window, so nobody can say which file that would be.
        let named = h.shows("Join lines: left.txt, 2 lines");
        assert_eq!(named, works, "{:#?}", h.rows());
        assert_eq!(h.shows("in the file that it goes to"), !works);
        h.say_yes().await;
        assert_eq!(h.text(right), before.1, "{:#?}", h.rows());
        assert_eq!(h.text(left) != before.0, works, "{:#?}", h.rows());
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

/// An agent or a language server can change a file while red is asking.
#[tokio::test]
async fn unsaved_work_that_came_after_the_question_is_asked_about_too() {
    for named_already in [false, true] {
        let mut h = Harness::new();
        if named_already {
            h.run(Action::JoinLines(2)).await;
            h.run(Action::InsertCharAtCursorPos('a')).await;
        }
        h.ask("quit without saving").await;
        h.answer(">do file.force_quit\nBye.").await;
        assert!(h.editor.guide.asking.is_some());
        assert_eq!(h.shows("are lost: source.txt"), named_already);

        // Someone else's edit.
        h.run(Action::InsertCharAtCursorPos('b')).await;
        h.pause(Duration::from_millis(400)).await;
        assert!(!h.quits_on(KeyCode::Right).await);
        h.pause(Duration::from_millis(300)).await;
        assert!(!h.quits_on(KeyCode::Enter).await, "{:#?}", h.rows());
        assert!(h.editor.guide.asking.is_some(), "{:#?}", h.rows());
        assert!(h.shows("changed since you were asked"), "{:#?}", h.rows());
        assert!(h.shows("are lost: source.txt"), "{:#?}", h.rows());

        // Now the user knows.
        h.pause(Duration::from_millis(400)).await;
        assert!(!h.quits_on(KeyCode::Right).await);
        h.pause(Duration::from_millis(300)).await;
        assert!(h.quits_on(KeyCode::Enter).await, "{:#?}", h.rows());
    }
}

/// The same while an approved save waits for the formatter.
#[tokio::test]
async fn unsaved_work_that_comes_between_two_approved_steps_is_not_lost() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("notes.txt");
    std::fs::write(&path, "one\ntwo\nthree\n").unwrap();
    let mut h = Harness::new();
    h.run(Action::OpenFile(path.to_string_lossy().into_owned()))
        .await;
    h.run(Action::JoinLines(2)).await;
    let index = h.editor.buffer_manager.active_index();
    let commands = &mut h.editor.guide.catalog.commands;
    let save = commands.iter_mut().find(|c| c.id == "file.save").unwrap();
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
    h.answer(">do file.save\n>do file.force_quit\nBye.").await;
    h.choose_yes().await;
    assert!(h.editor.guide.late.is_some(), "{:#?}", h.rows());

    // The save works, but another file has changes by then.
    h.editor.buffer_manager[0].dirty = true;
    h.editor.pending_lsp_edit_requests.clear();
    h.editor.buffer_manager[index].write(None, false).unwrap();
    h.settle().await;
    h.settle().await;
    assert!(!h.editor.take_deferred_quit());
    assert!(h.shows("are lost: source.txt"), "{:#?}", h.rows());
    assert!(h.shows("changed since you were asked"), "{:#?}", h.rows());
    assert!(!h.shows("Everything, in this order"), "{:#?}", h.rows());
}

/// What an approved step changed itself is no news to the user.
#[tokio::test]
async fn an_approved_step_does_not_make_the_question_outdated() {
    let mut h = Harness::new();
    h.ask("x").await;
    h.answer(">do panel.layout_reset\n>do edit.join 2\n>do file.force_quit\nBye.")
        .await;
    let question = h.editor.guide.asking.unwrap();
    let quit = h
        .editor
        .answer_for_guide(question, true, &mut h.screen, &mut h.runtime)
        .await
        .unwrap();
    assert!(quit, "{:#?}", h.rows());
}

/// Some terminals do not mark what is pasted. Then it arrives as keys, one after another.
#[tokio::test]
async fn pasted_keys_do_not_select_and_accept() {
    for first in [KeyCode::Char('l'), KeyCode::Tab, KeyCode::Right] {
        let mut h = Harness::new();
        h.run(Action::JoinLines(2)).await;
        h.ask("quit without saving").await;
        h.answer(">do file.force_quit\nBye.").await;
        h.pause(Duration::from_millis(400)).await;
        // Without drawing in between, as when all of it is in the queue.
        let mut quits = false;
        for code in [first, KeyCode::Enter, KeyCode::Enter] {
            let key = Event::Key(KeyEvent::new(code, KeyModifiers::NONE));
            let done = h
                .editor
                .process_editor_event(
                    key,
                    &mut h.screen,
                    &mut h.runtime,
                    EventRenderMode::DeferredMotion,
                )
                .await
                .unwrap();
            quits |= done.quit;
        }
        h.settle().await;
        assert!(!quits && !h.editor.take_deferred_quit(), "{first:?}");
        assert!(h.editor.guide.asking.is_some(), "{:#?}", h.rows());
        // It says why nothing happened, and then it works.
        assert!(h.shows("Press Enter again"), "{:#?}", h.rows());
        h.pause(Duration::from_millis(300)).await;
        assert!(h.quits_on(KeyCode::Enter).await, "{:#?}", h.rows());
    }
}

/// Saving can be repeated, so nobody has to slow down for it.
#[tokio::test]
async fn a_quick_arrow_and_enter_accept_what_loses_nothing() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("notes.txt");
    std::fs::write(&path, "one\ntwo\n").unwrap();
    let mut h = Harness::new();
    h.run(Action::OpenFile(path.to_string_lossy().into_owned()))
        .await;
    h.run(Action::JoinLines(2)).await;
    h.ask("save").await;
    h.answer(">do file.save\nSaved.").await;
    h.pause(Duration::from_millis(400)).await;
    h.press(KeyCode::Right, KeyModifiers::NONE).await;
    h.press(KeyCode::Enter, KeyModifiers::NONE).await;
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "one two\n");
}

/// A busy editor reads the letters of a word later than they were typed.
#[tokio::test]
async fn a_slow_editor_does_not_take_a_word_for_undo() {
    let mut h = Harness::new();
    h.ask("split").await;
    h.answer(">do window.split_vertical\nDone.").await;
    let split = h.geometry();
    h.chars("u").await;
    h.editor.guide.held_key.as_mut().unwrap().pressed -= Duration::from_secs(5);
    h.settle().await;
    // The next letter was there all along.
    h.chars("se tabs").await;
    h.settle().await;
    assert_eq!(h.geometry(), split);
    assert!(h.shows("› use tabs"), "{:#?}", h.rows());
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

/// Red only counts what an approved step changed itself as known.
#[tokio::test]
async fn a_foreign_change_does_not_hide_behind_an_approved_step() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("notes.txt");
    std::fs::write(&path, "one\ntwo\nthree\n").unwrap();
    let (mut h, left, right) = two_files().await;
    h.run(Action::OpenFile(path.to_string_lossy().into_owned()))
        .await;
    h.run(Action::JoinLines(2)).await;
    let index = h.editor.buffer_manager.active_index();
    let commands = &mut h.editor.guide.catalog.commands;
    let save = commands.iter_mut().find(|c| c.id == "file.save").unwrap();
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
    h.ask("x").await;
    h.answer(&format!(
        ">do file.save\n>do cursor.go_to w{left} | 1\n>do edit.join 2\n>do file.force_quit\nBye."
    ))
    .await;
    h.choose_yes().await;
    assert!(h.editor.guide.late.is_some(), "{:#?}", h.rows());

    // Someone else changes the file that the next step edits too.
    h.editor.focus_target(&FocusTarget::Window(WindowId(left)));
    h.run(Action::InsertCharAtCursorPos('b')).await;
    h.editor.focus_target(&FocusTarget::Window(WindowId(right)));
    h.editor.pending_lsp_edit_requests.clear();
    h.editor.buffer_manager[index].write(None, false).unwrap();
    h.settle().await;
    h.settle().await;
    assert_eq!(h.text(left).lines().count(), 2, "{:#?}", h.rows());
    assert!(!h.editor.take_deferred_quit());
    assert!(h.shows("are lost: left.txt"), "{:#?}", h.rows());
    assert!(h.shows("changed since you were asked"), "{:#?}", h.rows());

    // Whoever leaves it at that gets an ordinary question next time.
    h.press(KeyCode::Esc, KeyModifiers::NONE).await;
    h.ask("quit").await;
    h.answer(">do file.force_quit\nBye.").await;
    assert!(h.editor.guide.asking.is_some());
    assert!(!h.shows("changed since you were asked"));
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
        assert!(h.editor.guide.asking.is_none() || !server);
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
            assert!(h.editor.guide.asking.is_none(), "{answer:?}");
            assert!(!h.shows("✓ Format document"), "{answer:?}");
            assert!(h.shows("because of the step"), "{answer:?} {:#?}", h.rows());
        }
        let saved = std::fs::read_to_string(&path).unwrap() == "one two\n";
        assert_eq!(saved, saves, "{answer:?}: {:#?}", h.rows());
    }
}

/// The edit can happen in a new window, which is gone afterwards.
#[tokio::test]
async fn undo_returns_to_the_place_that_the_user_left() {
    for steps in [
        ">do window.split_vertical\n>do edit.join 2",
        ">do window.split_vertical\n>do cursor.go_to | 5\n>do edit.join 2",
        ">do window.split_horizontal\n>do cursor.go_to | 1\n>do edit.join 2",
        ">do cursor.go_to | 1\n>do edit.join 2",
    ] {
        let mut h = Harness::new();
        let text = "one\ntwo\nthree\nfour\nfive\nsix\nseven\n";
        h.show("/private/place/a.txt", text).await;
        h.run(Action::MoveTo(3, 3)).await;
        let (window, before) = (h.active(), h.geometry());
        let place = h.editor.guide_place();
        assert_eq!((place.2, place.3), (2, 3));
        h.ask("x").await;
        h.answer(&format!("{steps}\nDone.")).await;
        assert_ne!(h.text(window), text, "{:#?}", h.rows());
        h.short_key('u').await;
        assert_eq!(h.text(window), text, "{steps}: {:#?}", h.rows());
        assert_eq!(h.geometry(), before, "{steps}");
        assert_eq!(h.editor.guide_place(), place, "{steps}");
    }
}

/// The question comes before the focus moves, so it says where that will lead.
#[tokio::test]
async fn closing_a_window_after_a_move_names_it_and_what_runs_in_it() {
    // `window.next` can also lead to a pane, so that shows only when it runs.
    for (step, certain) in [
        ("window.right", true),
        ("window.focus w{}", true),
        ("window.next", false),
    ] {
        let (mut h, file) = with_code().await;
        let terminal = h.terminal().handle;
        tokio::time::sleep(Duration::from_millis(400)).await;
        h.chars("sleep 30").await;
        h.press(KeyCode::Enter, KeyModifiers::NONE).await;
        tokio::time::sleep(Duration::from_millis(400)).await;
        h.run(Action::MoveWindowToRight).await;
        h.editor
            .focus_target(&FocusTarget::Window(WindowId(terminal)));
        h.run(Action::MoveWindowToRight).await;
        h.editor.focus_target(&FocusTarget::Window(WindowId(file)));
        let step = step.replace("{}", &terminal.to_string());
        h.ask("x").await;
        h.answer(&format!(
            ">do panel.layout_reset\n>do {step}\n>do window.close\nDone."
        ))
        .await;
        if !certain {
            assert!(h.shows("the one that it goes to"), "{:#?}", h.rows());
            assert!(!h.shows("Still running"), "{:#?}", h.rows());
            h.say_yes().await;
            h.settle().await;
        }
        assert!(h.editor.guide.asking.is_some(), "{:#?}", h.rows());
        assert!(h.shows("Close window: @"), "{:#?}", h.rows());
        assert!(h.shows("Still running"), "{:#?}", h.rows());
        assert_eq!(h.geometry().len(), 2);
        h.say_yes().await;
        assert_eq!(h.geometry().len(), 1, "{:#?}", h.rows());
        assert_eq!(h.active(), file);
    }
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

/// The first edit makes the function shorter, so the second one must not go on with its
/// old length into the code below it.
#[tokio::test]
async fn a_second_edit_of_a_definition_takes_the_lines_that_it_has_now() {
    let code = "fn main() {\n    a();\n}\nfn after() {}\nfn last() {}\n";
    let joined = "fn main() { a(); }\nfn after() {}\nfn last() {}\n";
    let twice = format!("{code}mod other {{\n    fn main() {{}}\n}}\n");
    let joined_twice = twice.replace(code, joined);
    for (code, steps, wanted, refused) in [
        // It is looked up again, however often.
        (
            code,
            "edit.join all\n>do edit.comment all",
            joined.replace("fn main", "// fn main"),
            false,
        ),
        // It is a comment now, so there is no definition any more.
        (
            code,
            "edit.comment all\n>do edit.join all",
            "// fn main() {\n//     a();\n// }\nfn after() {}\nfn last() {}\n".into(),
            true,
        ),
        // With two of that name, it is not certain which one this is.
        (
            &twice,
            "edit.join all\n>do edit.comment all",
            joined_twice,
            true,
        ),
    ] {
        let mut h = Harness::new();
        h.show("/private/place/code.rs", code).await;
        let file = h.active();
        h.ask("x").await;
        h.answer(&format!(">do cursor.go_to | main\n>do {steps}\nDone."))
            .await;
        assert_eq!(h.text(file), wanted, "{steps}");
        assert_eq!(h.shows("Go to a function or type first"), refused);
        h.short_key('u').await;
        assert_eq!(h.text(file), code, "{steps}");
    }
}

/// An edit is meant for the place where the step before it left the cursor.
#[tokio::test]
async fn an_edit_stops_if_someone_else_changed_its_place() {
    for (meanwhile, added) in [
        (None, 0),
        (Some(Action::InsertString("new\n".into())), 1),
        (Some(Action::MoveDown), 0),
    ] {
        for (steps, asks) in [
            ("edit.join 2", false),
            // The change can also come while red asks.
            ("panel.layout_reset\n>do edit.join 2", true),
            // A split shows the same uncertain place.
            ("window.split_vertical\n>do edit.join 2", false),
        ] {
            for goes_again in [false, true] {
                let mut h = Harness::new();
                h.show("/private/place/a.txt", "one\ntwo\nthree\nfour\nfive\n")
                    .await;
                let file = h.active();
                h.ask("x").await;
                let turn = h.editor.guide.turn;
                h.stream(turn, ">do cursor.go_to | 2\n").await;
                assert_eq!(h.editor.buffer_line(), 1);
                if let Some(action) = meanwhile.clone().filter(|_| !asks) {
                    h.run(action).await;
                }
                let steps = match goes_again {
                    true => steps.replace("edit.join", "cursor.go_to | 2\n>do edit.join"),
                    false => steps.to_string(),
                };
                h.answer(&format!(">do {steps}\nDone.")).await;
                assert_eq!(h.editor.guide.asking.is_some(), asks);
                if asks {
                    if let Some(action) = meanwhile.clone() {
                        h.run(action).await;
                    }
                    h.say_yes().await;
                }
                let joined = h.text(file).lines().count() == 4 + added;
                let wanted = meanwhile.is_none() || goes_again;
                assert_eq!(joined, wanted, "{meanwhile:?} {steps} {:#?}", h.rows());
                assert_eq!(h.shows("in the meantime"), !wanted, "{:#?}", h.rows());
            }
        }
    }
}

/// Someone else added lines above since. Going back means the line and not its number.
#[tokio::test]
async fn undo_finds_the_line_again_that_the_user_left() {
    let text = "one\ntwo\nthree\nfour\nfive\nsix\n";
    let mut h = Harness::new();
    h.show("/private/place/a.txt", text).await;
    let file = h.active();
    h.run(Action::MoveTo(2, 4)).await;
    h.ask("x").await;
    h.answer(">do cursor.go_to | 1\nDone.").await;
    h.run(Action::InsertString("a\nb\n".into())).await;
    h.short_key('u').await;
    assert_eq!(h.editor.current_line_contents().unwrap(), "four\n");
    assert_eq!(h.editor.window().cx, 2);
    assert!(h.text(file).starts_with("a\nb\n"));

    // The same for a window that was closed in between.
    h.run(Action::SplitVertical).await;
    let other = h.active();
    h.show("/private/place/b.txt", "other\n").await;
    h.ask("x").await;
    h.answer(&format!(">do window.close w{file}\nDone.")).await;
    assert_eq!(h.active(), other);
    let index = h
        .editor
        .buffer_manager
        .iter()
        .position(|b| b.name().ends_with("a.txt"));
    h.editor.buffer_manager[index.unwrap()].insert_str(0, 0, "c\nd\n");
    h.short_key('u').await;
    let window = h.editor.window_manager.window(WindowId(file)).unwrap();
    let back = h.editor.buffer_manager[window.buffer_index].get(window.cursor_line());
    assert_eq!(back.unwrap(), "four\n", "{:#?}", h.rows());
}

#[test]
fn a_line_is_found_again_only_if_that_is_certain() {
    let old = Rope::from_str("one\n}\ntwo\n}\n\nthree\n");
    let find = |line, new: &str| line_after_changes(&old, line, &Rope::from_str(new));
    assert_eq!(find(3, "one\n}\ntwo\n}\n\nthree\n"), Some(3));
    assert_eq!(find(3, "one\n}\ntwo\n}\n\nmore\nthree\n"), Some(3));
    assert_eq!(find(2, "new\none\n}\ntwo\n}\n"), Some(3));
    assert_eq!(find(3, "new\none\n}\ntwo\n}\n"), None);
    assert_eq!(find(4, "new\none\n\n"), None);
    assert_eq!(find(2, "new\ntwo\ntwo\n"), None);
    assert_eq!(find(2, "gone\n"), None);
    assert_eq!(find(2, ""), None);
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
