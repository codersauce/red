use std::path::Path;

use super::super::agent_draft_images::tests::{editor, render, sizes};
use super::*;
use crate::{
    agent_images,
    config::MarkdownImagesMode,
    plugin::{TextPanelBlock, TextPanelBlockFormat, TextPanelBlockKind},
    ui::ScreenRect,
};

fn block(kind: TextPanelBlockKind, text: String) -> TextPanelBlock {
    let format = match kind {
        TextPanelBlockKind::Agent => TextPanelBlockFormat::Markdown,
        _ => TextPanelBlockFormat::Plain,
    };
    TextPanelBlock {
        id: format!("{kind:?}"),
        kind,
        format,
        text,
    }
}

fn show(editor: &mut Editor, blocks: Vec<TextPanelBlock>) {
    editor
        .panel_manager
        .update_text_panel(AGENT_PANEL, blocks, 28, 100);
}

/// Backslashes would mean something else in Markdown.
fn link(words: &str, file: &Path) -> String {
    let file = file.display().to_string().replace('\\', "/");
    format!("![{words}](<{file}>)")
}

/// Pictures with their places, from top to bottom.
fn places(editor: &Editor) -> Vec<ScreenRect> {
    let images = editor.images.borrow();
    let images = images.frame.native_images();
    let mut places: Vec<_> = images
        .iter()
        .map(|image| ScreenRect {
            x: image.origin.0.into(),
            y: image.origin.1.into(),
            width: image.size.0.into(),
            height: image.size.1.into(),
        })
        .collect();
    places.sort_by_key(|place| (place.y, place.x));
    places
}

#[test]
fn a_conversation_shows_sent_pictures_and_those_a_reply_names() {
    let dir = tempfile::tempdir().unwrap();
    let sent = agent_images::save_pasted(dir.path(), 100, 60, &[9; 24000]).unwrap();
    let made = dir.path().join("made it.png");
    std::fs::copy(&sent, &made).unwrap();
    let mut editor = editor(MarkdownImagesMode::Kitty);
    editor
        .agent_manager
        .set_root(Some(dir.path().to_path_buf()));
    editor.panel_manager.images_mut().attach(sent);
    show(
        &mut editor,
        vec![
            block(TextPanelBlockKind::User, "look at [Image #1]".into()),
            block(
                TextPanelBlockKind::Agent,
                "I made ![the copy](made%20it.png) for you".into(),
            ),
        ],
    );
    let text = render(&mut editor);
    // 100 x 60 pixels are 10 x 3 cells.
    assert_eq!(sizes(&editor), [(10, 3), (10, 3)]);
    let rows: Vec<_> = text.lines().collect();
    for (place, words) in places(&editor)
        .iter()
        .zip(["look at [Image #1]", "I made the copy for you"])
    {
        assert!(rows[place.y - 1].contains(words), "{text}");
    }
}

#[test]
fn scrolling_clips_a_picture_at_the_edge_of_the_panel() {
    let dir = tempfile::tempdir().unwrap();
    let file = agent_images::save_pasted(dir.path(), 100, 200, &[9; 80000]).unwrap();
    let mut editor = editor(MarkdownImagesMode::Kitty);
    let reply = format!("{}\n\n{}", link("tall", &file), "line\n\n".repeat(40));
    show(&mut editor, vec![block(TextPanelBlockKind::Agent, reply)]);
    let mut heights = Vec::new();
    for top in 0..14 {
        editor.panel_manager.scroll_text_panel_to(AGENT_PANEL, top);
        render(&mut editor);
        heights.push(places(&editor).first().map_or(0, |place| place.height));
    }
    assert_eq!(heights, [10, 10, 9, 8, 7, 6, 5, 4, 3, 2, 1, 0, 0, 0]);
}

