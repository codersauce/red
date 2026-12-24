use super::*;
use std::sync::{Arc, Mutex};

const PANEL: &str = "agent-conversation";
const WIDTH: usize = 100;
const HEIGHT: usize = 24;

/// Records every copy, so a test can tell one copy from two of the same text.
#[derive(Clone, Default)]
struct RecordingClipboard(Arc<Mutex<Vec<String>>>);

impl RecordingClipboard {
    fn copies(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
}

impl ClipboardProvider for RecordingClipboard {
    fn get_text(&mut self) -> anyhow::Result<Option<String>> {
        Ok(self.0.lock().unwrap().last().cloned())
    }

    fn set_text(&mut self, text: &str) -> anyhow::Result<()> {
        self.0.lock().unwrap().push(text.to_owned());
        Ok(())
    }
}

/// Refuses every copy, as OSC 52 does above `clipboard.max_bytes`.
struct FullClipboard;

impl ClipboardProvider for FullClipboard {
    fn get_text(&mut self) -> anyhow::Result<Option<String>> {
        Ok(None)
    }

    fn set_text(&mut self, _text: &str) -> anyhow::Result<()> {
        anyhow::bail!("copy exceeds clipboard.max_bytes (3 bytes)")
    }
}

fn editor_with_answer(answer: &str) -> (Editor, RecordingClipboard) {
    let config = Config::default();
    let mut editor = Editor::with_size(
        Box::new(crate::lsp::LspManager::new(config.lsp.clone())),
        WIDTH,
        HEIGHT,
        config,
        Theme::default(),
        vec![Buffer::new(None, "document".into())],
    )
    .unwrap();
    editor.test_disable_terminal_output();
    let clipboard = RecordingClipboard::default();
    editor.test_set_clipboard(Box::new(clipboard.clone()));
    editor.test_create_text_panel(
        PANEL,
        plugin::PanelConfig {
            side: plugin::PanelSide::Right,
            width: 48,
            title: Some("Agent".into()),
            composer: Some(plugin::TextPanelComposerConfig {
                placeholder: "Ask".into(),
                rows: 3,
            }),
            ..plugin::PanelConfig::default()
        },
    );
    editor.test_update_text_panel(
        PANEL,
        [
            (plugin::TextPanelBlockKind::User, "question"),
            (plugin::TextPanelBlockKind::Agent, answer),
        ]
        .into_iter()
        .enumerate()
        .map(|(index, (kind, text))| plugin::TextPanelBlock {
            id: format!("block:{index}"),
            kind,
            format: plugin::TextPanelBlockFormat::Plain,
            text: text.into(),
        })
        .collect(),
    );
    assert!(editor.panel_manager.focus_panel(PANEL, WIDTH));
    (editor, clipboard)
}

fn screen(editor: &mut Editor) -> Vec<String> {
    let mut buffer = RenderBuffer::new(WIDTH, HEIGHT, &Style::default());
    editor.render(&mut buffer).unwrap();
    (0..HEIGHT)
        .map(|y| {
            (0..WIDTH)
                .map(|x| buffer.cells[y * WIDTH + x].text.as_str())
                .collect()
        })
        .collect()
}

fn shows(editor: &mut Editor, text: &str) -> bool {
    screen(editor).iter().any(|row| row.contains(text))
}

/// The screen cell of `text` in the panel.
fn cell_of(editor: &mut Editor, text: &str) -> (u16, u16) {
    let (y, row) = screen(editor)
        .into_iter()
        .enumerate()
        .find(|(_, row)| row.contains(text))
        .unwrap_or_else(|| panic!("{text:?} is not on screen"));
    let column = row[..row.find(text).unwrap()].chars().count();
    (u16::try_from(column).unwrap(), u16::try_from(y).unwrap())
}

fn mouse(editor: &mut Editor, kind: MouseEventKind, (column, row): (u16, u16)) {
    let event = Event::Mouse(MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    });
    editor.handle_event(&event).unwrap();
}

fn press(editor: &mut Editor, code: KeyCode) {
    let event = Event::Key(KeyEvent::new(code, KeyModifiers::NONE));
    editor.handle_event(&event).unwrap();
}

