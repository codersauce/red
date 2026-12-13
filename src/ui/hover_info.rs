#[cfg(test)]
use crate::editor::Editor;
use crate::ui::AnchoredView;
use crossterm::event::{Event, KeyCode, KeyModifiers, MouseEventKind};
use std::sync::Arc;

use crate::{
    action::{Action, KeyAction},
    highlighter::{Highlighter, LanguageRegistry},
    theme::{SelectionForegroundPriority, Style, Theme},
    ui::{
        markdown::{
            render_diff_lines_with_highlighter, render_hover_markdown_lines_with_highlighter,
            wrap_plain_text, RenderedTextLine, RenderedTextSpan, TextPanelSpanStyle,
        },
        RenderBuffer,
    },
    unicode_utils::display_width,
};

use super::{
    dialog::{BorderStyle, Dialog, SurfaceRole},
    paint_rich_text,
    view::AnchoredViewport,
    ActionPriority, Component, OverlayLayout, UiAction,
};

const MAX_PROSE_HOVER_WIDTH: usize = 80;
const MAX_CODE_HOVER_WIDTH: usize = 120;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HoverInfoFormat {
    Markdown,
    Plaintext,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum HoverFocus {
    Preview,
    Loading(i64),
    Focused,
}

pub struct HoverInfo {
    focus: Option<HoverFocus>,
    label: String,
    close_action: Action,
    inline_navigation: Option<uuid::Uuid>,
    inline_card: Option<uuid::Uuid>,
    source_inline_comment: Option<uuid::Uuid>,
    shortcuts: Vec<(char, String, Action)>,
    source: String,
    diff: Option<HoverDiff>,
    format: HoverInfoFormat,
    actions: Vec<HoverAction>,
    line_actions: Vec<Option<usize>>,
    selected_action: Option<usize>,
    viewport: AnchoredViewport,
    scroll: usize,
    lines: Vec<RenderedTextLine>,
    theme: Theme,
    registry: Arc<LanguageRegistry>,
    dialog: Dialog,
}

struct HoverDiff {
    file: String,
    before: String,
    after: String,
    after_label: String,
}

#[derive(Clone)]
pub(crate) struct HoverAction {
    pub label: String,
    pub action: Action,
}

impl HoverInfo {
    pub(crate) fn for_view(
        anchored: AnchoredView<'_>,
        registry: Arc<LanguageRegistry>,
        source: String,
        format: HoverInfoFormat,
        actions: Vec<HoverAction>,
        focus: Option<HoverFocus>,
    ) -> Self {
        let theme = anchored.surface.theme.clone();
        let mut info = Self {
            focus,
            label: "Hover".to_string(),
            close_action: Action::CloseDialog,
            inline_navigation: None,
            inline_card: None,
            source_inline_comment: None,
            shortcuts: Vec::new(),
            source,
            diff: None,
            format,
            selected_action: (!actions.is_empty()).then_some(0),
            actions,
            line_actions: Vec::new(),
            viewport: anchored.into(),
            scroll: 0,
            lines: Vec::new(),
            dialog: Dialog::new(
                Some("Hover".into()),
                0,
                0,
                0,
                0,
                BorderStyle::Single,
                SurfaceRole::Dialog,
            ),
            theme,
            registry,
        };
        info.reflow();
        info
    }

    pub(crate) fn is_preview(&self) -> bool {
        self.focus == Some(HoverFocus::Preview)
    }

    pub(crate) fn needs_type_definition(&self) -> bool {
        self.is_preview()
            && !self
                .actions
                .iter()
                .any(|item| matches!(item.action, Action::OpenLocation(..)))
    }

    pub(crate) fn loading_types(&mut self, id: i64) {
        self.focus = Some(HoverFocus::Loading(id));
        self.reflow();
    }

    pub(crate) fn finish_types(&mut self, id: i64, targets: Vec<HoverAction>) -> bool {
        if self.focus != Some(HoverFocus::Loading(id)) {
            return false;
        }
        self.actions.extend(targets);
        if !self.actions.is_empty() {
            self.selected_action.get_or_insert(0);
        }
        self.focus();
        true
    }

    pub(crate) fn focus(&mut self) {
        self.focus = Some(HoverFocus::Focused);
        self.reflow();
    }

    pub(crate) fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = label.into();
        self.update_chrome();
        self
    }

    pub(crate) fn with_diff(
        mut self,
        file: &str,
        before: &str,
        after: &str,
        after_label: &str,
    ) -> Self {
        self.diff = Some(HoverDiff {
            file: file.into(),
            before: before.into(),
            after: after.into(),
            after_label: after_label.into(),
        });
        self.reflow();
        self
    }

    pub(crate) fn with_close_action(mut self, action: Action) -> Self {
        self.close_action = action;
        self.update_chrome();
        self
    }

    pub(crate) fn with_inline_navigation(mut self, id: uuid::Uuid) -> Self {
        self.inline_navigation = Some(id);
        self.update_chrome();
        self
    }

    pub(crate) fn with_inline_card(mut self, id: uuid::Uuid) -> Self {
        self.inline_card = Some(id);
        self.update_chrome();
        self
    }

    pub(crate) fn with_inline_source(mut self, id: uuid::Uuid, layout: OverlayLayout) -> Self {
        self.source_inline_comment = Some(id);
        self.update_overlay_layout(layout);
        self
    }

    pub(crate) fn with_shortcut(
        mut self,
        key: char,
        label: impl Into<String>,
        action: Action,
    ) -> Self {
        self.shortcuts.push((key, label.into(), action));
        self.update_chrome();
        self
    }

    fn content_height(&self) -> usize {
        self.dialog.height.saturating_sub(1)
    }

    fn max_scroll(&self) -> usize {
        self.lines.len().saturating_sub(self.content_height())
    }

    fn scroll_by(&mut self, delta: isize) {
        self.scroll = self
            .scroll
            .saturating_add_signed(delta)
            .min(self.max_scroll());
        self.update_chrome();
    }

    fn update_chrome(&mut self) {
        let title = if self.max_scroll() == 0 {
            self.label.clone()
        } else {
            format!(
                "{} · {}/{}",
                self.label,
                self.scroll.saturating_add(1),
                self.max_scroll().saturating_add(1)
            )
        };
        self.dialog.set_title(Some(title));
        self.dialog.set_header_status(
            matches!(self.focus, Some(HoverFocus::Loading(_)))
                .then(|| "Finding types…".to_string()),
        );
        let mut actions = vec![UiAction::new(
            "close",
            "Esc",
            if matches!(self.close_action, Action::CloseDialog) {
                "close"
            } else {
                "back"
            },
        )
        .with_priority(ActionPriority::Essential)];
        for (key, label, _) in &self.shortcuts {
            actions.push(
                UiAction::new(format!("shortcut-{key}"), key.to_string(), label)
                    .with_priority(ActionPriority::Essential),
            );
        }
        if self.inline_navigation.is_some() {
            actions.push(UiAction::new("previous-inline", "h", "previous inline"));
            actions.push(UiAction::new("next-inline", "l", "next inline"));
        }
        if self.inline_card.is_some() {
            actions.push(
                UiAction::new("expand-inline", "Enter", "expand")
                    .with_priority(ActionPriority::Essential),
            );
        }
        if self.is_preview() {
            let label = if self.actions.is_empty() {
                "focus".to_string()
            } else {
                format!("navigate ({})", self.actions.len())
            };
            actions.insert(
                0,
                UiAction::new("focus", "K", label).with_priority(ActionPriority::Essential),
            );
        } else if !self.actions.is_empty() {
            if self.focus.is_some() {
                actions.push(UiAction::new("select", "j/k", "select"));
            }
            actions.push(
                UiAction::new("open", "Enter", "open").with_priority(ActionPriority::Essential),
            );
            actions.push(UiAction::new("actions", "Tab", "actions"));
        }
        if !self.is_preview() && self.max_scroll() > 0 {
            actions.push(UiAction::new(
                "scroll",
                if self.focus.is_some() {
                    "Ctrl-d/u"
                } else {
                    "↑↓"
                },
                "scroll",
            ));
        }
        self.dialog.set_actions(actions);
    }

    fn reflow(&mut self) {
        let viewport_width = self.viewport.width();
        let (lines, line_actions, width) = render_lines(
            &self.source,
            self.format,
            self.diff.as_ref(),
            if self.diff.is_some() {
                viewport_width.saturating_sub(2).min(MAX_CODE_HOVER_WIDTH)
            } else {
                hover_width_limit(&self.source, self.format, viewport_width)
            },
            &self.theme,
            &self.registry,
            if self.is_preview() {
                &[]
            } else {
                &self.actions
            },
        );
        let width = if self.focus.is_some() {
            width.max(36.min(viewport_width.saturating_sub(2)))
        } else {
            width
        };
        let desired_height = lines.len().saturating_add(1);
        let (x, y, height) = self.viewport.geometry(width, desired_height);
        self.dialog.place(x, y, width, height);
        self.lines = lines;
        self.line_actions = line_actions;
        self.scroll = self.scroll.min(self.max_scroll());
        self.ensure_selected_action_visible();
        self.update_chrome();
    }

    fn select_action_by(&mut self, delta: isize) {
        if self.actions.is_empty() {
            return;
        }
        let count = self.actions.len() as isize;
        let current = self.selected_action.unwrap_or(0) as isize;
        self.selected_action = Some((current + delta).rem_euclid(count) as usize);
        self.ensure_selected_action_visible();
        self.update_chrome();
    }

    fn ensure_selected_action_visible(&mut self) {
        let Some(selected) = self.selected_action else {
            return;
        };
        let Some(line) = self
            .line_actions
            .iter()
            .position(|action| *action == Some(selected))
        else {
            return;
        };
        let content_height = self.content_height().max(1);
        if line < self.scroll {
            self.scroll = line;
        } else if line >= self.scroll.saturating_add(content_height) {
            self.scroll = line.saturating_sub(content_height.saturating_sub(1));
        }
        self.scroll = self.scroll.min(self.max_scroll());
    }

    fn activate_action(&self, index: usize) -> Option<KeyAction> {
        let action = self.actions.get(index)?.action.clone();
        Some(KeyAction::Multiple(vec![self.close_action.clone(), action]))
    }
}

