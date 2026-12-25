//! A compact, multiline prompt composer for agent requests.

use crate::ui::SurfaceSource;
use crossterm::event::Event;
use serde_json::json;

use crate::{
    action::{Action, KeyAction},
    editing::Mode,
    plugin_contract::dialogs::{ComposerCallback, ComposerHandle},
    text_layout::{LayoutOptions, TextLayout},
    theme::Theme,
    ui::RenderBuffer,
    unicode_utils::truncate_display_width,
};

use super::{
    dialog::{Dialog, SurfaceRole},
    draft_images::{DraftImageArea, PASTE_IMAGE},
    normalize_prompt_newlines, ActionBar, ActionMode, ActionPriority, Component, PromptBuffer,
    PromptInput, PromptKeyPolicy, UiAction, PROMPT_MAX_BYTES,
};

/// What a newcomer most needs to know, shown while the prompt is empty.
const EMPTY_TIPS: [&str; 3] = [
    "It sees the file you are in and edits through Red",
    "Ctrl+C stops a turn; new messages queue behind it",
    "One u undoes an agent edit · :AgentHistory lists them",
];
const MAX_PROMPT_BYTES: usize = PROMPT_MAX_BYTES;
/// Rows of text that stay visible next to images.
const MIN_TEXT_ROWS: usize = 2;
const EMPTY_STATUS: &str = "Prompt is empty";
const OVERSIZED_STATUS: &str = "Prompt exceeds 128 KiB";

#[derive(Debug)]
pub(crate) struct WrappedText {
    pub(crate) rows: Vec<String>,
}

/// A cursor-aware, multiline composer that submits its complete contents atomically.
pub struct AgentComposer {
    target: ComposerTarget,
    dialog: Dialog,
    prompt: PromptBuffer,
    validation_status: Option<&'static str>,
    /// Rows above the draft for the images in it.
    image_rows: usize,
    viewport_width: usize,
    viewport_height: usize,
    theme: Theme,
}

#[derive(Debug)]
enum ComposerTarget {
    Legacy { owner: String, id: i32 },
    Callback(ComposerHandle),
}

impl AgentComposer {
    /// Creates a right-aligned composer with the cursor at the end of `query`.
    pub fn new(
        host: &(impl SurfaceSource + ?Sized),
        title: Option<String>,
        id: i32,
        query: String,
        history: Vec<String>,
        owner: String,
    ) -> Self {
        Self::with_target(
            host,
            title,
            query,
            history,
            ComposerTarget::Legacy { owner, id },
        )
    }

    /// Creates a composer whose result is delivered through a scoped callback.
    pub fn new_callback(
        host: &(impl SurfaceSource + ?Sized),
        title: Option<String>,
        query: String,
        history: Vec<String>,
        handle: ComposerHandle,
    ) -> Self {
        Self::with_target(
            host,
            title,
            query,
            history,
            ComposerTarget::Callback(handle),
        )
    }

    fn with_target(
        host: &(impl SurfaceSource + ?Sized),
        title: Option<String>,
        query: String,
        history: Vec<String>,
        target: ComposerTarget,
    ) -> Self {
        let view = host.surface_view();

        let theme = view.theme.clone();
        let viewport_width = view.width;
        let viewport_height = view.height;
        let (x, y, width, height) = Self::geometry(viewport_width, viewport_height);
        let initial_too_large = query.len() > MAX_PROMPT_BYTES;
        let query = if initial_too_large {
            String::new()
        } else {
            normalize_prompt_newlines(&query)
        };
        let history_len = history.len();
        let history = history
            .into_iter()
            .filter(|entry| entry.len() <= MAX_PROMPT_BYTES)
            .collect::<Vec<_>>();
        let prompt = PromptBuffer::with_history(&query, history)
            .with_key_policy(PromptKeyPolicy::EnterSends);
        let history_too_large = prompt.history().len() != history_len;

        Self {
            target,
            dialog: Dialog::new(title, x, y, width, height, SurfaceRole::Popup),
            prompt,
            validation_status: (initial_too_large || history_too_large).then_some(OVERSIZED_STATUS),
            image_rows: 0,
            viewport_width,
            viewport_height,
            theme,
        }
    }

    pub(crate) fn draft(&self) -> &PromptBuffer {
        &self.prompt
    }

    /// Changes the draft from outside. `edit` returns whether it did.
    pub(crate) fn edit_draft(&mut self, edit: impl FnOnce(&mut PromptBuffer) -> bool) -> bool {
        let changed = edit(&mut self.prompt);
        if changed {
            self.validation_status = None;
        }
        changed
    }

    /// Reserves rows above the draft. Takes effect with the next frame.
    pub(crate) fn set_image_rows(&mut self, rows: usize) {
        self.image_rows = rows;
    }

    /// Where the images go, if there is room for them.
    pub(crate) fn image_area(&self) -> Option<DraftImageArea> {
        let rows = self.visible_image_rows();
        (rows > 0).then_some(DraftImageArea {
            x: self.dialog.x + 1,
            y: self.dialog.y + 1,
            width: self.dialog.width,
            rows,
        })
    }

    /// The draft comes first when the prompt is short.
    fn visible_image_rows(&self) -> usize {
        if self.image_rows + MIN_TEXT_ROWS <= self.body_height() {
            self.image_rows
        } else {
            0
        }
    }

    fn text_height(&self) -> usize {
        self.body_height() - self.visible_image_rows()
    }