#[test]
fn a_restart_keeps_the_place_below_a_picture() {
    let dir = tempfile::tempdir().unwrap();
    let file = agent_images::save_pasted(dir.path(), 100, 200, &[9; 80000]).unwrap();
    let words: String = (0..60).map(|line| format!("line {line}\n\n")).collect();
    let reply = format!("{}\n\n{words}", link("tall", &file));
    let blocks = || vec![block(TextPanelBlockKind::Agent, reply.clone())];
    let mut before = editor(MarkdownImagesMode::Kitty);
    show(&mut before, blocks());
    render(&mut before);
    before.panel_manager.scroll_text_panel_to(AGENT_PANEL, 30);
    // The rows above the button that jumps to the end.
    let rows = |editor: &mut Editor| -> Vec<_> {
        let text = render(editor);
        text.lines().take(20).map(str::to_string).collect()
    };
    let seen = rows(&mut before);
    assert!(seen[0].contains("line 9"), "{seen:#?}");

    let mut after = editor(MarkdownImagesMode::Kitty);
    after
        .panel_manager
        .stage_restore(before.panel_manager.snapshot(100));
    after.panel_manager.apply_pending_shell_restore(AGENT_PANEL);
    show(&mut after, blocks());
    after.restore_text_panel_content(AGENT_PANEL);
    assert_eq!(rows(&mut after), seen);
}

#[test]
fn a_restored_conversation_shows_its_pictures_again() {
    use crate::agent_backend::types::RestoredTurn;

    let dir = tempfile::tempdir().unwrap();
    let file = agent_images::save_pasted(dir.path(), 100, 60, &[9; 24000]).unwrap();
    let mut editor = editor(MarkdownImagesMode::Kitty);
    let user = |text: Option<&str>| RestoredItem::User {
        id: None,
        text: text.map(str::to_string),
        images: vec![file.clone()],
    };
    let mut history = RestoredHistory {
        truncated: false,
        turns: vec![RestoredTurn {
            id: None,
            items: vec![user(Some("see [Image #3]")), user(None)],
        }],
    };
    editor.adopt_images(&mut history);
    let texts: Vec<_> = history.turns[0]
        .items
        .iter()
        .map(|item| match item {
            RestoredItem::User { text, .. } => text.clone().unwrap(),
            _ => unreachable!(),
        })
        .collect();
    assert_eq!(texts, ["see [Image #3]", "[Image #3]"]);
    show(
        &mut editor,
        vec![block(TextPanelBlockKind::User, texts[0].clone())],
    );
    render(&mut editor);
    assert_eq!(sizes(&editor), [(10, 3)]);
}

#[test]
fn what_floats_above_a_picture_stays_readable() {
    let dir = tempfile::tempdir().unwrap();
    let file = agent_images::save_pasted(dir.path(), 100, 60, &[9; 24000]).unwrap();
    let mut editor = editor(MarkdownImagesMode::Kitty);
    let reply = link("shot", &file);
    show(&mut editor, vec![block(TextPanelBlockKind::Agent, reply)]);
    render(&mut editor);
    let whole = places(&editor);
    assert_eq!(whole.len(), 1);
    let at = whole[0];

    let note = ScreenRect {
        x: at.x + 2,
        y: at.y + 1,
        width: 4,
        height: 1,
    };
    editor
        .render_commands
        .push_back(super::super::RenderCommand::BufferText {
            x: note.x,
            y: note.y,
            text: "note".into(),
            style: crate::theme::Style::default(),
        });
    // A plugin's text lasts for one frame.
    let mut buffer = RenderBuffer::new(100, 30, &crate::theme::Style::default());
    editor.render(&mut buffer).unwrap();
    assert_eq!(buffer.cells[note.y * 100 + note.x].text.as_str(), "n");
    let pieces = places(&editor);
    let area: usize = pieces.iter().map(|it| it.width * it.height).sum();
    assert_eq!(area, at.width * at.height - 4);
    assert!(!pieces.iter().any(|it| it.contains(note.x, note.y)));

    render(&mut editor);
    assert_eq!(places(&editor), whole, "it is back once the note is gone");
}

