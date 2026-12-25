use std::{collections::VecDeque, sync::mpsc};

use crossterm::event::KeyEvent;

use super::super::image_frame::image_hidden_by_overlays;
use super::*;
use crate::{
    buffer::Buffer,
    clipboard::{ClipboardImage, ClipboardProvider, ImageReader},
    config::MarkdownImagesMode,
    images::ImageOutput,
    plugin::{PanelConfig, PanelSide, TextPanelComposerConfig},
    theme::{Style, Theme},
};

struct PictureClipboard(Result<Option<ClipboardImage>, String>);

impl ClipboardProvider for PictureClipboard {
    fn get_text(&mut self) -> anyhow::Result<Option<String>> {
        Ok(None)
    }

    fn set_text(&mut self, _: &str) -> anyhow::Result<()> {
        Ok(())
    }

    fn image_reader(&self) -> Option<ImageReader> {
        let picture = self.0.clone().map_err(anyhow::Error::msg);
        Some(Box::new(|| picture))
    }
}

fn picture(width: u32, height: u32) -> ClipboardImage {
    ClipboardImage {
        width,
        height,
        rgba: vec![200; (width * height * 4) as usize],
    }
}

pub(in crate::editor) fn editor(mode: MarkdownImagesMode) -> Editor {
    let mut config: Config = toml::from_str(include_str!("../../../default_config.toml")).unwrap();
    config.lsp.servers.clear();
    config.clipboard.enabled = false;
    config.markdown_images = mode;
    let mut editor = Editor::with_size(
        Box::new(crate::lsp::LspManager::new(config.lsp.clone())),
        100,
        30,
        config,
        Theme::default(),
        vec![Buffer::new(None, String::new())],
    )
    .unwrap();
    editor.test_disable_terminal_output();
    editor.panel_manager.create_text_panel(
        PANEL.into(),
        PanelConfig {
            side: PanelSide::Right,
            width: 40,
            composer: Some(TextPanelComposerConfig {
                placeholder: "Ask".into(),
                rows: 3,
            }),
            ..PanelConfig::default()
        },
    );
    editor.panel_manager.focus_text_panel_composer(PANEL);
    editor
}

pub(in crate::editor) fn draft(editor: &Editor) -> String {
    editor.panel_manager.draft(PANEL).unwrap()
}

fn control_v() -> Event {
    Event::Key(KeyEvent::new(KeyCode::Char('v'), KeyModifiers::CONTROL))
}

/// Presses Ctrl-V and waits for the picture. Returns whether the key was taken.
fn paste(editor: &mut Editor, directory: &Path) -> bool {
    let taken = editor
        .paste_draft_image_into(&control_v(), directory)
        .is_some();
    editor.finish_picture_paste();
    taken
}

/// Draws until every picture has loaded, and returns the text of the panel.
pub(in crate::editor) fn render(editor: &mut Editor) -> String {
    let mut buffer = RenderBuffer::new(100, 30, &Style::default());
    editor.render(&mut buffer).unwrap();
    editor.images.borrow_mut().store.finish_loading();
    editor.render(&mut buffer).unwrap();
    buffer
        .cells
        .chunks(buffer.width)
        .map(|row| {
            row.iter()
                .map(|cell| cell.text.as_str())
                .collect::<String>()
                + "\n"
        })
        .collect()
}

pub(in crate::editor) fn sizes(editor: &Editor) -> Vec<(u16, u16)> {
    let images = editor.images.borrow();
    let images = images.frame.native_images();
    images.iter().map(|image| image.size).collect()
}

#[test]
fn control_v_attaches_the_picture_on_the_clipboard() {
    let dir = tempfile::tempdir().unwrap();
    let mut editor = editor(MarkdownImagesMode::Kitty);
    editor.clipboard = Box::new(PictureClipboard(Ok(Some(picture(40, 20)))));
    assert!(paste(&mut editor, dir.path()));
    assert_eq!(draft(&editor), "[Image #1] ");
    let images = editor.panel_manager.images().in_text(&draft(&editor));
    assert_eq!(images[0].file.parent(), Some(dir.path()));
    assert!(images[0].file.is_file());
}