    fn cancel_action(&self) -> KeyAction {
        match &self.target {
            ComposerTarget::Legacy { owner, id } => KeyAction::Multiple(vec![
                Action::CloseDialog,
                Action::NotifyPlugin(
                    owner.clone(),
                    format!("composer:cancelled:{id}"),
                    json!(null),
                ),
            ]),
            ComposerTarget::Callback(handle) => KeyAction::Multiple(vec![
                Action::NotifyComposer(*handle, Box::new(ComposerCallback::Cancelled)),
                Action::CloseDialog,
            ]),
        }
    }

    fn submit_action(&self) -> KeyAction {
        match &self.target {
            ComposerTarget::Legacy { owner, id } => KeyAction::Multiple(vec![
                Action::CloseDialog,
                Action::NotifyPlugin(
                    owner.clone(),
                    format!("composer:submitted:{id}"),
                    json!(self.prompt.text()),
                ),
            ]),
            ComposerTarget::Callback(handle) => KeyAction::Multiple(vec![
                Action::NotifyComposer(
                    *handle,
                    Box::new(ComposerCallback::Submitted(self.prompt.text())),
                ),
                Action::CloseDialog,
            ]),
        }
    }

    fn geometry(viewport_width: usize, viewport_height: usize) -> (usize, usize, usize, usize) {
        let outer_width = (viewport_width * 60 / 100)
            .clamp(36, 80)
            .min(viewport_width);
        let outer_height = (viewport_height * 65 / 100)
            .clamp(8, 18)
            .min(viewport_height);
        let x = viewport_width.saturating_sub(outer_width);
        let y = viewport_height.saturating_sub(outer_height) / 2;
        (
            x,
            y,
            outer_width.saturating_sub(2),
            outer_height.saturating_sub(2),
        )
    }

    fn body_height(&self) -> usize {
        if self.dialog.height > 1 {
            self.dialog.height - 1
        } else {
            self.dialog.height
        }
    }

    fn wrapped_text(&self) -> TextLayout {
        self.prompt.layout(LayoutOptions::word(self.dialog.width))
    }

    fn redraw() -> Option<KeyAction> {
        Some(KeyAction::Single(Action::Refresh))
    }
}

impl Component for AgentComposer {
    fn shortcut_context(&self) -> &str {
        self.dialog.title().unwrap_or("Agent composer")
    }
    fn surface_actions(&self) -> Vec<UiAction> {
        let normal = self.prompt.mode() == Mode::Normal;
        let mut actions = vec![
            UiAction::new("send", "Enter", "send")
                .with_compact_key("↵")
                .with_priority(if self.validation_status.is_some() {
                    ActionPriority::Secondary
                } else {
                    ActionPriority::Essential
                }),
            UiAction::new("cancel", "Esc", if normal { "cancel" } else { "normal" })
                .with_priority(ActionPriority::Essential),
        ];
        if self.validation_status.is_none() {
            if !normal {
                actions.push(UiAction::new("newline", "Ctrl+J", "new line"));
                actions.push(
                    UiAction::new(PASTE_IMAGE, "Ctrl+V", "paste image")
                        .with_description("Attach the picture on the clipboard")
                        .with_priority(ActionPriority::Secondary),
                );
            }
            actions.push(
                UiAction::new("history", "Ctrl+P/N", "history")
                    .with_compact_key("^P/N")
                    .with_priority(ActionPriority::Secondary),
            );
        }
        actions.extend(super::prompt_reference_actions(self.prompt.mode()));
        actions
    }

    fn composer_handle(&self) -> Option<ComposerHandle> {
        match &self.target {
            ComposerTarget::Legacy { .. } => None,
            ComposerTarget::Callback(handle) => Some(*handle),
        }
    }

    fn agent_composer(&self) -> Option<&AgentComposer> {
        Some(self)
    }

    fn agent_composer_mut(&mut self) -> Option<&mut AgentComposer> {
        Some(self)
    }

    fn draw(&self, buffer: &mut RenderBuffer) -> anyhow::Result<()> {
        self.dialog.draw(buffer, &self.theme);
        let body_height = self.body_height();
        let content_x = self.dialog.x + 1;
        let content_y = self.dialog.y + 1;
        if self.dialog.width == 0 || body_height == 0 {
            return Ok(());
        }

        if self.prompt.text().is_empty() {
            let placeholder =
                truncate_display_width("What should the agent do?", self.dialog.width);
            buffer.set_text(
                content_x,
                content_y,
                &placeholder,
                &self.theme.ui_style.muted,
            );
            // A first-time welcome in the empty space, kept clear of the
            // placeholder and the action bar; tips that do not fit are left out.
            let rows = empty_tip_rows(self.dialog.width, body_height.saturating_sub(3));
            let tips_y = content_y + body_height.saturating_sub(rows.len() + 1);
            for (offset, row) in rows.iter().enumerate() {
                buffer.set_text(content_x, tips_y + offset, row, &self.theme.ui_style.muted);
            }
        } else {
            let wrapped = self.wrapped_text();
            let cursor_row = wrapped
                .position(self.prompt.cursor())
                .map_or(0, |position| position.row);
            let text_height = self.text_height();
            let text_y = content_y + self.visible_image_rows();
            let scroll = cursor_row.saturating_sub(text_height - 1);
            for (offset, row) in wrapped
                .rows()
                .iter()
                .skip(scroll)
                .take(text_height)
                .enumerate()
            {
                buffer.set_text(
                    content_x,
                    text_y + offset,
                    &row.text,
                    &self.theme.ui_style.popup,
                );
            }
        }

        if self.dialog.height > body_height {
            let status_y = content_y + body_height;
            let prompt_mode = self.prompt.mode();
            let actions = self.surface_actions();
            ActionBar::new(&actions)
                .with_mode(match prompt_mode {
                    Mode::Normal => ActionMode::Normal,
                    Mode::Visual | Mode::VisualLine | Mode::VisualBlock => ActionMode::Visual,
                    Mode::Search => ActionMode::Read,
                    Mode::Insert | Mode::Command => ActionMode::Insert,
                })
                .with_status(self.validation_status)
                .render(
                    buffer,
                    content_x,
                    status_y,
                    self.dialog.width,
                    &self.theme,
                    &self.theme.ui_style.popup,
                );
        }
        Ok(())
    }