/// Drags from the start of `from` to the start of `to`, both included.
fn drag(editor: &mut Editor, from: &str, to: &str) {
    let (start, end) = (cell_of(editor, from), cell_of(editor, to));
    mouse(editor, MouseEventKind::Down(MouseButton::Left), start);
    mouse(editor, MouseEventKind::Drag(MouseButton::Left), end);
    mouse(editor, MouseEventKind::Up(MouseButton::Left), end);
}

#[test]
fn a_drag_copies_once_on_release_and_leaves_the_selection_for_y() {
    let (mut editor, clipboard) = editor_with_answer("alpha beta\ngamma delta");
    let start = cell_of(&mut editor, "alpha");
    let end = cell_of(&mut editor, "beta");

    mouse(&mut editor, MouseEventKind::Down(MouseButton::Left), start);
    mouse(&mut editor, MouseEventKind::Drag(MouseButton::Left), end);
    assert!(clipboard.copies().is_empty());
    let cursor = editor.render_cursor_position();

    mouse(&mut editor, MouseEventKind::Up(MouseButton::Left), end);
    assert_eq!(clipboard.copies(), ["alpha b"]);
    assert_eq!(editor.render_cursor_position(), cursor);
    assert!(shows(&mut editor, "Copied 7 characters"));

    mouse(&mut editor, MouseEventKind::Up(MouseButton::Left), end);
    assert_eq!(clipboard.copies().len(), 1);

    press(&mut editor, KeyCode::Char('y'));
    assert_eq!(clipboard.copies(), ["alpha b", "alpha b"]);
}

#[test]
fn enter_still_copies_a_dragged_selection_and_returns_to_the_prompt() {
    let (mut editor, clipboard) = editor_with_answer("alpha beta\ngamma delta");
    drag(&mut editor, "alpha", "delta");
    assert!(shows(&mut editor, "Copied 2 lines"));

    press(&mut editor, KeyCode::Enter);

    assert_eq!(clipboard.copies().len(), 2);
    assert!(editor.panel_manager.focused_text_input_active());
}

#[test]
fn clicks_and_keyboard_selections_do_not_copy_by_themselves() {
    let (mut editor, clipboard) = editor_with_answer("alpha beta");
    let start = cell_of(&mut editor, "alpha");

    mouse(&mut editor, MouseEventKind::Down(MouseButton::Left), start);
    mouse(&mut editor, MouseEventKind::Drag(MouseButton::Left), start);
    mouse(&mut editor, MouseEventKind::Up(MouseButton::Left), start);
    for selection in ['v', 'V'] {
        press(&mut editor, KeyCode::Char(selection));
        press(&mut editor, KeyCode::Char('e'));
        mouse(&mut editor, MouseEventKind::Up(MouseButton::Left), start);
    }

    assert!(clipboard.copies().is_empty());
    press(&mut editor, KeyCode::Char('y'));
    assert_eq!(clipboard.copies().len(), 1);
    assert!(shows(&mut editor, "Copied 1 line "));
}

#[test]
fn copy_on_select_can_be_turned_off() {
    let (mut editor, clipboard) = editor_with_answer("alpha beta");
    editor.config.clipboard.copy_on_select = false;

    drag(&mut editor, "alpha", "beta");
    assert!(clipboard.copies().is_empty());
    assert!(!shows(&mut editor, "Copied"));

    press(&mut editor, KeyCode::Char('y'));
    assert_eq!(clipboard.copies(), ["alpha b"]);
}

#[test]
fn copy_on_select_follows_sync_on_yank() {
    let (mut editor, clipboard) = editor_with_answer("alpha beta");
    editor.config.clipboard.sync_on_yank = false;

    drag(&mut editor, "alpha", "beta");

    assert!(clipboard.copies().is_empty());
    assert_eq!(editor.registers[&DEFAULT_REGISTER].text, "alpha b");
}

#[test]
fn copies_without_a_selection_name_what_was_copied() {
    let (mut editor, clipboard) = editor_with_answer("alpha");
    press(&mut editor, KeyCode::Char('y'));
    assert!(shows(&mut editor, "Copied answer"));
    press(&mut editor, KeyCode::Char('Y'));
    assert!(shows(&mut editor, "Copied conversation"));
    assert_eq!(clipboard.copies(), ["alpha", "question\n\nalpha"]);

    let (mut editor, clipboard) = editor_with_answer("");
    press(&mut editor, KeyCode::Char('y'));
    assert!(shows(&mut editor, "No answer to copy"));
    assert!(clipboard.copies().is_empty());
}