#[test]
fn control_v_without_a_picture_stays_with_the_text_field() {
    let dir = tempfile::tempdir().unwrap();
    let mut editor = editor(MarkdownImagesMode::Kitty);
    // Without access to a clipboard, at once.
    assert!(!paste(&mut editor, dir.path()));
    editor.clipboard = Box::new(PictureClipboard(Ok(None)));
    assert!(paste(&mut editor, dir.path()));
    let mut events = VecDeque::from([Event::FocusGained]);
    editor.picture_paste.release_into(&mut events);
    assert_eq!(events, [control_v(), Event::FocusGained], "the key again");
    assert!(!paste(&mut editor, dir.path()));

    // In Normal mode the key selects a block, also with a picture at hand.
    editor.clipboard = Box::new(PictureClipboard(Ok(Some(picture(4, 2)))));
    let escape = Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    editor.panel_manager.handle_focused_text_input(&escape, 100);
    assert!(!paste(&mut editor, dir.path()));
    editor.panel_manager.focus_editor();
    assert!(!paste(&mut editor, dir.path()));
    assert_eq!(draft(&editor), "");
}

/// A clipboard whose picture takes as long as the test wants.
struct SlowClipboard(std::sync::Mutex<Option<mpsc::Receiver<ClipboardImage>>>);

impl ClipboardProvider for SlowClipboard {
    fn get_text(&mut self) -> anyhow::Result<Option<String>> {
        Ok(None)
    }

    fn set_text(&mut self, _: &str) -> anyhow::Result<()> {
        Ok(())
    }

    fn image_reader(&self) -> Option<ImageReader> {
        let picture = self.0.lock().unwrap().take()?;
        Some(Box::new(move || Ok(Some(picture.recv()?))))
    }
}

#[tokio::test]
async fn typed_text_waits_for_a_slow_picture_and_lands_behind_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut editor = editor(MarkdownImagesMode::Kitty);
    open_first_prompt(&mut editor, "see");
    let (sender, picture_to_come) = mpsc::channel();
    editor.clipboard = Box::new(SlowClipboard(Some(picture_to_come).into()));
    assert!(editor
        .paste_draft_image_into(&control_v(), dir.path())
        .is_some());

    let mut buffer = RenderBuffer::new(100, 30, &Style::default());
    let mut runtime = crate::plugin::Runtime::new();
    let mut events = VecDeque::new();
    let key = |character| Event::Key(KeyEvent::new(KeyCode::Char(character), KeyModifiers::NONE));
    let mode = crate::editor::EventRenderMode::Immediate;
    for character in ['o', 'k'] {
        editor
            .process_editor_event(key(character), &mut buffer, &mut runtime, mode)
            .await
            .unwrap();
    }
    assert!(!editor.poll_picture_paste());
    editor.picture_paste.release_into(&mut events);
    assert_eq!(first_prompt(&editor), "see");
    assert!(events.is_empty(), "still waiting");

    sender.send(picture(40, 20)).unwrap();
    editor.finish_picture_paste();
    events.push_back(key('!'));
    editor.picture_paste.release_into(&mut events);
    for event in events {
        editor
            .process_editor_event(event, &mut buffer, &mut runtime, mode)
            .await
            .unwrap();
    }
    assert_eq!(first_prompt(&editor), "see [Image #1] ok!");
}

#[tokio::test]
async fn an_embedded_editor_replays_what_was_typed_during_a_slow_paste() {
    let dir = tempfile::tempdir().unwrap();
    let mut editor = editor(MarkdownImagesMode::Kitty);
    editor.config.plugins.clear();
    let mut core = crate::editor::DetachedEditorCore::embedded(editor)
        .await
        .unwrap();
    // The window can tick before the next key, or not.
    for ticks in [true, false] {
        open_first_prompt(&mut core.editor, "see");
        let (sender, picture_to_come) = mpsc::channel();
        core.editor.clipboard = Box::new(SlowClipboard(Some(picture_to_come).into()));
        core.editor
            .paste_draft_image_into(&control_v(), dir.path())
            .unwrap();
        core.input(window_key('o')).await.unwrap();
        core.input(window_key('k')).await.unwrap();
        assert_eq!(first_prompt(&core.editor), "see");

        sender.send(picture(40, 20)).unwrap();
        core.editor.finish_picture_paste();
        if ticks {
            core.tick().await.unwrap();
            assert!(first_prompt(&core.editor).ends_with("] ok"));
        }
        core.input(window_key('!')).await.unwrap();
        let text = first_prompt(&core.editor);
        assert!(text.starts_with("see [Image #") && text.ends_with("] ok!"));
    }
}