    fn handle_event(&mut self, event: &Event) -> Option<KeyAction> {
        let previous_bytes = self.prompt.text().len();
        let inserted_bytes = match event {
            Event::Paste(text) => normalize_prompt_newlines(text).len(),
            Event::Key(key) => match key.code {
                crossterm::event::KeyCode::Char(character)
                    if !key.modifiers.intersects(
                        crossterm::event::KeyModifiers::CONTROL
                            | crossterm::event::KeyModifiers::ALT,
                    ) =>
                {
                    character.len_utf8()
                }
                _ => 0,
            },
            _ => 0,
        };

        match self
            .prompt
            .handle_event_with_layout_options(event, LayoutOptions::word(self.dialog.width))
        {
            PromptInput::Changed => {
                self.validation_status = None;
                Self::redraw()
            }
            PromptInput::Submit => {
                let text = self.prompt.text();
                if text.len() > MAX_PROMPT_BYTES {
                    self.validation_status = Some(OVERSIZED_STATUS);
                    Self::redraw()
                } else if text.trim().is_empty() {
                    self.validation_status = Some(EMPTY_STATUS);
                    Self::redraw()
                } else {
                    Some(self.submit_action())
                }
            }
            PromptInput::Cancel => Some(self.cancel_action()),
            PromptInput::Unhandled if inserted_bytes > MAX_PROMPT_BYTES - previous_bytes => {
                self.validation_status = Some(OVERSIZED_STATUS);
                Self::redraw()
            }
            PromptInput::Unhandled => None,
        }
    }

    fn resize(&mut self, viewport_width: usize, viewport_height: usize) -> bool {
        let (x, y, width, height) = Self::geometry(viewport_width, viewport_height);
        self.dialog.x = x;
        self.dialog.y = y;
        self.dialog.width = width;
        self.dialog.height = height;
        self.viewport_width = viewport_width;
        self.viewport_height = viewport_height;
        true
    }

    fn set_theme(&mut self, theme: &Theme) {
        self.theme = theme.clone();
    }

    fn is_sensitive_input(&self) -> bool {
        true
    }

    fn cursor_position(&self) -> Option<(usize, usize)> {
        let wrapped = self.wrapped_text();
        let position = wrapped.position(self.prompt.cursor()).unwrap_or_default();
        let row = position.row;
        let column = position.column;
        let scroll = row.saturating_sub(self.text_height().saturating_sub(1));
        let x = self
            .dialog
            .x
            .saturating_add(1)
            .saturating_add(column)
            .min(self.viewport_width.saturating_sub(1));
        let y = self
            .dialog
            .y
            .saturating_add(1 + self.visible_image_rows())
            .saturating_add(row.saturating_sub(scroll))
            .min(self.viewport_height.saturating_sub(1));
        Some((x, y))
    }

    fn cursor_mode(&self) -> Option<Mode> {
        Some(self.prompt.mode())
    }
}

/// Legacy display-only wrapping. Editable surfaces use `TextLayout` directly so
/// cursor movement and hit-testing share the same source-backed projection.
/// Bulleted, word-wrapped welcome tips that fit in `max_rows`, in order.
fn empty_tip_rows(width: usize, max_rows: usize) -> Vec<String> {
    let mut rows = Vec::new();
    if width < 12 {
        return rows;
    }
    for tip in EMPTY_TIPS {
        let (lines, _) =
            TextLayout::new(tip, LayoutOptions::word(width.saturating_sub(2))).into_parts();
        if rows.len() + lines.len() > max_rows {
            break;
        }
        for (index, line) in lines.into_iter().enumerate() {
            let bullet = if index == 0 { "· " } else { "  " };
            rows.push(format!("{bullet}{}", line.text.trim_start()));
        }
    }
    rows
}

pub(crate) fn wrap_text(text: &str, width: usize) -> WrappedText {
    let (rows, _) = TextLayout::new(text, LayoutOptions::grapheme(width)).into_parts();
    WrappedText {
        rows: rows.into_iter().map(|row| row.text).collect(),
    }
}

#[cfg(test)]
mod tests {
    use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
    use serde_json::json;

    use super::*;
    use crate::theme::Style;
    use crate::ui::SurfaceView;

    fn key(code: KeyCode, modifiers: KeyModifiers) -> Event {
        Event::Key(KeyEvent::new(code, modifiers))
    }

    fn submit(composer: &mut AgentComposer) -> Option<KeyAction> {
        composer.handle_event(&key(KeyCode::Enter, KeyModifiers::CONTROL))
    }