#[tokio::test]
async fn turn_actions_confirm_in_the_panel() {
    let (mut editor, clipboard) = editor_with_answer("alpha");
    let mut buffer = RenderBuffer::new(WIDTH, HEIGHT, &Style::default());
    let mut runtime = Runtime::new();
    let copy = |part| Action::CopyTextPanelTurn {
        panel_id: PANEL.into(),
        prompt_id: "block:0".into(),
        part,
    };
    for (action, expected) in [
        (
            copy(plugin::panel::TextPanelTurnPart::Prompt),
            "Copied prompt",
        ),
        (
            copy(plugin::panel::TextPanelTurnPart::Answer),
            "Copied answer",
        ),
        (
            Action::ReuseTextPanelPrompt {
                panel_id: PANEL.into(),
                prompt_id: "block:0".into(),
                expected_draft: None,
            },
            "Prompt loaded, nothing sent",
        ),
    ] {
        editor
            .execute(&action, &mut buffer, &mut runtime)
            .await
            .unwrap();
        assert!(shows(&mut editor, expected), "{expected}");
        assert_eq!(editor.last_error, None);
    }
    assert_eq!(clipboard.copies(), ["question", "alpha"]);

    editor.test_update_text_panel(PANEL, Vec::new());
    editor
        .execute(&Action::OpenTextPanelTurnActions, &mut buffer, &mut runtime)
        .await
        .unwrap();
    assert!(shows(&mut editor, "No prompt selected"));
}

#[test]
fn the_message_row_reports_a_copy_only_when_the_panel_is_out_of_sight() {
    let (mut editor, _) = editor_with_answer("alpha");
    editor.set_quiet_message(Some("an earlier message".into()));
    editor.copy_from_text_panel(PANEL, Content::charwise("alpha".into()), "answer");
    assert!(!shows(&mut editor, "an earlier message"));
    assert_eq!(editor.last_error, None);

    editor.panel_manager.set_panel_visible(PANEL, false);
    editor.copy_from_text_panel(PANEL, Content::charwise("alpha".into()), "answer");
    assert!(screen(&mut editor)[HEIGHT - 1].starts_with("Copied answer "));
}

#[test]
fn a_failed_copy_gives_the_reason_and_never_claims_success() {
    let (mut editor, _) = editor_with_answer("alpha beta");
    editor.test_set_clipboard(Box::new(FullClipboard));

    drag(&mut editor, "alpha", "beta");

    assert!(shows(&mut editor, "clipboard: copy exceeds"));
    assert!(!shows(&mut editor, "Copied"));
    assert_eq!(editor.registers[&DEFAULT_REGISTER].text, "alpha b");
}

#[tokio::test]
async fn a_reason_too_long_for_the_panel_is_complete_on_the_message_row() {
    let (mut editor, _) = editor_with_answer("alpha");
    editor.test_set_clipboard(Box::new(FullClipboard));
    let mut buffer = RenderBuffer::new(WIDTH, HEIGHT, &Style::default());
    let mut runtime = Runtime::new();

    // The whole event path, because running an action clears the message row.
    editor
        .process_editor_event(
            Event::Key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE)),
            &mut buffer,
            &mut runtime,
            EventRenderMode::Immediate,
        )
        .await
        .unwrap();

    let message_row = buffer.cells[(HEIGHT - 1) * WIDTH..HEIGHT * WIDTH]
        .iter()
        .map(|cell| cell.text.as_str())
        .collect::<String>();
    assert!(
        message_row.starts_with("clipboard: copy exceeds clipboard.max_bytes (3 bytes); text kept"),
        "{message_row:?}"
    );
}