#[test]
fn a_pinned_question_is_not_covered() {
    let dir = tempfile::tempdir().unwrap();
    let file = agent_images::save_pasted(dir.path(), 100, 200, &[9; 80000]).unwrap();
    let mut editor = editor(MarkdownImagesMode::Kitty);
    let reply = format!("{}\n\n{}", link("tall", &file), "line\n\n".repeat(40));
    show(
        &mut editor,
        vec![
            block(TextPanelBlockKind::User, "my question".into()),
            block(TextPanelBlockKind::Agent, reply),
        ],
    );
    let mut pinned = 0;
    for top in 3..16 {
        editor.panel_manager.scroll_text_panel_to(AGENT_PANEL, top);
        let text = render(&mut editor);
        let question = text.lines().position(|row| row.contains("my question"));
        if let (Some(row), Some(picture)) = (question, places(&editor).first()) {
            assert!(picture.y > row, "scrolled to {top}: {text}");
            pinned += usize::from(picture.y == row + 1);
        }
    }
    assert!(pinned > 3, "the picture reached the question");
}

#[test]
fn a_terminal_without_pictures_shows_the_words() {
    let dir = tempfile::tempdir().unwrap();
    let file = agent_images::save_pasted(dir.path(), 100, 60, &[9; 24000]).unwrap();
    let mut editor = editor(MarkdownImagesMode::Off);
    editor.panel_manager.images_mut().attach(file.clone());
    let reply = format!("before {}\n\nafter", link("the copy", &file));
    show(
        &mut editor,
        vec![
            block(TextPanelBlockKind::User, "[Image #1]".into()),
            block(TextPanelBlockKind::Agent, reply),
        ],
    );
    let text = render(&mut editor);
    assert!(sizes(&editor).is_empty());
    let rows: Vec<_> = text.lines().collect();
    let row = |words| rows.iter().position(|row| row.contains(words)).unwrap();
    assert_eq!(row("after"), row("before the copy") + 2, "no blank rows");
}

#[test]
fn the_question_before_a_command_covers_the_pictures_below_it() {
    use crate::ui::{Confirmation, ConfirmationChoice};

    let dir = tempfile::tempdir().unwrap();
    let file = agent_images::save_pasted(dir.path(), 320, 400, &[9; 512_000]).unwrap();
    let mut editor = editor(MarkdownImagesMode::Kitty);
    let reply = link("tall", &file);
    show(&mut editor, vec![block(TextPanelBlockKind::Agent, reply)]);
    render(&mut editor);
    let whole = places(&editor);
    let area = |places: &[ScreenRect]| places.iter().map(|it| it.width * it.height).sum::<usize>();

    let message = "Run this command?\n\n$ cargo test --workspace --all-features\n\nIn the project";
    let choices = ["Decline", "Allow once"]
        .map(|label| ConfirmationChoice::new(label, None, crate::editor::Action::Refresh));
    let dialog = Confirmation::new_choices(&editor, "Agent", message, choices.into(), 0, 0);
    editor.current_dialog = Some(Box::new(dialog));
    let text = render(&mut editor);
    let rows: Vec<Vec<char>> = text.lines().map(|row| row.chars().collect()).collect();
    assert!(
        text.contains("Allow once") && text.contains("--all-features"),
        "{text}"
    );
    let pieces = places(&editor);
    assert!(
        area(&pieces) < area(&whole),
        "the dialog lies on the picture:\n{text}"
    );
    for piece in &pieces {
        for row in &rows[piece.y..piece.y + piece.height] {
            let below = &row[piece.x..piece.x + piece.width];
            assert!(below.iter().all(|cell| *cell == ' '), "{piece:?}\n{text}");
        }
    }

    editor.current_dialog = None;
    render(&mut editor);
    assert_eq!(places(&editor), whole);
}