    fn new_composer(
        view: &SurfaceView<'_>,
        title: Option<String>,
        id: i32,
        query: String,
        history: Vec<String>,
    ) -> AgentComposer {
        AgentComposer::new(view, title, id, query, history, "agent".to_string())
    }

    #[test]
    fn welcome_tips_wrap_between_words_and_drop_what_does_not_fit() {
        let wide = empty_tip_rows(70, 10);
        assert_eq!(wide.len(), 3);
        assert!(wide.iter().all(|row| row.starts_with("· ")));

        let narrow = empty_tip_rows(32, 10);
        assert!(narrow.len() > 3);
        assert!(narrow
            .iter()
            .all(|row| crate::unicode_utils::display_width(row) <= 32));
        assert!(narrow
            .iter()
            .any(|row| row.starts_with("  ") && !row.trim().is_empty()));
        // Whole tips are dropped, never cut in the middle.
        let cramped = empty_tip_rows(32, 3);
        assert!(cramped.len() <= 3);
        assert!(cramped.last().is_some_and(|row| !row.ends_with(' ')));
        assert!(empty_tip_rows(32, 0).is_empty());
    }

    #[test]
    fn word_backspace_preserves_the_composer_submission_contract() {
        let view = SurfaceView::test_terminal(60, 18);
        let handle = ComposerHandle::from_raw(42);
        for modifiers in [KeyModifiers::ALT, KeyModifiers::CONTROL] {
            let mut composer = AgentComposer::new_callback(
                &view,
                Some("Prompt".into()),
                "first second".into(),
                vec![],
                handle,
            );
            composer.handle_event(&key(KeyCode::Backspace, modifiers));
            assert_eq!(composer.prompt.text(), "first ");
            assert_eq!(
                submit(&mut composer),
                Some(KeyAction::Multiple(vec![
                    Action::NotifyComposer(
                        handle,
                        Box::new(ComposerCallback::Submitted("first ".into()))
                    ),
                    Action::CloseDialog,
                ]))
            );
        }
    }

    fn rendered_row(buffer: &RenderBuffer, y: usize) -> String {
        buffer.cells[y * buffer.width..(y + 1) * buffer.width]
            .iter()
            .map(|cell| cell.c)
            .collect()
    }

    #[test]
    fn overflowing_prompt_wraps_and_keeps_cursor_inside_the_dialog() {
        let view = SurfaceView::test_terminal(80, 24);
        let query = format!("prefix-{}-TAIL", "x".repeat(160));
        let composer = new_composer(&view, Some("Agent prompt".to_string()), 802, query, vec![]);
        let mut buffer = RenderBuffer::new(80, view.height, &Style::default());

        composer.draw(&mut buffer).unwrap();
        let rendered = (0..buffer.height)
            .map(|row| rendered_row(&buffer, row))
            .collect::<Vec<_>>()
            .join("\n");
        let (cursor_x, cursor_y) = composer.cursor_position().unwrap();

        assert!(rendered.contains("TAIL"));
        assert!(cursor_x < 80);
        assert!(cursor_y < view.height);
        assert!(cursor_x < composer.dialog.x + composer.dialog.width + 1);
    }

    #[test]
    fn word_wrapping_moves_and_renders_the_cursor_without_rewriting_the_draft() {
        let view = SurfaceView::test_terminal(40, 18);
        let original = "one two three";
        let mut composer = new_composer(&view, None, 17, original.to_string(), vec![]);
        composer.dialog.width = 7;
        composer.prompt.set_cursor(0);
        let revision = composer.prompt.buffer().revision();
        let mut buffer = RenderBuffer::new(40, view.height, &Style::default());
        composer.draw(&mut buffer).unwrap();
        assert!(rendered_row(&buffer, composer.dialog.y + 1).contains("one two"));
        assert!(rendered_row(&buffer, composer.dialog.y + 2).contains("three"));

        composer.handle_event(&key(KeyCode::Down, KeyModifiers::NONE));
        assert_eq!(composer.prompt.cursor(), 8);
        assert_eq!(
            composer.cursor_position(),
            Some((composer.dialog.x + 1, composer.dialog.y + 2))
        );
        composer.resize(30, 12);
        assert_eq!(composer.prompt.cursor(), 8);
        assert_eq!(composer.prompt.text(), original);
        assert_eq!(composer.prompt.buffer().revision(), revision);
        assert_eq!(
            submit(&mut composer),
            Some(KeyAction::Multiple(vec![
                Action::CloseDialog,
                Action::NotifyPlugin(
                    "agent".to_string(),
                    "composer:submitted:17".to_string(),
                    json!(original)
                ),
            ]))
        );

        // Confirmations and inline assist still use the legacy projection.
        assert_eq!(wrap_text(original, 7).rows, ["one two", " three"]);
    }

    #[test]
    fn paste_preserves_all_lines_normalizes_crlf_and_renders_tabs_as_spaces() {
        let view = SurfaceView::test_terminal(60, 18);
        let mut composer = new_composer(
            &view,
            Some("Agent prompt".to_string()),
            802,
            String::new(),
            vec![],
        );
        composer.handle_event(&Event::Paste(
            "first\tline\r\n  second\rthird\n".to_string(),
        ));

        assert_eq!(composer.prompt.text(), "first\tline\n  second\nthird\n");
        let wrapped = composer.wrapped_text();
        assert_eq!(wrapped.rows()[0].text, "first   line");
        assert_eq!(wrapped.rows()[1].text, "  second");
        assert_eq!(wrapped.rows()[2].text, "third");
        assert_eq!(
            submit(&mut composer),
            Some(KeyAction::Multiple(vec![
                Action::CloseDialog,
                Action::NotifyPlugin(
                    "agent".to_string(),
                    "composer:submitted:802".to_string(),
                    json!("first\tline\n  second\nthird\n")
                )
            ]))
        );
    }