impl Component for HoverInfo {
    fn allows_event_passthrough(&self) -> bool {
        self.is_preview()
    }

    fn lsp_hover(&mut self) -> Option<&mut HoverInfo> {
        self.focus.map(|_| self)
    }

    fn inline_comment_id(&self) -> Option<uuid::Uuid> {
        self.source_inline_comment
    }
    fn surface_actions(&self) -> Vec<UiAction> {
        self.dialog.actions()
    }
    fn draw(&self, buffer: &mut RenderBuffer) -> anyhow::Result<()> {
        self.dialog.draw(buffer, &self.theme);

        for (row, line) in self
            .lines
            .iter()
            .skip(self.scroll)
            .take(self.content_height())
            .enumerate()
        {
            let line_index = self.scroll + row;
            let selected = self
                .line_actions
                .get(line_index)
                .copied()
                .flatten()
                .is_some_and(|action| Some(action) == self.selected_action);
            render_line(
                buffer,
                self.dialog.x + 1,
                self.dialog.y + 1 + row,
                self.dialog.width,
                line,
                selected,
                &self.theme,
            );
        }
        Ok(())
    }

    fn handle_event(&mut self, event: &Event) -> Option<KeyAction> {
        if let (Some(id), Event::Key(key)) = (self.inline_card, event) {
            if key.code == KeyCode::Enter && key.modifiers.is_empty() {
                return Some(KeyAction::Single(Action::OpenInlineComment(id)));
            }
        }
        if let Event::Key(key) = event {
            if key.modifiers.is_empty() && key.kind == crossterm::event::KeyEventKind::Press {
                if let Some((_, _, action)) = self
                    .shortcuts
                    .iter()
                    .find(|(shortcut, _, _)| key.code == KeyCode::Char(*shortcut))
                {
                    return Some(KeyAction::Single(action.clone()));
                }
            }
        }
        if let (Some(id), Event::Key(key)) = (self.inline_navigation, event) {
            if matches!(
                key.code,
                KeyCode::Left | KeyCode::Right | KeyCode::Char('h' | 'l' | '[' | ']')
            ) && key.modifiers.is_empty()
            {
                let backwards = matches!(key.code, KeyCode::Left | KeyCode::Char('h' | '['));
                return Some(KeyAction::Single(if self.inline_card.is_some() {
                    Action::NavigateInlineCommentCard { id, backwards }
                } else {
                    Action::NavigateOverlappingInlineComment {
                        id,
                        backwards,
                        open: true,
                    }
                }));
            }
        }
        let redraw = || Some(KeyAction::Single(Action::Refresh));
        if let Event::Key(key) = event {
            if self.is_preview() {
                return match key.code {
                    KeyCode::Char('K') | KeyCode::Tab | KeyCode::BackTab => {
                        Some(KeyAction::Single(Action::Hover))
                    }
                    KeyCode::Esc | KeyCode::Char('q') => {
                        Some(KeyAction::Single(Action::CloseDialog))
                    }
                    KeyCode::Char(n @ '1'..='9') if key.modifiers.is_empty() => {
                        self.activate_action(n as usize - '1' as usize)
                    }
                    _ => None,
                };
            }
            if self.focus.is_some() && !self.actions.is_empty() {
                match key.code {
                    KeyCode::Char('j') | KeyCode::Down => {
                        self.select_action_by(1);
                        return redraw();
                    }
                    KeyCode::Char('k') | KeyCode::Up => {
                        self.select_action_by(-1);
                        return redraw();
                    }
                    _ => {}
                }
            }
        }
        match event {
            Event::Key(key) => match (key.code, key.modifiers) {
                (KeyCode::Esc | KeyCode::Char('q'), _) => {
                    Some(KeyAction::Single(self.close_action.clone()))
                }
                (KeyCode::Up | KeyCode::Char('k'), _) => {
                    self.scroll_by(-1);
                    redraw()
                }
                (KeyCode::Down | KeyCode::Char('j'), _) => {
                    self.scroll_by(1);
                    redraw()
                }
                (KeyCode::PageUp, _) | (KeyCode::Char('u'), KeyModifiers::CONTROL) => {
                    self.scroll_by(-(self.content_height().max(1) as isize));
                    redraw()
                }
                (KeyCode::PageDown, _) | (KeyCode::Char('d'), KeyModifiers::CONTROL) => {
                    self.scroll_by(self.content_height().max(1) as isize);
                    redraw()
                }
                (KeyCode::Home | KeyCode::Char('g'), _) => {
                    self.scroll = 0;
                    self.update_chrome();
                    redraw()
                }
                (KeyCode::End | KeyCode::Char('G'), _) => {
                    self.scroll = self.max_scroll();
                    self.update_chrome();
                    redraw()
                }
                (KeyCode::Tab, KeyModifiers::SHIFT) | (KeyCode::BackTab, _) => {
                    self.select_action_by(-1);
                    redraw()
                }
                (KeyCode::Tab, _) => {
                    self.select_action_by(1);
                    redraw()
                }
                (KeyCode::Enter, _) => self
                    .selected_action
                    .and_then(|index| self.activate_action(index)),
                (KeyCode::Char(number @ '1'..='9'), KeyModifiers::NONE) => {
                    self.activate_action(number as usize - '1' as usize)
                }
                _ => None,
            },
            Event::Mouse(mouse) => match mouse.kind {
                MouseEventKind::ScrollUp => {
                    self.scroll_by(-3);
                    redraw()
                }
                MouseEventKind::ScrollDown => {
                    self.scroll_by(3);
                    redraw()
                }
                MouseEventKind::Down(_) => {
                    let content_x = self.dialog.x.saturating_add(1);
                    let content_y = self.dialog.y.saturating_add(1);
                    if (content_x..content_x.saturating_add(self.dialog.width))
                        .contains(&(mouse.column as usize))
                        && (content_y..content_y.saturating_add(self.content_height()))
                            .contains(&(mouse.row as usize))
                    {
                        let line = self.scroll.saturating_add(mouse.row as usize - content_y);
                        if let Some(Some(action)) = self.line_actions.get(line) {
                            self.selected_action = Some(*action);
                            return redraw();
                        }
                        None
                    } else {
                        Some(KeyAction::Single(self.close_action.clone()))
                    }
                }
                _ => None,
            },
            _ => None,
        }
    }