fn window_key(character: char) -> crate::session_ipc::InputEvent {
    crate::session_ipc::InputEvent::Key {
        code: crate::session_ipc::KeyCode::Character(character),
        modifiers: Vec::new(),
        key_kind: crate::session_ipc::KeyKind::Press,
    }
}

#[test]
fn a_clipboard_that_fails_leaves_the_draft_alone() {
    let dir = tempfile::tempdir().unwrap();
    for clipboard in [
        Err("no access".to_string()),
        Ok(Some(ClipboardImage {
            rgba: vec![0; 3],
            ..picture(4, 2)
        })),
    ] {
        let mut editor = editor(MarkdownImagesMode::Kitty);
        editor.clipboard = Box::new(PictureClipboard(clipboard));
        assert!(paste(&mut editor, dir.path()));
        assert_eq!(draft(&editor), "");
    }
}

#[test]
fn a_pasted_image_path_attaches_the_file_and_other_text_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let file = agent_images::save_pasted(dir.path(), 4, 2, &[9; 32]).unwrap();
    let mut editor = editor(MarkdownImagesMode::Kitty);
    let paste = Event::Paste(format!("'{}'", file.display()));
    assert!(editor.paste_draft_image_into(&paste, dir.path()).is_some());
    assert_eq!(draft(&editor), "[Image #1] ");
    let text = Event::Paste("just text".into());
    assert!(editor.paste_draft_image_into(&text, dir.path()).is_none());
}

#[test]
fn the_pictures_follow_the_text_and_the_rest_is_counted() {
    let dir = tempfile::tempdir().unwrap();
    let mut editor = editor(MarkdownImagesMode::Kitty);
    for size in 1..=8 {
        let picture = picture(20 * size, 20);
        let file = agent_images::save_pasted(dir.path(), picture.width, 20, &picture.rgba).unwrap();
        editor.panel_manager.attach_image(PANEL, file);
    }
    let text = render(&mut editor);
    let shown = sizes(&editor);
    assert!((3..8).contains(&shown.len()), "{shown:?}");
    assert!(shown.iter().all(|(cols, rows)| *cols <= 6 && *rows <= 3));
    let area = editor
        .panel_manager
        .draft_image_area(PANEL, 100, 30)
        .unwrap();
    let row = text.lines().nth(area.y).unwrap();
    let rest = format!("+{}", 8 - shown.len());
    assert!(row.trim_end().ends_with(&rest), "{text}");

    // Without the references there are neither pictures nor rows for them.
    editor.panel_manager.clear_text_panel_composer(PANEL);
    render(&mut editor);
    assert!(sizes(&editor).is_empty());
    assert_eq!(editor.panel_manager.draft_image_area(PANEL, 100, 30), None);
}

#[test]
fn terminals_without_pictures_get_names_in_one_row() {
    let dir = tempfile::tempdir().unwrap();
    let pasted = agent_images::save_pasted(dir.path(), 4, 2, &[9; 32]).unwrap();
    let named = dir.path().join("shot.png");
    std::fs::copy(&pasted, &named).unwrap();
    let mut editor = editor(MarkdownImagesMode::Kitty);
    editor.set_image_output(ImageOutput::DetachedCells);
    editor.panel_manager.attach_image(PANEL, named.clone());
    editor.panel_manager.attach_image(PANEL, pasted);
    let text = render(&mut editor);
    assert!(text.contains("[1] shot.png 4x2 [2] pasted 4x2"), "{text}");
    let area = editor
        .panel_manager
        .draft_image_area(PANEL, 100, 30)
        .unwrap();
    assert_eq!(area.rows, 1);

    std::fs::remove_file(named).unwrap();
    assert!(render(&mut editor).contains("[1] shot.png not found"));
}