    #[test]
    fn navigation_and_deletion_edit_at_the_cursor_without_inserting_modifiers() {
        let view = SurfaceView::test_terminal(60, 18);
        let mut composer = new_composer(&view, None, 7, "one two".to_string(), vec![]);

        composer.handle_event(&key(KeyCode::Left, KeyModifiers::NONE));
        composer.handle_event(&key(KeyCode::Left, KeyModifiers::NONE));
        composer.handle_event(&key(KeyCode::Char('X'), KeyModifiers::SHIFT));
        composer.handle_event(&key(KeyCode::Delete, KeyModifiers::NONE));
        composer.handle_event(&key(KeyCode::Char('q'), KeyModifiers::CONTROL));
        composer.handle_event(&key(KeyCode::Char('z'), KeyModifiers::ALT));
        assert_eq!(composer.prompt.text(), "one tXo");

        composer.handle_event(&key(KeyCode::Char('w'), KeyModifiers::CONTROL));
        assert_eq!(composer.prompt.text(), "one o");
        composer.handle_event(&key(KeyCode::Char('a'), KeyModifiers::CONTROL));
        composer.handle_event(&key(KeyCode::Delete, KeyModifiers::NONE));
        assert_eq!(composer.prompt.text(), "ne o");
        composer.handle_event(&key(KeyCode::Char('e'), KeyModifiers::CONTROL));
        composer.handle_event(&key(KeyCode::Backspace, KeyModifiers::NONE));
        assert_eq!(composer.prompt.text(), "ne ");
    }

    #[test]
    fn normal_mode_arrow_motions_keep_agent_composer_lines_intact() {
        let view = SurfaceView::test_terminal(60, 18);
        let cases = [
            (
                "Left at second line start",
                "one\ntwo",
                4,
                KeyCode::Left,
                4,
                "one\nwo",
            ),
            (
                "Right at first line end",
                "one\ntwo",
                2,
                KeyCode::Right,
                2,
                "on\ntwo",
            ),
        ];

        for (name, text, cursor, arrow, expected_cursor, expected_text) in cases {
            let mut composer = new_composer(&view, None, 7, text.to_string(), vec![]);
            composer.prompt.set_cursor(cursor);
            composer.prompt.set_mode(Mode::Normal);

            assert_eq!(
                composer.handle_event(&key(arrow, KeyModifiers::NONE)),
                Some(KeyAction::Single(Action::Refresh)),
                "{name}: move with arrow key"
            );
            assert_eq!(
                composer.prompt.cursor(),
                expected_cursor,
                "{name}: stay on line"
            );

            assert_eq!(
                composer.handle_event(&key(KeyCode::Char('x'), KeyModifiers::NONE)),
                Some(KeyAction::Single(Action::Refresh)),
                "{name}: delete selected grapheme"
            );
            assert_eq!(
                composer.prompt.text(),
                expected_text,
                "{name}: preserve lines"
            );
        }
    }

    #[test]
    fn combining_mark_insertion_keeps_agent_composer_cursor_after_merged_grapheme() {
        let view = SurfaceView::test_terminal(60, 18);
        let mut composer = new_composer(&view, None, 7, "aX".to_string(), vec![]);

        composer.handle_event(&key(KeyCode::Left, KeyModifiers::NONE));
        composer.handle_event(&key(KeyCode::Char('\u{301}'), KeyModifiers::NONE));

        assert_eq!(composer.prompt.text(), "a\u{301}X");
        assert_eq!(composer.prompt.cursor(), 1);

        composer.handle_event(&key(KeyCode::Char('Z'), KeyModifiers::NONE));

        assert_eq!(composer.prompt.text(), "a\u{301}ZX");
        assert_eq!(composer.prompt.cursor(), 2);
    }

    #[test]
    fn newline_shortcuts_and_vertical_motion_work_on_wrapped_lines() {
        let view = SurfaceView::test_terminal(40, 14);
        let mut composer = new_composer(&view, None, 1, "a".repeat(40), vec![]);
        let (_, original_row) = composer.cursor_position().unwrap();

        composer.handle_event(&key(KeyCode::Up, KeyModifiers::NONE));
        let (_, moved_row) = composer.cursor_position().unwrap();
        assert!(moved_row < original_row);
        composer.handle_event(&key(KeyCode::Down, KeyModifiers::NONE));
        composer.handle_event(&key(KeyCode::Char('j'), KeyModifiers::CONTROL));
        composer.handle_event(&key(KeyCode::Char('x'), KeyModifiers::NONE));
        composer.handle_event(&key(KeyCode::Enter, KeyModifiers::SHIFT));
        composer.handle_event(&key(KeyCode::Char('y'), KeyModifiers::NONE));

        assert!(composer.prompt.text().ends_with("\nx\ny"));
    }