    fn resize(&mut self, viewport_width: usize, viewport_height: usize) -> bool {
        self.viewport.resize(viewport_width, viewport_height);
        self.reflow();
        true
    }

    fn anchors_to_cursor(&self) -> bool {
        true
    }

    fn update_overlay_layout(&mut self, layout: OverlayLayout) -> bool {
        if self.viewport.update(layout) {
            self.reflow();
        }
        true
    }

    fn set_theme(&mut self, theme: &Theme) {
        self.theme = theme.clone();

        self.reflow();
    }
}

fn render_lines(
    source: &str,
    format: HoverInfoFormat,
    diff: Option<&HoverDiff>,
    available_width: usize,
    theme: &Theme,
    registry: &Arc<LanguageRegistry>,
    actions: &[HoverAction],
) -> (Vec<RenderedTextLine>, Vec<Option<usize>>, usize) {
    if available_width == 0 {
        return (Vec::new(), Vec::new(), 0);
    }
    let mut highlighter = Highlighter::with_registry(theme, Arc::clone(registry)).ok();
    let mut content_lines = match format {
        HoverInfoFormat::Markdown => render_hover_markdown_lines_with_highlighter(
            source,
            available_width,
            highlighter.as_mut(),
        ),
        HoverInfoFormat::Plaintext => {
            wrap_plain_text(source, available_width, TextPanelSpanStyle::Text)
        }
    };
    if let Some(diff) = diff {
        if !content_lines.is_empty() {
            content_lines.push(RenderedTextLine::plain(
                String::new(),
                TextPanelSpanStyle::Text,
            ));
        }
        content_lines.extend(render_diff_lines_with_highlighter(
            &diff.file,
            &diff.before,
            &diff.after,
            &diff.after_label,
            available_width,
            theme,
            highlighter.as_mut(),
        ));
    }
    let action_lines = actions
        .iter()
        .enumerate()
        .flat_map(|(index, action)| {
            wrap_plain_text(
                &format!("{}. {}", index + 1, action.label),
                available_width,
                TextPanelSpanStyle::Link,
            )
            .into_iter()
            .map(move |line| (line, Some(index)))
        })
        .collect::<Vec<_>>();
    let width = action_lines
        .iter()
        .map(|(line, _)| line_width(line))
        .chain(
            content_lines
                .iter()
                .map(|line| markdown_rule_prefix_width(line).unwrap_or_else(|| line_width(line))),
        )
        .max()
        .unwrap_or(0)
        .max(display_width("Hover"))
        .min(available_width);
    let mut lines = Vec::new();
    let mut line_actions = Vec::new();
    for (line, action) in action_lines {
        lines.push(line);
        line_actions.push(action);
    }
    if !actions.is_empty() {
        lines.push(RenderedTextLine::plain(
            "─".repeat(width),
            TextPanelSpanStyle::Muted,
        ));
        line_actions.push(None);
    }
    for mut line in content_lines {
        if let Some(prefix_width) = markdown_rule_prefix_width(&line) {
            if let Some(rule) = line.spans.last_mut() {
                rule.text = "─".repeat(width.saturating_sub(prefix_width));
            }
        }
        lines.push(line);
        line_actions.push(None);
    }
    (lines, line_actions, width)
}