fn open_first_prompt(editor: &mut Editor, text: &str) {
    let view = crate::ui::SurfaceView::test_terminal(100, 30);
    editor.current_dialog = Some(Box::new(crate::ui::AgentComposer::new(
        &view,
        Some("Agent prompt".into()),
        1,
        text.into(),
        Vec::new(),
        "agent".into(),
    )));
}

fn first_prompt(editor: &Editor) -> String {
    let dialog = editor.current_dialog.as_ref().unwrap();
    dialog.agent_composer().unwrap().draft().text()
}

#[test]
fn the_first_prompt_takes_images_like_the_panel() {
    let dir = tempfile::tempdir().unwrap();
    let mut editor = editor(MarkdownImagesMode::Kitty);
    open_first_prompt(&mut editor, "see");
    editor.clipboard = Box::new(PictureClipboard(Ok(Some(picture(40, 20)))));
    assert!(paste(&mut editor, dir.path()));
    assert_eq!(first_prompt(&editor), "see [Image #1] ");
    assert_eq!(draft(&editor), "", "the panel behind it stays as it is");

    let without = {
        let dialog = editor.current_dialog.as_ref().unwrap();
        dialog.cursor_position().unwrap()
    };
    render(&mut editor);
    // The dialog covers images below it, but not its own.
    let shown = sizes(&editor);
    assert_eq!(shown.len(), 1);
    let dialog = editor.current_dialog.as_ref().unwrap();
    let area = dialog.agent_composer().unwrap().image_area().unwrap();
    let cursor = dialog.cursor_position().unwrap();
    assert_eq!(cursor, (without.0, without.1 + area.rows));
    assert_eq!(cursor.1, area.y + area.rows);

    let backspace = Event::Key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
    editor.handle_event(&backspace).unwrap();
    editor.handle_event(&backspace).unwrap();
    assert_eq!(first_prompt(&editor), "see ");
    render(&mut editor);
    assert!(sizes(&editor).is_empty());
}

#[test]
fn the_first_prompt_covers_the_pictures_of_the_panel() {
    let dir = tempfile::tempdir().unwrap();
    let file = agent_images::save_pasted(dir.path(), 40, 60, &[9; 9600]).unwrap();
    let mut editor = editor(MarkdownImagesMode::Kitty);
    editor.panel_manager.attach_image(PANEL, file);
    render(&mut editor);
    assert_eq!(sizes(&editor), [(4, 3)]);

    open_first_prompt(&mut editor, "");
    let mut buffer = RenderBuffer::new(100, 30, &Style::default());
    editor.render(&mut buffer).unwrap();
    assert_ne!(sizes(&editor), [(4, 3)]);
    for image in editor.images.borrow().frame.native_images() {
        let rect = crate::ui::ScreenRect {
            x: image.origin.0.into(),
            y: image.origin.1.into(),
            width: image.size.0.into(),
            height: image.size.1.into(),
        };
        assert!(!image_hidden_by_overlays(rect, &buffer.overlay_rects));
    }
}

#[tokio::test]
async fn the_agent_gets_the_files_that_the_message_names() {
    let mut editor = editor(MarkdownImagesMode::Off);
    let agent = crate::editor::test_agent::AgentTestHandle::install(&mut editor);
    editor.panel_manager.attach_image(PANEL, "/a.png".into());
    editor.panel_manager.attach_image(PANEL, "/b.png".into());
    let mut runtime = crate::plugin::Runtime::new();
    editor
        .dispatch_agent_prompt(
            &mut runtime,
            "session-1".into(),
            "only [Image #2]".into(),
            None,
        )
        .await
        .unwrap();
    let prompts = agent.prompts();
    assert_eq!(prompts[0].text, "only [Image #2]");
    assert_eq!(prompts[0].images, [PathBuf::from("/b.png")]);
}

#[test]
fn as_many_items_fit_as_leave_room_for_the_count() {
    assert_eq!(fitting(&[6, 6, 6], 20), 3);
    assert_eq!(fitting(&[6, 6, 6], 19), 2);
    assert_eq!(fitting(&[6, 6, 6], 15), 1, "+2 needs room as well");
    assert_eq!(fitting(&[6], 5), 0);
    assert_eq!(fitting(&[], 0), 0);
}