    #[test]
    fn backspace_and_delete_remove_complete_unicode_graphemes() {
        let view = SurfaceView::test_terminal(60, 18);
        let mut composer = new_composer(&view, None, 9, "e\u{301}👨‍👩‍👧漢".to_string(), vec![]);

        composer.handle_event(&key(KeyCode::Backspace, KeyModifiers::NONE));
        assert_eq!(composer.prompt.text(), "e\u{301}👨‍👩‍👧");
        composer.handle_event(&key(KeyCode::Backspace, KeyModifiers::NONE));
        assert_eq!(composer.prompt.text(), "e\u{301}");
        composer.handle_event(&key(KeyCode::Home, KeyModifiers::NONE));
        composer.handle_event(&key(KeyCode::Delete, KeyModifiers::NONE));
        assert!(composer.prompt.text().is_empty());
    }

    #[test]
    fn history_navigation_preserves_the_original_draft() {
        let view = SurfaceView::test_terminal(60, 18);
        let mut composer = new_composer(
            &view,
            None,
            802,
            "current draft".to_string(),
            vec!["newer\r\nprompt".to_string(), "older".to_string()],
        );

        composer.handle_event(&key(KeyCode::Char('p'), KeyModifiers::CONTROL));
        assert_eq!(composer.prompt.text(), "newer\nprompt");
        composer.handle_event(&key(KeyCode::Char('p'), KeyModifiers::CONTROL));
        assert_eq!(composer.prompt.text(), "older");
        composer.handle_event(&key(KeyCode::Char('n'), KeyModifiers::CONTROL));
        assert_eq!(composer.prompt.text(), "newer\nprompt");
        composer.handle_event(&key(KeyCode::Char('n'), KeyModifiers::CONTROL));
        assert_eq!(composer.prompt.text(), "current draft");
        assert!(composer.is_sensitive_input());
        assert_eq!(composer.picker_id(), None);
    }