fn hover_width_limit(source: &str, format: HoverInfoFormat, viewport_width: usize) -> usize {
    let code_heavy =
        format == HoverInfoFormat::Markdown && (source.contains("```") || source.contains("~~~"));
    viewport_width.saturating_sub(2).min(if code_heavy {
        MAX_CODE_HOVER_WIDTH
    } else {
        MAX_PROSE_HOVER_WIDTH
    })
}

fn line_width(line: &RenderedTextLine) -> usize {
    line.spans
        .iter()
        .map(|span| display_width(&span.text))
        .sum()
}

fn markdown_rule_prefix_width(line: &RenderedTextLine) -> Option<usize> {
    let rule = line.spans.last()?;
    if rule.style != TextPanelSpanStyle::Muted
        || rule.text.is_empty()
        || !rule.text.chars().all(|character| character == '─')
    {
        return None;
    }
    Some(
        line.spans[..line.spans.len().saturating_sub(1)]
            .iter()
            .map(|span| display_width(&span.text))
            .sum(),
    )
}

pub(crate) fn render_line(
    buffer: &mut RenderBuffer,
    x: usize,
    y: usize,
    width: usize,
    line: &RenderedTextLine,
    selected: bool,
    theme: &Theme,
) {
    if let Some(span) = line
        .spans
        .first()
        .filter(|span| span.style == TextPanelSpanStyle::Diff)
    {
        buffer.set_text(x, y, &" ".repeat(width), &hover_span_style(span, theme));
    }
    if selected {
        let selection = theme.list_selection_style();
        let selected_style = theme.selected_style(
            &theme.ui_style.dialog,
            &selection,
            SelectionForegroundPriority::Selection,
        );
        buffer.set_text(x, y, &" ".repeat(width), &selected_style);
    }
    paint_rich_text(buffer, x, y, width, line, |span| {
        let mut style = hover_span_style(span, theme);
        if selected {
            let selection = theme.list_selection_style();
            style = theme.selected_style(&style, &selection, SelectionForegroundPriority::Content);
        }
        style
    });
}