#[tokio::test]
async fn an_expired_notice_repaints_an_idle_screen() {
    let (mut editor, _) = editor_with_answer("alpha");
    let mut buffer = RenderBuffer::new(WIDTH, HEIGHT, &Style::default());
    let mut runtime = Runtime::new();
    let painted = |buffer: &RenderBuffer| {
        buffer
            .cells
            .iter()
            .map(|cell| cell.text.as_str())
            .collect::<String>()
            .contains("Copied answer")
    };
    let now = Instant::now();
    // The later time keeps a slow machine from expiring the first notice.
    for (shown_at, expected) in [
        (now + Duration::from_secs(60), true),
        (now - Duration::from_secs(3), false),
    ] {
        editor.panel_manager.show_text_panel_notice(
            PANEL,
            TextPanelNotice::copied("answer"),
            (WIDTH, HEIGHT),
            shown_at,
        );
        editor.render(&mut buffer).unwrap();
        assert!(painted(&buffer));

        editor
            .service_background(&mut buffer, &mut runtime)
            .await
            .unwrap();
        assert_eq!(painted(&buffer), expected);
    }
}

#[tokio::test]
async fn a_key_ends_an_old_notice_and_still_does_its_job() {
    let (mut editor, _) = editor_with_answer("alpha");
    let mut buffer = RenderBuffer::new(WIDTH, HEIGHT, &Style::default());
    let mut runtime = Runtime::new();
    press(&mut editor, KeyCode::Char('i'));
    let now = Instant::now();
    for (shown_at, remains) in [
        (now + Duration::from_secs(60), true),
        (now - Duration::from_secs(2), false),
    ] {
        editor.panel_manager.show_text_panel_notice(
            PANEL,
            TextPanelNotice::copied("answer"),
            (WIDTH, HEIGHT),
            shown_at,
        );
        editor
            .process_editor_event(
                Event::Key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::NONE)),
                &mut buffer,
                &mut runtime,
                EventRenderMode::Immediate,
            )
            .await
            .unwrap();
        let ended = editor.panel_manager.poll_text_panel_notice(Instant::now());
        assert_ne!(ended, remains);
    }
    assert!(shows(&mut editor, "zz"));
}

#[tokio::test]
async fn a_detached_failure_replaces_the_confirmation_in_the_panel() {
    let (editor, _) = editor_with_answer("alpha beta");
    let mut core = DetachedEditorCore::new(editor).await.unwrap();
    core.mark_frame_presented(core.revision);
    let copy = || crate::session_ipc::InputEvent::Key {
        code: crate::session_ipc::KeyCode::Character('y'),
        modifiers: Vec::new(),
        key_kind: crate::session_ipc::KeyKind::Press,
    };
    let text = |core: &DetachedEditorCore| {
        core.snapshot(None)
            .lines
            .into_iter()
            .map(|line| line.text + "\n")
            .collect::<String>()
    };

    core.input(copy()).await.unwrap();
    assert_eq!(core.take_clipboard_write().as_deref(), Some("alpha beta"));
    assert!(text(&core).contains("Copied answer"));

    core.clipboard_result("clipboard: denied".into()).unwrap();
    assert!(text(&core).contains("─ clipboard: denied ─"));
    assert!(!text(&core).contains("Copied"));
    assert_eq!(core.editor.last_error, None);

    // This failure belongs to some other copy: the panel no longer claims one.
    core.clipboard_result("clipboard: later".into()).unwrap();
    assert_eq!(core.editor.last_error.as_deref(), Some("clipboard: later"));
    core.shutdown().await;
}

#[tokio::test]
async fn a_failed_document_yank_leaves_the_confirmation_of_a_panel_copy() {
    let (editor, _) = editor_with_answer("alpha beta");
    let mut core = DetachedEditorCore::new(editor).await.unwrap();
    core.mark_frame_presented(core.revision);
    core.editor
        .copy_focused_text_panel(Content::charwise("alpha".into()), "answer");
    assert_eq!(core.take_clipboard_write().as_deref(), Some("alpha"));

    core.editor
        .set_default_register(Content::charwise("document".into()));
    assert_eq!(core.take_clipboard_write().as_deref(), Some("document"));
    core.clipboard_result("clipboard: denied".into()).unwrap();

    assert_eq!(core.editor.last_error.as_deref(), Some("clipboard: denied"));
    assert!(shows(&mut core.editor, "Copied answer"));
    core.shutdown().await;
}