    #[test]
    fn empty_submit_stays_open_and_cancel_notifies_plugins() {
        let view = SurfaceView::test_terminal(60, 18);
        let mut composer = new_composer(&view, None, 802, " \n\t".to_string(), vec![]);

        assert_eq!(
            submit(&mut composer),
            Some(KeyAction::Single(Action::Refresh))
        );
        let mut buffer = RenderBuffer::new(60, view.height, &Style::default());
        composer.draw(&mut buffer).unwrap();
        let status_y = composer.dialog.y + 1 + composer.body_height();
        assert!(rendered_row(&buffer, status_y).contains(EMPTY_STATUS));
        assert_eq!(
            composer.handle_event(&key(KeyCode::Esc, KeyModifiers::NONE)),
            Some(KeyAction::Single(Action::Refresh))
        );
        assert_eq!(composer.prompt.mode(), Mode::Normal);
        assert_eq!(
            composer.handle_event(&key(KeyCode::Esc, KeyModifiers::NONE)),
            Some(KeyAction::Multiple(vec![
                Action::CloseDialog,
                Action::NotifyPlugin(
                    "agent".to_string(),
                    "composer:cancelled:802".to_string(),
                    json!(null)
                )
            ]))
        );
        assert_eq!(
            composer.handle_event(&key(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            Some(KeyAction::Multiple(vec![
                Action::CloseDialog,
                Action::NotifyPlugin(
                    "agent".to_string(),
                    "composer:cancelled:802".to_string(),
                    json!(null)
                )
            ]))
        );
    }

    #[test]
    fn callback_composer_delivers_terminal_results_before_closing() {
        let view = SurfaceView::test_terminal(60, 18);
        let handle = ComposerHandle::from_raw(42);
        let mut submitted = AgentComposer::new_callback(
            &view,
            Some("Prompt".to_string()),
            "exact text".to_string(),
            vec![],
            handle,
        );

        assert_eq!(submitted.composer_handle(), Some(handle));
        assert_eq!(
            submit(&mut submitted),
            Some(KeyAction::Multiple(vec![
                Action::NotifyComposer(
                    handle,
                    Box::new(ComposerCallback::Submitted("exact text".to_string()))
                ),
                Action::CloseDialog,
            ]))
        );

        let mut cancelled = AgentComposer::new_callback(
            &view,
            Some("Prompt".to_string()),
            String::new(),
            vec![],
            handle,
        );
        assert_eq!(
            cancelled.handle_event(&key(KeyCode::Esc, KeyModifiers::NONE)),
            Some(KeyAction::Single(Action::Refresh))
        );
        assert_eq!(
            cancelled.handle_event(&key(KeyCode::Esc, KeyModifiers::NONE)),
            Some(KeyAction::Multiple(vec![
                Action::NotifyComposer(handle, Box::new(ComposerCallback::Cancelled)),
                Action::CloseDialog,
            ]))
        );
    }

    #[test]
    fn modified_enter_edits_the_real_prompt_buffer_in_insert_mode() {
        let view = SurfaceView::test_terminal(60, 18);
        let mut composer = new_composer(&view, None, 802, "first".to_string(), vec![]);

        assert_eq!(
            composer.handle_event(&key(KeyCode::Enter, KeyModifiers::SHIFT)),
            Some(KeyAction::Single(Action::Refresh))
        );
        assert_eq!(composer.prompt.text(), "first\n");
        assert_eq!(composer.prompt.buffer().contents(), "first\n");
        assert!(composer.prompt.buffer().file.is_none());
        assert_eq!(composer.prompt.buffer().undo_history.node_count(), 1);
    }

    #[test]
    fn composer_action_hints_follow_prompt_mode() {
        let view = SurfaceView::test_terminal(160, 24);
        let mut composer = new_composer(&view, None, 802, "send this".to_string(), vec![]);
        let mut buffer = RenderBuffer::new(160, view.height, &Style::default());
        let status_y = composer.dialog.y + 1 + composer.body_height();

        composer.draw(&mut buffer).unwrap();
        let insert_status = rendered_row(&buffer, status_y);
        assert!(insert_status.contains("INSERT"), "{insert_status:?}");
        assert!(insert_status.contains("Enter send"), "{insert_status:?}");
        assert!(
            insert_status.contains("Ctrl+J new line"),
            "{insert_status:?}"
        );
        assert!(insert_status.contains("Esc normal"), "{insert_status:?}");

        assert_eq!(
            composer.handle_event(&key(KeyCode::Esc, KeyModifiers::NONE)),
            Some(KeyAction::Single(Action::Refresh))
        );
        composer.draw(&mut buffer).unwrap();
        let normal_status = rendered_row(&buffer, status_y);
        assert!(normal_status.contains("NORMAL"), "{normal_status:?}");
        assert!(normal_status.contains("Enter send"), "{normal_status:?}");
        assert!(normal_status.contains("Esc cancel"), "{normal_status:?}");
        assert!(!normal_status.contains("Ctrl+Enter"), "{normal_status:?}");
        assert!(!normal_status.contains("new line"), "{normal_status:?}");

        assert_eq!(
            composer.handle_event(&key(KeyCode::Enter, KeyModifiers::NONE)),
            Some(KeyAction::Multiple(vec![
                Action::CloseDialog,
                Action::NotifyPlugin(
                    "agent".to_string(),
                    "composer:submitted:802".to_string(),
                    json!("send this"),
                ),
            ]))
        );
    }

    #[test]
    fn enter_and_control_enter_submit_scoped_callbacks() {
        let view = SurfaceView::test_terminal(60, 18);
        let handle = ComposerHandle::from_raw(42);

        for event in [
            key(KeyCode::Enter, KeyModifiers::NONE),
            key(KeyCode::Enter, KeyModifiers::CONTROL),
        ] {
            let mut composer = AgentComposer::new_callback(
                &view,
                Some("Prompt".to_string()),
                "send this exactly".to_string(),
                vec![],
                handle,
            );

            assert_eq!(
                composer.handle_event(&event),
                Some(KeyAction::Multiple(vec![
                    Action::NotifyComposer(
                        handle,
                        Box::new(ComposerCallback::Submitted("send this exactly".to_string()))
                    ),
                    Action::CloseDialog,
                ]))
            );
        }
    }

    #[test]
    fn escape_enters_real_normal_mode_and_vim_undo_restores_word_deletion() {
        let view = SurfaceView::test_terminal(60, 18);
        let mut composer = new_composer(&view, None, 802, "first second".to_string(), vec![]);

        composer.handle_event(&key(KeyCode::Home, KeyModifiers::NONE));
        assert_eq!(
            composer.handle_event(&key(KeyCode::Esc, KeyModifiers::NONE)),
            Some(KeyAction::Single(Action::Refresh))
        );
        assert_eq!(composer.prompt.mode(), Mode::Normal);
        composer.handle_event(&key(KeyCode::Char('d'), KeyModifiers::NONE));
        composer.handle_event(&key(KeyCode::Char('w'), KeyModifiers::NONE));
        assert_eq!(composer.prompt.text(), "second");
        composer.handle_event(&key(KeyCode::Char('u'), KeyModifiers::NONE));
        assert_eq!(composer.prompt.text(), "first second");
        assert_eq!(
            composer.handle_event(&key(KeyCode::Char('i'), KeyModifiers::NONE)),
            Some(KeyAction::Single(Action::Refresh))
        );
        assert_eq!(composer.prompt.mode(), Mode::Insert);
    }

    #[test]
    fn control_s_neither_submits_nor_mutates_the_floating_prompt() {
        let view = SurfaceView::test_terminal(60, 18);
        let mut composer = new_composer(&view, None, 802, "keep editing".to_string(), vec![]);

        assert_eq!(
            composer.handle_event(&key(KeyCode::Char('s'), KeyModifiers::CONTROL)),
            None
        );
        assert_eq!(composer.prompt.text(), "keep editing");
        assert_eq!(composer.prompt.mode(), Mode::Insert);
    }

    #[test]
    fn resize_to_narrow_and_tiny_viewports_keeps_borders_and_cursor_in_bounds() {
        let view = SurfaceView::test_terminal(80, 24);
        let mut composer = new_composer(
            &view,
            Some("Agent prompt".to_string()),
            802,
            format!("{}漢", "x".repeat(120)),
            vec![],
        );

        for (width, height) in [(48, 14), (8, 4), (2, 2), (1, 1)] {
            composer.resize(width, height);
            let mut buffer = RenderBuffer::new(width, height, &Style::default());
            composer.draw(&mut buffer).unwrap();
            let (cursor_x, cursor_y) = composer.cursor_position().unwrap();
            assert!(cursor_x < width);
            assert!(cursor_y < height);
            if width >= 2 && height >= 2 {
                let left = composer.dialog.x;
                let right = composer.dialog.x + composer.dialog.width + 1;
                let top = composer.dialog.y;
                let bottom = composer.dialog.y + composer.dialog.height + 1;
                assert_eq!(buffer.cells[top * width + left].c, '╭');
                assert_eq!(buffer.cells[top * width + right].c, '╮');
                assert_eq!(buffer.cells[bottom * width + left].c, '╰');
                assert_eq!(buffer.cells[bottom * width + right].c, '╯');
            }
        }
    }

    #[test]
    fn compact_status_preserves_complete_submission_and_cancel_actions() {
        let view = SurfaceView::test_terminal(36, 14);
        let composer = new_composer(
            &view,
            Some("Agent prompt".to_string()),
            802,
            String::new(),
            vec![],
        );
        let mut buffer = RenderBuffer::new(36, view.height, &Style::default());

        composer.draw(&mut buffer).unwrap();
        let status_y = composer.dialog.y + 1 + composer.body_height();

        let status = rendered_row(&buffer, status_y);
        assert!(status.contains("send"), "{status:?}");
        assert!(status.contains("Esc"), "{status:?}");
    }

    #[test]
    fn compact_normal_mode_status_preserves_submission_and_cancel_actions() {
        let view = SurfaceView::test_terminal(36, 14);
        let mut composer = new_composer(
            &view,
            Some("Agent prompt".to_string()),
            802,
            "send this".to_string(),
            vec![],
        );
        let mut buffer = RenderBuffer::new(36, view.height, &Style::default());

        assert_eq!(
            composer.handle_event(&key(KeyCode::Esc, KeyModifiers::NONE)),
            Some(KeyAction::Single(Action::Refresh))
        );
        composer.draw(&mut buffer).unwrap();
        let status_y = composer.dialog.y + 1 + composer.body_height();
        let status = rendered_row(&buffer, status_y);

        assert!(status.contains("send"), "{status:?}");
        assert!(status.contains("Esc"), "{status:?}");
        assert!(!status.contains("new line"), "{status:?}");
        assert!(!status.contains("^↵"), "{status:?}");
    }

    #[test]
    fn control_shortcuts_accept_shift_and_alt_modifiers_without_leaking_text() {
        let view = SurfaceView::test_terminal(60, 18);
        let mut composer = new_composer(
            &view,
            None,
            802,
            "draft".to_string(),
            vec!["recent".to_string()],
        );

        composer.handle_event(&key(
            KeyCode::Char('P'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        ));
        assert_eq!(composer.prompt.text(), "recent");
        composer.handle_event(&key(
            KeyCode::Char('N'),
            KeyModifiers::CONTROL | KeyModifiers::ALT,
        ));
        assert_eq!(composer.prompt.text(), "draft");
        composer.handle_event(&key(
            KeyCode::Char('J'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        ));
        assert_eq!(composer.prompt.text(), "draft\n");
    }

    #[test]
    fn oversized_ascii_paste_and_insert_leave_the_existing_draft_unchanged() {
        let view = SurfaceView::test_terminal(60, 18);
        let mut composer = new_composer(&view, None, 802, "draft".to_string(), vec![]);
        let oversized = "x".repeat(MAX_PROMPT_BYTES);

        composer.handle_event(&Event::Paste(oversized));
        assert_eq!(composer.prompt.text(), "draft");
        assert_eq!(composer.validation_status, Some(OVERSIZED_STATUS));
        let mut buffer = RenderBuffer::new(60, view.height, &Style::default());
        composer.draw(&mut buffer).unwrap();
        let status_y = composer.dialog.y + 1 + composer.body_height();
        assert!(
            rendered_row(&buffer, status_y).contains(OVERSIZED_STATUS),
            "{}",
            rendered_row(&buffer, status_y)
        );

        assert!(composer.prompt.set_text(&"x".repeat(MAX_PROMPT_BYTES)));
        composer.handle_event(&key(KeyCode::Char('!'), KeyModifiers::NONE));
        assert_eq!(composer.prompt.text().len(), MAX_PROMPT_BYTES);
        assert_eq!(composer.validation_status, Some(OVERSIZED_STATUS));
    }

    #[test]
    fn maximum_escaping_heavy_prompt_fits_the_app_server_frame_and_submits_exactly() {
        let view = SurfaceView::test_terminal(60, 18);
        let accepted = "\u{0}".repeat(MAX_PROMPT_BYTES);
        let mut composer = new_composer(&view, None, 802, accepted.clone(), vec![]);
        let encoded = serde_json::to_vec(&accepted).unwrap();

        assert!(encoded.len() < 1024 * 1024);
        assert_eq!(composer.prompt.text(), accepted);
        assert_eq!(
            submit(&mut composer),
            Some(KeyAction::Multiple(vec![
                Action::CloseDialog,
                Action::NotifyPlugin(
                    "agent".to_string(),
                    "composer:submitted:802".to_string(),
                    json!(accepted)
                )
            ]))
        );
    }

    #[test]
    fn oversized_initial_and_history_entries_are_rejected_before_navigation_or_wrapping() {
        let view = SurfaceView::test_terminal(60, 18);
        let oversized = "x".repeat(MAX_PROMPT_BYTES + 1);
        let mut composer = new_composer(
            &view,
            Some("Agent prompt".to_string()),
            802,
            oversized.clone(),
            vec![oversized, "safe history".to_string()],
        );

        assert!(composer.prompt.text().is_empty());
        assert_eq!(composer.prompt.cursor(), 0);
        assert_eq!(composer.prompt.history(), ["safe history".to_string()]);
        assert_eq!(composer.validation_status, Some(OVERSIZED_STATUS));
        let wrapped = composer.wrapped_text();
        assert_eq!(wrapped.rows().len(), 1);
        assert!(wrapped.rows()[0].text.is_empty());
        composer.handle_event(&key(KeyCode::Char('p'), KeyModifiers::CONTROL));
        assert_eq!(composer.prompt.text(), "safe history");
        assert_eq!(composer.validation_status, None);
    }
}