pub(crate) fn hover_span_style(span: &RenderedTextSpan, theme: &Theme) -> Style {
    let base = &theme.ui_style.dialog;
    let code_background = theme
        .colors
        .get("textCodeBlock.background")
        .copied()
        .or(base.bg);
    let requested = if let Some(style) = &span.syntax_style {
        style.clone()
    } else {
        let scoped = |scope: &str| theme.get_style(scope).unwrap_or_else(|| base.clone());
        match span.style {
            TextPanelSpanStyle::User | TextPanelSpanStyle::Agent | TextPanelSpanStyle::Text => {
                base.clone()
            }
            TextPanelSpanStyle::Error => theme.ui_style.deprecated.clone(),
            TextPanelSpanStyle::Heading => {
                let mut style = scoped("heading.1.markdown");
                style.bold = true;
                style
            }
            TextPanelSpanStyle::Strong => Style {
                bold: true,
                ..base.clone()
            },
            TextPanelSpanStyle::Emphasis => Style {
                italic: true,
                ..base.clone()
            },
            TextPanelSpanStyle::Strikethrough => scoped("markup.strikethrough.markdown"),
            TextPanelSpanStyle::InlineCode
            | TextPanelSpanStyle::Code
            | TextPanelSpanStyle::Diff => scoped("markup.raw.block.markdown"),
            TextPanelSpanStyle::Link => theme
                .get_style("markup.underline.link.markdown")
                .unwrap_or_else(|| crate::theme::SurfacePalette::new(theme, base).accent),
            TextPanelSpanStyle::Quote | TextPanelSpanStyle::Muted => theme.ui_style.muted.clone(),
        }
    };
    Style {
        fg: requested.fg.or(base.fg),
        bg: if span.style == TextPanelSpanStyle::Diff {
            requested.bg.or(base.bg)
        } else if matches!(
            span.style,
            TextPanelSpanStyle::InlineCode | TextPanelSpanStyle::Code
        ) {
            code_background
        } else {
            base.bg
        },
        bold: requested.bold,
        italic: requested.italic,
        underline: requested.underline || span.style == TextPanelSpanStyle::Link,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{buffer::Buffer, color::Color, config::Config, lsp::LspManager};

    fn test_editor(theme: Theme, width: usize, height: usize) -> Editor {
        let config = Config::default();
        let lsp = Box::new(LspManager::new(config.lsp.clone()));
        Editor::with_size(
            lsp,
            width,
            height,
            config,
            theme,
            vec![Buffer::new(None, String::new())],
        )
        .unwrap()
    }

    #[test]
    fn inline_comment_hover_stays_inside_its_source_window_and_reanchors_on_resize() {
        let editor = test_editor(Theme::default(), 130, 50);
        let id = uuid::Uuid::new_v4();
        let mut layout = OverlayLayout {
            viewport: super::super::ScreenRect {
                x: 47,
                y: 5,
                width: 48,
                height: 35,
            },
            anchor: (60, 12),
            avoid_rows: Some((12, 17)),
            protected_rows: None,
        };
        let mut info = HoverInfo::new(
            &editor,
            "A full comment. ".repeat(12),
            HoverInfoFormat::Plaintext,
            Vec::new(),
        )
        .with_inline_source(id, layout);
        assert_eq!(info.inline_comment_id(), Some(id));
        assert!(info.dialog.x >= 47 && info.dialog.x + info.dialog.width + 2 <= 95);
        assert!(info.dialog.y > 17 || info.dialog.y + info.dialog.height + 2 <= 12);
        layout.viewport.x = 20;
        layout.viewport.width = 30;
        layout.anchor.0 = 25;
        assert!(info.update_overlay_layout(layout));
        assert!(info.dialog.x >= 20 && info.dialog.x + info.dialog.width + 2 <= 50);
        let position = (
            info.dialog.x,
            info.dialog.y,
            info.dialog.width,
            info.dialog.height,
        );
        assert!(info.update_overlay_layout(layout));
        assert_eq!(
            position,
            (
                info.dialog.x,
                info.dialog.y,
                info.dialog.width,
                info.dialog.height
            )
        );
    }

    #[test]
    fn markdown_hover_renders_semantics_and_syntax_styles() {
        let mut theme = Theme::default();
        let keyword = Style {
            fg: Some(Color::Rgb { r: 1, g: 2, b: 3 }),
            ..Default::default()
        };
        theme.token_styles.push(crate::theme::TokenStyle {
            name: None,
            scope: vec!["keyword".to_string()],
            style: keyword.clone(),
        });
        let editor = test_editor(theme, 80, 24);
        let info = HoverInfo::new(
            &editor,
            "# Summary\n\n```rust\nfn main() {}\n```".to_string(),
            HoverInfoFormat::Markdown,
            Vec::new(),
        );

        assert!(info
            .lines
            .iter()
            .flat_map(|line| &line.spans)
            .any(|span| span.style == TextPanelSpanStyle::Heading));
        assert!(
            info.lines
                .iter()
                .flat_map(|line| &line.spans)
                .any(|span| span.text.contains("fn") && span.syntax_style == Some(keyword.clone())),
            "{:?}",
            info.lines
        );
        let rendered = info
            .lines
            .iter()
            .flat_map(|line| &line.spans)
            .map(|span| span.text.as_str())
            .collect::<String>();
        assert!(!rendered.contains("┌─"));
        assert!(!rendered.contains("└─"));
        assert!(!rendered.contains("│ "));
        assert!(!rendered.contains("rust"));
    }

    fn text(line: &RenderedTextLine) -> String {
        line.spans.iter().map(|span| span.text.as_str()).collect()
    }

    #[test]
    fn inline_diff_hover_combines_markdown_syntax_and_diff_backgrounds() {
        for name in ["themes/one-dark-pro.json", "themes/atom-one-light.json"] {
            let mut theme = crate::theme::parse_vscode_theme(name).unwrap();
            let keyword = Color::Rgb {
                r: 19,
                g: 87,
                b: 143,
            };
            theme.token_styles.insert(
                0,
                crate::theme::TokenStyle {
                    name: None,
                    scope: vec!["keyword".into()],
                    style: Style {
                        fg: Some(keyword),
                        ..Style::default()
                    },
                },
            );
            let editor = test_editor(theme.clone(), 120, 40);
            let before = "fn demo() {\n    return old_name();\n}\n";
            let after = "fn demo() {\n    return new_name();\n}\n";
            let info = HoverInfo::new(
                &editor,
                "**Rename** the call.".into(),
                HoverInfoFormat::Markdown,
                Vec::new(),
            )
            .with_diff("main.rs", before, after, "proposed");
            assert!(info
                .lines
                .iter()
                .flat_map(|line| &line.spans)
                .any(|span| span.style == TextPanelSpanStyle::Strong));
            let palette = crate::theme::DiffPalette::new(&theme);
            for (needle, background) in [
                ("-    return old_name();", palette.removed.bg),
                ("+    return new_name();", palette.added.bg),
            ] {
                let line = info.lines.iter().find(|line| text(line) == needle).unwrap();
                assert!(line
                    .spans
                    .iter()
                    .all(|span| hover_span_style(span, &theme).bg == background));
                assert!(
                    line.spans.iter().any(|span| span.text.contains("return")
                        && hover_span_style(span, &theme).fg == Some(keyword)),
                    "{name}: {line:?}"
                );
                let mut frame = RenderBuffer::new(100, 2, &theme.style);
                render_line(&mut frame, 0, 0, 100, line, false, &theme);
                assert_eq!(frame.cells[99].style.bg, background);
            }
            assert!(info.lines.iter().any(|line| text(line) == "+++ proposed"));
            assert!(info.lines.iter().any(|line| text(line).starts_with("@@")
                && line
                    .spans
                    .iter()
                    .all(|span| hover_span_style(span, &theme).bg == palette.hunk.bg)));
        }
    }

    #[test]
    fn inline_diff_hover_preserves_code_and_styles_across_narrow_resize() {
        let theme = crate::theme::parse_vscode_theme("themes/one-dark-pro.json").unwrap();
        let editor = test_editor(theme.clone(), 100, 24);
        let before = "    old_name(\"``` **literal**\");\n";
        let after = "    new_name(\"``` **literal**\");\n";
        let mut info = HoverInfo::new(
            &editor,
            "A **small** edit.".into(),
            HoverInfoFormat::Markdown,
            Vec::new(),
        )
        .with_diff("unknown.extension", before, after, "after");
        assert!(info
            .lines
            .iter()
            .any(|line| text(line) == format!("-{}", before.trim_end())));
        assert!(info
            .lines
            .iter()
            .any(|line| text(line) == format!("+{}", after.trim_end())));
        for width in [35, 15, 4, 1, 100] {
            info.resize(width, 24);
            assert!(info
                .lines
                .iter()
                .all(|line| line_width(line) <= width.saturating_sub(2)));
        }
        let light = crate::theme::parse_vscode_theme("themes/atom-one-light.json").unwrap();
        info.set_theme(&light);
        let removed = info
            .lines
            .iter()
            .find(|line| text(line).contains("old_name"))
            .unwrap();
        assert_eq!(
            hover_span_style(&removed.spans[0], &light).bg,
            crate::theme::DiffPalette::new(&light).removed.bg
        );
    }

    #[test]
    fn hover_navigation_opens_a_utf16_location_locally() {
        let editor = test_editor(Theme::default(), 100, 24);
        let uri = crate::lsp::file_uri(std::env::temp_dir().join("lib.rs")).unwrap();
        let mut info = HoverInfo::new(
            &editor,
            "Documentation".to_string(),
            HoverInfoFormat::Markdown,
            vec![crate::lsp::CommandLinkGroup {
                title: None,
                commands: vec![crate::lsp::CommandLink {
                    title: "Error".to_string(),
                    command: "rust-analyzer.gotoLocation".to_string(),
                    arguments: Some(vec![serde_json::json!({
                        "uri": uri,
                        "range": {
                            "start": {"line": 10, "character": 11},
                            "end": {"line": 10, "character": 16},
                        },
                    })]),
                    tooltip: Some("anyhow::Error".to_string()),
                }],
            }],
        );

        info.focus = Some(HoverFocus::Preview);
        info.reflow();
        assert!(info.line_actions.iter().all(Option::is_none));
        let key = |code| Event::Key(crossterm::event::KeyEvent::new(code, KeyModifiers::NONE));
        assert!(info.handle_event(&key(KeyCode::Char('j'))).is_none());
        assert!(matches!(
            info.handle_event(&key(KeyCode::Char('1'))),
            Some(KeyAction::Multiple(_))
        ));
        info.focus();
        assert_eq!(info.selected_action, Some(0));
        assert_eq!(info.line_actions.first(), Some(&Some(0)));
        assert!(info.lines[0]
            .spans
            .iter()
            .any(|span| span.text.contains("1. Go to Error")));

        let action = info.handle_event(&Event::Key(crossterm::event::KeyEvent::new(
            KeyCode::Enter,
            KeyModifiers::NONE,
        )));

        assert!(matches!(
            action,
            Some(KeyAction::Multiple(actions))
                if matches!(actions.as_slice(), [
                    Action::CloseDialog,
                    Action::OpenLocation(location, crate::plugin::OpenLocationTarget::Current)
                ] if location.line == 10 && location.column == 11 && matches!(location.column_encoding, crate::plugin::LocationColumnEncoding::Utf16))
        ));
    }

    #[test]
    fn hover_footer_reserves_an_interior_row_without_overwriting_content_or_border() {
        let editor = test_editor(Theme::default(), 80, 24);
        let info = HoverInfo::new(
            &editor,
            "The first documentation line\nThe final documentation line".to_string(),
            HoverInfoFormat::Plaintext,
            Vec::new(),
        );
        let mut buffer = RenderBuffer::new(80, 24, &Style::default());

        info.draw(&mut buffer).unwrap();

        let first_start = (info.dialog.y + 1) * buffer.width + info.dialog.x + 1;
        let last_start = (info.dialog.y + 2) * buffer.width + info.dialog.x + 1;
        let footer_y = info.dialog.y + info.dialog.height;
        let footer_start = footer_y * buffer.width + info.dialog.x + 1;
        let first = buffer.cells[first_start..first_start + info.dialog.width]
            .iter()
            .map(|cell| cell.c)
            .collect::<String>();
        let last = buffer.cells[last_start..last_start + info.dialog.width]
            .iter()
            .map(|cell| cell.c)
            .collect::<String>();
        let footer = buffer.cells[footer_start..footer_start + info.dialog.width]
            .iter()
            .map(|cell| cell.c)
            .collect::<String>();

        assert!(first.contains("The first documentation line"), "{first:?}");
        assert!(last.contains("The final documentation line"), "{last:?}");
        assert!(footer.contains("Esc close"), "{footer:?}");
        assert_eq!(
            buffer.cells[(footer_y + 1) * buffer.width + info.dialog.x].c,
            '└'
        );
        assert_eq!(
            buffer.cells[(footer_y + 1) * buffer.width + info.dialog.x + info.dialog.width + 1].c,
            '┘'
        );
    }

    #[test]
    fn signature_heavy_hover_uses_the_wider_edge_aligned_layout() {
        let mut editor = test_editor(Theme::default(), 160, 30);
        editor.test_set_viewport_cursor(70, 0, 10);
        let signature = format!("fn long_signature({})", "argument: usize, ".repeat(8));
        let info = HoverInfo::new(
            &editor,
            format!("```rust\n{signature}\n```"),
            HoverInfoFormat::Markdown,
            Vec::new(),
        );

        assert_eq!(info.dialog.x, 1);
        assert!(info.dialog.width > MAX_PROSE_HOVER_WIDTH);
        assert!(info.dialog.width <= MAX_CODE_HOVER_WIDTH);
    }

    #[test]
    fn markdown_rules_expand_to_content_width_without_defining_it() {
        let editor = test_editor(Theme::default(), 160, 30);
        let info = HoverInfo::new(
            &editor,
            "```rust\nlet language_name: &str\n```\n\n---\n\nsize = 16, align = 8".to_string(),
            HoverInfoFormat::Markdown,
            Vec::new(),
        );

        assert!(info.dialog.width < MAX_PROSE_HOVER_WIDTH);
        let rule = info
            .lines
            .iter()
            .find(|line| markdown_rule_prefix_width(line).is_some())
            .unwrap();
        assert_eq!(line_width(rule), info.dialog.width);
    }

    #[test]
    fn tall_hover_uses_space_above_and_scrolls() {
        let mut editor = test_editor(Theme::default(), 40, 10);
        editor.test_set_viewport_cursor(0, 0, 7);
        let mut info = HoverInfo::new(
            &editor,
            (0..20)
                .map(|line| format!("line {line}"))
                .collect::<Vec<_>>()
                .join("\n"),
            HoverInfoFormat::Plaintext,
            Vec::new(),
        );

        assert!(info.max_scroll() > 0);
        assert_eq!(info.dialog.y, 0);
        info.scroll_by(1);
        assert_eq!(info.scroll, 1);
        assert!(info.dialog.x + info.dialog.width + 2 <= 40);
        assert!(info.dialog.y + info.dialog.height + 2 <= editor.vheight());
    }

    #[test]
    fn resize_reflows_instead_of_closing_hover() {
        let editor = test_editor(Theme::default(), 80, 24);
        let mut info = HoverInfo::new(
            &editor,
            "A sentence that should wrap onto several lines in a narrow viewport.".to_string(),
            HoverInfoFormat::Markdown,
            Vec::new(),
        );
        let wide_lines = info.lines.len();

        assert!(info.resize(24, 12));
        assert!(info.lines.len() > wide_lines);
        assert!(info.dialog.width <= 22);
    }
}
