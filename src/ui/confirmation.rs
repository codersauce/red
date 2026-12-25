//! Compact, reusable confirmation dialog: Accept/Cancel, or a short list of choices.

use crate::ui::SurfaceSource;
use std::{
    ops::Range,
    time::{Duration, Instant},
};

use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind,
};
use serde::Deserialize;
use serde_json::Value;

use crate::{
    action::{Action, KeyAction},
    plugin_contract::dialogs::{PickerCallback, PickerHandle},
    theme::{Style, Theme},
    ui::RenderBuffer,
    unicode_utils::{display_width, truncate_display_width},
};

use super::{
    dialog::{Dialog, SurfaceRole},
    ActionBar, Component, PickerItem, ScreenRect, UiAction,
};

use crate::text_layout::{LayoutOptions, LayoutRow, TextLayout};
/// A choice dialog that opens unprompted ignores keys this soon after it appears, so
/// keystrokes meant for the buffer cannot pick an option.
const CHOICE_ARMING_DELAY: Duration = Duration::from_millis(350);
/// The longest pause within a word, and before a key that is held down repeats. Many
/// terminals send repeats that look like new presses.
const TYPING_GAP: Duration = Duration::from_millis(700);
/// The longest pause between two repeats, with room for a busy computer.
const REPEAT_GAP: Duration = Duration::from_millis(300);

/// Keys that arrive closer together than this were pasted or sent, not pressed. Not every
/// terminal marks what is pasted, and a tab and a line break would move and accept.
const PRESSED_APART: Duration = Duration::from_millis(250);

/// A key that came too early to be an answer.
#[derive(Debug, Clone, Copy)]
struct EarlyKey {
    code: KeyCode,
    last: Instant,
    repeats: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ConfirmationOptions {
    pub accept_label: Option<String>,
    pub cancel_label: Option<String>,
    pub rows: Vec<Vec<ConfirmationSegment>>,
    /// Colors the accept button as an action that loses work.
    pub destructive: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfirmationSegment {
    pub text: String,
    #[serde(default)]
    pub style: Style,
}

/// One option of a multi-choice confirmation.
#[derive(Debug, Clone)]
pub struct ConfirmationChoice {
    pub label: String,
    /// Picks this option directly. Leave it out for an option that must be chosen
    /// deliberately with the arrow keys and Enter.
    pub hotkey: Option<char>,
    pub action: Action,
}

impl ConfirmationChoice {
    pub fn new(label: impl Into<String>, hotkey: Option<char>, action: Action) -> Self {
        Self {
            label: label.into(),
            hotkey,
            action,
        }
    }
}

enum ConfirmationTarget {
    Callback(PickerHandle),
    Actions {
        accept: Box<Action>,
        cancel: Box<Action>,
    },
    Prompt(Box<[Action; 3]>),
    Choices {
        choices: Vec<ConfirmationChoice>,
        /// Option taken by Esc and Ctrl-C.
        cancel: usize,
    },
}

/// Geometry shared by ordinary confirmations and stateful dialogs such as sign-in.
/// All measurements and pointer targets are in terminal cells.
pub(super) struct ConfirmationLayout {
    pub dialog: Dialog,
    pub body: ScreenRect,
    buttons: Vec<ScreenRect>,
    divider: Option<usize>,
}

fn wrap_message(message: &str, width: usize) -> Vec<LayoutRow> {
    let (mut lines, _) = TextLayout::new(message, LayoutOptions::word(width.max(1))).into_parts();
    // TextLayout reserves a caret row after an exact fit. Read-only text has no caret.
    if lines.len() > 1
        && !message.ends_with('\n')
        && lines.last().is_some_and(|r| r.text.is_empty())
    {
        lines.pop();
    }
    lines
}

impl ConfirmationLayout {
    pub fn new(
        cols: usize,
        rows: usize,
        title: &str,
        message: &str,
        extra: &[Vec<ConfirmationSegment>],
        actions: &[UiAction],
    ) -> Self {
        let bar = ActionBar::new(actions);
        let ideal = bar
            .wrapped_rects(usize::MAX)
            .last()
            .map_or(0, |r| r.x + r.width);
        let text = message
            .lines()
            .map(display_width)
            .chain(
                extra
                    .iter()
                    .map(|row| row.iter().map(|segment| display_width(&segment.text)).sum()),
            )
            .max()
            .unwrap_or(0);
        let width = (text.max(ideal).max(display_width(title)) + 4)
            .min(76)
            .min(cols.saturating_sub(2));
        let inset = if width >= 24 { 2 } else { 0 };
        let content = width - 2 * inset;
        let lines = wrap_message(message, content).len() + extra.len();
        let mut buttons = bar.wrapped_rects(content);
        let footer = buttons.last().map_or(0, |r| r.y + 1);
        let available = rows.saturating_sub(2);
        let rule = usize::from(available >= footer + 2);
        // Leave room for surrounding context on long approval messages.
        let padding = usize::from(lines <= 4 && available >= footer + rule + lines + 2);
        let height = (lines + 2 * padding + rule + footer).min(available);
        let x = cols.saturating_sub(width + 2) / 2;
        let y = rows.saturating_sub(height + 2) / 2;
        let body = ScreenRect {
            x: x + 1 + inset,
            y: y + 1 + padding,
            width: content,
            height: height.saturating_sub(footer + rule + 2 * padding),
        };
        let top = y + 1 + height.saturating_sub(footer);
        if body.height == 0 || body.width < 6 {
            buttons.clear();
        }
        for rect in &mut buttons {
            rect.x += body.x;
            rect.y += top;
        }
        Self {
            dialog: Dialog::new(
                Some(title.to_owned()),
                x,
                y,
                width,
                height,
                SurfaceRole::Dialog,
            )
            .with_uniform_background(),
            body,
            buttons,
            divider: (rule == 1).then_some(top - 1),
        }
    }

    pub fn clicked(&self, event: &Event) -> Option<usize> {
        let Event::Mouse(mouse) = event else {
            return None;
        };
        if mouse.kind != MouseEventKind::Down(MouseButton::Left) {
            return None;
        }
        self.buttons
            .iter()
            .position(|rect| rect.contains(mouse.column.into(), mouse.row.into()))
    }

    pub fn draw(
        &self,
        buffer: &mut RenderBuffer,
        theme: &Theme,
        actions: &[UiAction],
        selected: Option<usize>,
        destructive: Option<usize>,
    ) {
        self.dialog.draw(buffer, theme);
        if self.buttons.is_empty() {
            buffer.set_text(
                self.dialog.x + 1,
                self.dialog.y,
                &truncate_display_width("Resize or Esc to cancel", self.dialog.width),
                &theme.ui_style.dialog_title,
            );
            return;
        }
        let surface = theme
            .ui_style
            .dialog
            .with_concrete_bg(theme.concrete_popup_bg());
        if let Some(y) = self.divider {
            let edge = theme.ui_style.dialog_border.with_bg(surface.bg);
            buffer.set_text(
                self.dialog.x,
                y,
                &format!("├{}┤", "─".repeat(self.dialog.width)),
                &edge,
            );
        }
        ActionBar::new(actions).render_wrapped(
            buffer,
            &self.buttons,
            theme,
            &surface,
            selected,
            destructive,
        );
    }

    pub fn draw_body(
        &self,
        buffer: &mut RenderBuffer,
        theme: &Theme,
        message: &str,
        emphasis: Option<&Range<usize>>,
        extra: &[Vec<ConfirmationSegment>],
        scroll: usize,
    ) {
        let strong = Style {
            fg: theme.ui_style.popup_title.fg.or(theme.ui_style.dialog.fg),
            bold: true,
            ..Style::default()
        };
        let surface = theme
            .ui_style
            .dialog
            .with_concrete_bg(theme.concrete_popup_bg());
        let layout = wrap_message(message, self.body.width);
        for offset in 0..self.body.height {
            let index = scroll + offset;
            let y = self.body.y + offset;
            if let Some(row) = layout.get(index) {
                let is_strong = emphasis.is_some_and(|range| {
                    row.source.start < range.end && range.start < row.source.end
                });
                let style = if is_strong {
                    strong.with_bg(surface.bg)
                } else {
                    surface.clone()
                };
                buffer.set_text(
                    self.body.x,
                    y,
                    &truncate_display_width(&row.text, self.body.width),
                    &style,
                );
            } else if let Some(row) = extra.get(index - layout.len()) {
                let mut x = self.body.x;
                for segment in row {
                    let text =
                        truncate_display_width(&segment.text, self.body.x + self.body.width - x);
                    let mut style = segment.style.with_bg(surface.bg);
                    style.fg = style.fg.or(surface.fg);
                    buffer.set_text(x, y, &text, &style);
                    x += display_width(&text);
                }
            }
        }
    }
}

pub(super) fn choice_controls() -> [UiAction; 2] {
    [
        UiAction::new("options", "Tab", "Select"),
        UiAction::new("select", "Enter", "Confirm"),
    ]
}

/// A confirmation surface that defaults to the safe option.
pub struct Confirmation {
    layout: ConfirmationLayout,
    message: String,
    /// Graphemes of the message that stand out, such as a command.
    emphasis: Option<Range<usize>>,
    rows: Vec<Vec<ConfirmationSegment>>,
    selected: usize,
    target: ConfirmationTarget,
    footer: Vec<UiAction>,
    scroll: usize,
    destructive: bool,
    /// Only the safe option works until the whole message was in sight.
    must_be_read: bool,
    /// Rows from the top that were in sight.
    read_rows: usize,
    theme: Theme,
    armed_at: Option<Instant>,
    /// Selected when the dialog opened.
    default: usize,
    /// A key that was pressed too early, and when it came last. Holding it down does
    /// not make it an answer.
    early_key: Option<EarlyKey>,
    /// Accepting cannot be undone, so pasted keys must not be able to do it.
    needs_a_pause: bool,
    /// When the selection moved last, or Enter came too soon after that.
    moved_at: Option<Instant>,
    /// Enter came too soon, so the dialog asks for it again.
    asks_again: bool,
}

impl Confirmation {
    pub fn new_callback(
        host: &(impl SurfaceSource + ?Sized),
        title: impl Into<String>,
        message: impl Into<String>,
        callback_handle: PickerHandle,
    ) -> Self {
        Self::new_callback_with_options(
            host,
            title,
            message,
            callback_handle,
            ConfirmationOptions::default(),
        )
    }

    pub fn new_callback_with_options(
        host: &(impl SurfaceSource + ?Sized),
        title: impl Into<String>,
        message: impl Into<String>,
        callback_handle: PickerHandle,
        options: ConfirmationOptions,
    ) -> Self {
        let accept_label = options.accept_label.as_deref().unwrap_or("Accept");
        let cancel_label = options.cancel_label.as_deref().unwrap_or("Cancel");
        let mut confirmation = Self::with_target(
            host,
            title.into(),
            message.into(),
            Self::yes_no(accept_label, cancel_label),
            1,
            options.rows,
            ConfirmationTarget::Callback(callback_handle),
        );
        confirmation.destructive = options.destructive;
        confirmation
    }

    /// Creates an editor-owned, multiline confirmation with explicit terminal actions.
    pub fn new_actions(
        host: &(impl SurfaceSource + ?Sized),
        title: impl Into<String>,
        message: impl Into<String>,
        accept_label: impl Into<String>,
        cancel_label: impl Into<String>,
        accept: Action,
        cancel: Action,
    ) -> Self {
        Self::with_target(
            host,
            title.into(),
            message.into(),
            Self::yes_no(accept_label, cancel_label),
            1,
            Vec::new(),
            ConfirmationTarget::Actions {
                accept: Box::new(accept),
                cancel: Box::new(cancel),
            },
        )
    }

    /// Creates a multiline dialog with several options. `selected` starts focused and
    /// should be the safe one; `cancel` is taken by Esc. The dialog ignores keys for a
    /// moment after it opens, because it may appear while the user is typing.
    pub fn new_choices(
        host: &(impl SurfaceSource + ?Sized),
        title: impl Into<String>,
        message: impl Into<String>,
        choices: Vec<ConfirmationChoice>,
        selected: usize,
        cancel: usize,
    ) -> Self {
        assert!(
            selected < choices.len() && cancel < choices.len(),
            "choice indexes must name an option"
        );
        let footer = choices
            .iter()
            .enumerate()
            .map(|(index, choice)| {
                let key = if index == cancel {
                    "Esc".into()
                } else {
                    choice.hotkey.map(|c| c.to_string()).unwrap_or_default()
                };
                UiAction::new(format!("choice-{index}"), key, &choice.label)
            })
            .collect();
        Self::with_target(
            host,
            title.into(),
            message.into(),
            footer,
            selected,
            Vec::new(),
            ConfirmationTarget::Choices { choices, cancel },
        )
    }

    fn yes_no(accept: impl Into<String>, cancel: impl Into<String>) -> Vec<UiAction> {
        vec![
            UiAction::new("accept", "y", accept),
            UiAction::new("cancel", "Esc", cancel),
        ]
    }

    /// Each key always runs its advertised action. There is no movable selection.
    pub(crate) fn new_prompt(
        host: &(impl SurfaceSource + ?Sized),
        title: impl Into<String>,
        message: impl Into<String>,
        primary: (&str, Action),
        cancel: (&str, Action),
        more: (&str, Action),
    ) -> Self {
        let footer = vec![
            UiAction::new("accept", "Enter", primary.0),
            UiAction::new("cancel", "Esc", cancel.0),
            UiAction::new("more", "Tab", more.0),
        ];
        Self::with_target(
            host,
            title.into(),
            message.into(),
            footer,
            0,
            Vec::new(),
            ConfirmationTarget::Prompt(Box::new([primary.1, cancel.1, more.1])),
        )
    }

    fn with_target(
        host: &(impl SurfaceSource + ?Sized),
        title: String,
        message: String,
        mut footer: Vec<UiAction>,
        selected: usize,
        rows: Vec<Vec<ConfirmationSegment>>,
        target: ConfirmationTarget,
    ) -> Self {
        // A decision is for the whole editor, however small the active split is.
        let view = host.full_surface_view();
        let armed_at = matches!(
            target,
            ConfirmationTarget::Choices { .. } | ConfirmationTarget::Prompt(_)
        )
        .then(|| Instant::now() + CHOICE_ARMING_DELAY);
        if !matches!(target, ConfirmationTarget::Prompt(_)) {
            footer.extend(choice_controls());
        }
        let mut confirmation = Self {
            layout: ConfirmationLayout::new(
                view.width,
                view.height,
                &title,
                &message,
                &rows,
                &footer,
            ),
            message,
            emphasis: None,
            rows,
            selected,
            target,
            footer,
            scroll: 0,
            destructive: false,
            must_be_read: false,
            read_rows: 0,
            theme: view.theme.clone(),
            armed_at,
            default: selected,
            early_key: None,
            needs_a_pause: false,
            moved_at: None,
            asks_again: false,
        };
        confirmation.scroll_to(0);
        confirmation
    }

    /// Keeps every option but the safe one from working until the user has scrolled to
    /// the end, for a message whose end could change the answer.
    #[must_use]
    pub(crate) fn must_be_read(mut self) -> Self {
        self.must_be_read = true;
        self
    }

    /// Colors the accept button as an action that loses work.
    #[must_use]
    pub(crate) fn destructive(mut self) -> Self {
        self.destructive = true;
        self
    }

    /// Lets Enter count only a moment after the selection moved, and says so if it came
    /// sooner. For an answer that loses work or cannot be taken back.
    #[must_use]
    pub(crate) fn needs_a_pause(mut self) -> Self {
        self.needs_a_pause = true;
        self
    }

    /// Sets a part of the message apart, given in graphemes.
    #[must_use]
    pub(crate) fn with_emphasis(mut self, range: Option<Range<usize>>) -> Self {
        self.emphasis = range;
        self
    }

    /// Skip the delay in tests that drive keys immediately.
    #[cfg(test)]
    fn arm_now(&mut self) {
        self.armed_at = None;
        self.moved_at = None;
    }

    /// Whether a key is part of what the user did before they saw the options: one that
    /// came too early, is held down, or belongs to words still being typed.
    fn is_early(&mut self, key: &KeyEvent) -> bool {
        // Arrows and Tab only move, so holding them down is fine.
        if !matches!(self.target, ConfirmationTarget::Choices { .. })
            || !matches!(key.code, KeyCode::Char(_) | KeyCode::Enter)
        {
            return false;
        }
        let now = Instant::now();
        let earlier = self.early_key.filter(|early| early.code == key.code);
        // It takes a while until a key begins to repeat. Then it does so quickly.
        let is_held = key.kind == KeyEventKind::Repeat
            || earlier.is_some_and(|early| {
                let gap = if early.repeats {
                    REPEAT_GAP
                } else {
                    TYPING_GAP
                };
                now.saturating_duration_since(early.last) < gap
            });
        let unarmed = self.armed_at.is_some_and(|at| now < at);
        if unarmed {
            // Whoever is still typing gets the whole delay again.
            self.armed_at = Some(now + CHOICE_ARMING_DELAY);
        }
        self.early_key = (is_held || unarmed).then_some(EarlyKey {
            code: key.code,
            last: now,
            repeats: is_held,
        });
        is_held || unarmed
    }

    /// Whether Enter may belong to the same pasted text as the key that chose the option.
    fn came_with_the_move(&self) -> bool {
        self.needs_a_pause
            && self.selected != self.cancel_index()
            && self.moved_at.is_some_and(|at| at.elapsed() < PRESSED_APART)
    }

    fn select(&mut self, index: usize) {
        self.selected = index;
        self.moved_at = Some(Instant::now());
        self.asks_again = false;
    }

    fn cancel_index(&self) -> usize {
        match &self.target {
            ConfirmationTarget::Choices { cancel, .. } => *cancel,
            _ => 1,
        }
    }

    fn terminal_action(&self, index: usize) -> KeyAction {
        match &self.target {
            ConfirmationTarget::Callback(handle) => {
                let callback = if index == 0 {
                    PickerCallback::Selected(PickerItem {
                        id: "accept".to_string(),
                        icon: None,
                        label: "Accept".to_string(),
                        kind: Some("Proceed".to_string()),
                        annotation: None,
                        detail: None,
                        data: Value::Null,
                        matches: Vec::new(),
                        detail_matches: Vec::new(),
                        preview: None,
                    })
                } else {
                    PickerCallback::Cancelled
                };
                KeyAction::Multiple(vec![
                    Action::NotifyPicker(*handle, Box::new(callback)),
                    Action::CloseDialog,
                ])
            }
            ConfirmationTarget::Actions { accept, cancel } => KeyAction::Multiple(vec![
                Action::CloseDialog,
                if index == 0 {
                    accept.as_ref().clone()
                } else {
                    cancel.as_ref().clone()
                },
            ]),
            ConfirmationTarget::Choices { choices, .. } => {
                KeyAction::Multiple(vec![Action::CloseDialog, choices[index].action.clone()])
            }
            ConfirmationTarget::Prompt(actions) => {
                KeyAction::Multiple(vec![Action::CloseDialog, actions[index].clone()])
            }
        }
    }

    fn total_rows(&self) -> usize {
        wrap_message(&self.message, self.layout.body.width).len() + self.rows.len()
    }

    fn max_scroll(&self) -> usize {
        self.total_rows().saturating_sub(self.layout.body.height)
    }

    fn scroll_to(&mut self, row: usize) {
        self.scroll = row.min(self.max_scroll());
        // Rows that a wider dialog moved past the view were not seen.
        if self.scroll <= self.read_rows {
            self.read_rows = self.read_rows.max(self.scroll + self.layout.body.height);
        }
    }

    fn is_unread(&self) -> bool {
        self.must_be_read && self.read_rows < self.total_rows()
    }

    /// Runs an option, unless the user cannot know yet what it would allow.
    fn choose(&self, index: usize) -> KeyAction {
        if index != self.cancel_index() && self.is_unread() {
            return KeyAction::Single(Action::Refresh);
        }
        self.terminal_action(index)
    }

    /// Says on the line below the message why Enter did nothing, or how much of the
    /// message is out of sight.
    fn draw_note(&self, buffer: &mut RenderBuffer) {
        let below = self.max_scroll() - self.scroll;
        if self.layout.buttons.is_empty() {
            return;
        }
        let texts = if self.asks_again && !self.is_unread() {
            [" Press Enter again to confirm ", " Enter again "].map(String::from)
        } else if below > 0 {
            let lines = if below == 1 { "line" } else { "lines" };
            let brief = format!(" ↓ {below} more {lines} ");
            let full = format!(" ↓ {below} more {lines} to read before you can allow it ");
            [
                if self.is_unread() {
                    full
                } else {
                    brief.clone()
                },
                brief,
            ]
        } else {
            return;
        };
        let dialog = &self.layout.dialog;
        let text = texts
            .into_iter()
            .find(|text| display_width(text) + 2 <= dialog.width)
            .unwrap_or_else(|| {
                if self.asks_again {
                    "Enter".into()
                } else {
                    format!("↓{below}")
                }
            });
        let surface = &self.theme.ui_style.dialog;
        let surface = surface.with_concrete_bg(self.theme.concrete_popup_bg());
        let style = Style {
            fg: self.theme.ui_style.popup_title.fg.or(surface.fg),
            bold: true,
            ..Style::default()
        };
        let y = self.layout.divider.unwrap_or(dialog.y + dialog.height + 1);
        buffer.set_text(dialog.x + 1, y, &text, &style.with_bg(surface.bg));
    }
}

impl Component for Confirmation {
    fn shortcut_context(&self) -> &str {
        self.layout.dialog.title().unwrap_or("Confirmation")
    }

    fn surface_actions(&self) -> Vec<UiAction> {
        let mut actions = self
            .footer
            .iter()
            .filter(|a| !a.key.is_empty())
            .cloned()
            .collect::<Vec<_>>();
        if !matches!(self.target, ConfirmationTarget::Prompt(_)) {
            let cancel = self.cancel_index();
            let alias = match &self.target {
                ConfirmationTarget::Choices { choices, .. } => choices[cancel].hotkey,
                _ => Some('n'),
            };
            if let Some(key) = alias {
                actions.push(UiAction::new(
                    "reject",
                    key.to_string(),
                    &self.footer[cancel].label,
                ));
            }
            actions.push(
                UiAction::new("navigate", "← / → / Shift+Tab", "Choose an option")
                    .with_priority(super::ActionPriority::Reference),
            );
        }
        actions.push(
            UiAction::new("scroll", "↑ / ↓ / PageUp / PageDown", "Scroll the message")
                .with_priority(super::ActionPriority::Reference)
                .with_enabled(self.max_scroll() > 0),
        );
        actions
    }

    fn picker_handle(&self) -> Option<PickerHandle> {
        match &self.target {
            ConfirmationTarget::Callback(handle) => Some(*handle),
            _ => None,
        }
    }

    fn set_theme(&mut self, theme: &Theme) {
        self.theme = theme.clone();
    }

    fn uses_full_editor_viewport(&self) -> bool {
        true
    }

    fn resize(&mut self, viewport_width: usize, viewport_height: usize) -> bool {
        let read_to = wrap_message(&self.message, self.layout.body.width)
            .iter()
            .take(self.read_rows)
            .next_back()
            .map_or(0, |row| row.source.end);
        self.layout = ConfirmationLayout::new(
            viewport_width,
            viewport_height,
            self.shortcut_context(),
            &self.message,
            &self.rows,
            &self.footer,
        );
        self.read_rows = wrap_message(&self.message, self.layout.body.width)
            .iter()
            .take_while(|row| row.source.end <= read_to)
            .count();
        self.scroll_to(self.scroll);
        true
    }

    fn draw(&self, buffer: &mut RenderBuffer) -> anyhow::Result<()> {
        self.layout.draw(
            buffer,
            &self.theme,
            &self.footer,
            (!matches!(self.target, ConfirmationTarget::Prompt(_))).then_some(self.selected),
            // The option that is not the safe one.
            self.destructive
                .then_some(usize::from(self.cancel_index() == 0)),
        );
        self.layout.draw_body(
            buffer,
            &self.theme,
            &self.message,
            self.emphasis.as_ref(),
            &self.rows,
            self.scroll,
        );
        self.draw_note(buffer);
        Ok(())
    }

    fn handle_event(&mut self, event: &Event) -> Option<KeyAction> {
        let armed = self.armed_at.is_none_or(|at| Instant::now() >= at);
        if let Some(index) = self.layout.clicked(event) {
            if let Some(key) = self.footer[index].event() {
                return self.handle_event(&key);
            }
            // Unbound choices (trust, save, allow) need deliberate confirmation.
            if armed {
                self.selected = index;
                // Nobody can paste a click.
                self.moved_at = None;
                self.asks_again = false;
            }
            return Some(KeyAction::Single(Action::Refresh));
        }
        if let Event::Mouse(mouse) = event {
            let row = match mouse.kind {
                MouseEventKind::ScrollUp => self.scroll.saturating_sub(1),
                MouseEventKind::ScrollDown => self.scroll + 1,
                _ => return None,
            };
            self.scroll_to(row);
            return Some(KeyAction::Single(Action::Refresh));
        }
        let Event::Key(key) = event else { return None };
        let page = self.layout.body.height.saturating_sub(1).max(1);
        match (key.code, key.modifiers) {
            (KeyCode::Esc, _) | (KeyCode::Char('c'), KeyModifiers::CONTROL) => {
                Some(self.terminal_action(self.cancel_index()))
            }
            _ if self.layout.buttons.is_empty() => None,
            (KeyCode::Up | KeyCode::Down | KeyCode::PageUp | KeyCode::PageDown, _) => {
                self.scroll_to(match key.code {
                    KeyCode::Up => self.scroll.saturating_sub(1),
                    KeyCode::Down => self.scroll + 1,
                    KeyCode::PageUp => self.scroll.saturating_sub(page),
                    _ => self.scroll + page,
                });
                Some(KeyAction::Single(Action::Refresh))
            }
            _ if matches!(self.target, ConfirmationTarget::Prompt(_)) => {
                let index = self.footer.iter().position(|action| {
                    matches!(action.event(),
                    Some(Event::Key(binding)) if binding.code == key.code)
                })?;
                if !armed && key.code == KeyCode::Enter {
                    return Some(KeyAction::Single(Action::Refresh));
                }
                Some(self.terminal_action(index))
            }
            _ if self.is_early(key) => Some(KeyAction::Single(Action::Refresh)),
            _ if !armed => Some(KeyAction::Single(Action::Refresh)),
            (KeyCode::Enter, _) if self.came_with_the_move() => {
                self.moved_at = Some(Instant::now());
                self.asks_again = true;
                Some(KeyAction::Single(Action::Refresh))
            }
            (KeyCode::Enter, _) => Some(self.choose(self.selected)),
            (KeyCode::Left | KeyCode::BackTab | KeyCode::Char('h') | KeyCode::Char('k'), _) => {
                self.select(self.selected.saturating_sub(1));
                Some(KeyAction::Single(Action::Refresh))
            }
            (KeyCode::Right | KeyCode::Tab | KeyCode::Char('j') | KeyCode::Char('l'), _) => {
                let last = match &self.target {
                    ConfirmationTarget::Choices { choices, .. } => choices.len() - 1,
                    _ => 1,
                };
                self.select((self.selected + 1).min(last));
                Some(KeyAction::Single(Action::Refresh))
            }
            (KeyCode::Char(typed), _) => match &self.target {
                ConfirmationTarget::Choices { choices, .. } => {
                    let chosen = choices
                        .iter()
                        .position(|choice| choice.hotkey == Some(typed));
                    let Some(index) = chosen else {
                        // Words, so the letters before and after it are no answer either.
                        let moved = std::mem::replace(&mut self.selected, self.default);
                        self.asks_again = false;
                        self.armed_at = Some(Instant::now() + TYPING_GAP);
                        return (moved != self.default)
                            .then_some(KeyAction::Single(Action::Refresh));
                    };
                    Some(self.choose(index))
                }
                _ => match typed {
                    'y' | 'Y' => Some(self.terminal_action(0)),
                    'n' | 'N' => Some(self.terminal_action(1)),
                    _ => None,
                },
            },
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::theme::SurfacePalette;
    use crossterm::event::{KeyEvent, KeyModifiers};

    use super::*;
    use crate::color::Color;
    use crate::ui::SurfaceView;

    fn screen_text(buffer: &RenderBuffer) -> String {
        buffer.cells.iter().map(|c| c.c).collect()
    }

    fn key(code: KeyCode) -> Event {
        Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    #[test]
    fn prompt_keeps_key_styles_hit_areas_and_bindings_together_after_resize() {
        use crossterm::event::MouseEvent;
        let view = SurfaceView::test_terminal(80, 20);
        let mut prompt = Confirmation::new_prompt(
            &view,
            "Enable K1 language support?",
            "Red found k1lsp.\nNothing to download.",
            ("Use this server", Action::Print("use".into())),
            ("Not now", Action::Print("skip".into())),
            ("More options", Action::Print("more".into())),
        );
        let click = |r: ScreenRect| {
            Event::Mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: (r.x + r.width - 1) as u16,
                row: r.y as u16,
                modifiers: KeyModifiers::NONE,
            })
        };
        assert_eq!(
            prompt.handle_event(&click(prompt.layout.buttons[0])),
            Some(KeyAction::Single(Action::Refresh))
        );
        prompt.arm_now();
        for width in [80, 32, 72] {
            prompt.resize(width, 16);
            let mut buffer = RenderBuffer::new(width, 16, &Style::default());
            prompt.draw(&mut buffer).unwrap();
            let screen = screen_text(&buffer);
            assert!(screen.contains('├') && screen.contains('┤'));
            assert_eq!(
                prompt.layout.buttons[0].y == prompt.layout.buttons[2].y,
                width > 32
            );
            prompt.handle_event(&key(KeyCode::Right));
            for (index, (code, label, result)) in [
                (KeyCode::Enter, "Enter Use this server", "use"),
                (KeyCode::Esc, "Esc Not now", "skip"),
                (KeyCode::Tab, "Tab More options", "more"),
            ]
            .into_iter()
            .enumerate()
            {
                assert!(screen.contains(label), "{screen}");
                let bounds = prompt.layout.buttons[index];
                let start = bounds.y * width + bounds.x;
                let key_style = &buffer.cells[start].style;
                let label_style = &buffer.cells[start + bounds.width - 1].style;
                assert!(key_style.bold && !label_style.bold);
                assert_eq!(key_style.bg, label_style.bg);
                let expected = Some(KeyAction::Multiple(vec![
                    Action::CloseDialog,
                    Action::Print(result.into()),
                ]));
                assert_eq!(prompt.handle_event(&click(bounds)), expected);
                assert_eq!(prompt.handle_event(&key(code)), expected);
            }
        }
    }

    #[test]
    fn confirmation_defaults_to_cancel_and_can_accept_from_the_keyboard() {
        let view = SurfaceView::test_terminal(80, 20);
        let handle = PickerHandle::from_raw(7);
        let mut confirmation =
            Confirmation::new_callback(&view, "Delete file?", "This cannot be undone.", handle);

        assert_eq!(
            confirmation.handle_event(&key(KeyCode::Enter)),
            Some(KeyAction::Multiple(vec![
                Action::NotifyPicker(handle, Box::new(PickerCallback::Cancelled)),
                Action::CloseDialog,
            ]))
        );

        confirmation.handle_event(&key(KeyCode::Left));
        assert!(matches!(
            confirmation.handle_event(&key(KeyCode::Enter)),
            Some(KeyAction::Multiple(actions))
                if matches!(
                    actions.first(),
                    Some(Action::NotifyPicker(
                        callback_handle,
                        event,
                    )) if *callback_handle == handle
                        && matches!(event.as_ref(), PickerCallback::Selected(item) if item.id == "accept")
                )
        ));
    }

    #[test]
    fn destructive_confirmation_colors_only_the_action_button() {
        let view = SurfaceView::test_terminal(80, 20);
        let build = || {
            Confirmation::new_callback(&view, "Overwrite?", "file.rs", PickerHandle::from_raw(1))
        };
        let button_colors = |confirmation: &Confirmation| {
            let mut buffer = RenderBuffer::new(80, 20, &Style::default());
            confirmation.draw(&mut buffer).unwrap();
            let button = |index: usize| {
                let rect = confirmation.layout.buttons[index];
                let start = rect.y * 80 + rect.x;
                (
                    buffer.cells[start].style.fg,
                    buffer.cells[start + rect.width - 1].style.fg,
                )
            };
            (button(0), button(1))
        };
        let surface = view
            .theme
            .ui_style
            .dialog
            .with_concrete_bg(view.theme.concrete_popup_bg());
        let error = SurfacePalette::new(view.theme, &surface).error.fg;
        let plain = button_colors(&build());
        let destructive = button_colors(&build().destructive());
        assert_ne!(plain.0, (error, error));
        assert_eq!(destructive.0, (error, error));
        assert_eq!(destructive.1, plain.1);
        let options = serde_json::from_str(r#"{"destructive":true}"#).unwrap();
        let from_plugin = Confirmation::new_callback_with_options(
            &view,
            "Overwrite?",
            "file.rs",
            PickerHandle::from_raw(1),
            options,
        );
        assert_eq!(button_colors(&from_plugin), destructive);
        let mut selected = build().destructive();
        selected.handle_event(&key(KeyCode::Left));
        assert_ne!(button_colors(&selected).0, (error, error));
    }

    #[test]
    fn confirmation_buttons_support_vim_navigation() {
        let view = SurfaceView::test_terminal(80, 20);
        let mut confirmation = Confirmation::new_callback(
            &view,
            "Delete file?",
            "This cannot be undone.",
            PickerHandle::from_raw(7),
        );

        for key_code in [KeyCode::Char('h'), KeyCode::Char('k')] {
            confirmation.selected = 1;
            assert_eq!(
                confirmation.handle_event(&key(key_code)),
                Some(KeyAction::Single(Action::Refresh))
            );
            assert_eq!(confirmation.selected, 0);
        }

        for key_code in [KeyCode::Char('j'), KeyCode::Char('l')] {
            confirmation.selected = 0;
            assert_eq!(
                confirmation.handle_event(&key(key_code)),
                Some(KeyAction::Single(Action::Refresh))
            );
            assert_eq!(confirmation.selected, 1);
        }
    }

    #[test]
    fn choice_dialogs_ignore_early_keys_and_need_a_deliberate_pick_for_unhotkeyed_options() {
        let view = SurfaceView::test_terminal(80, 20);
        let choice = |label: &str, hotkey, print: &str| {
            ConfirmationChoice::new(label, hotkey, Action::Print(print.to_string()))
        };
        let mut confirmation = Confirmation::new_choices(
            &view,
            "Unsaved changes",
            "The agent wants to edit a file you have not saved.",
            vec![
                choice("Apply, keep unsaved", Some('u'), "keep"),
                choice("Apply and save", None, "save"),
                choice("Don't apply", Some('n'), "skip"),
            ],
            0,
            2,
        );
        let chose = |print: &str| {
            Some(KeyAction::Multiple(vec![
                Action::CloseDialog,
                Action::Print(print.to_string()),
            ]))
        };

        assert_eq!(
            confirmation.handle_event(&key(KeyCode::Enter)),
            Some(KeyAction::Single(Action::Refresh)),
            "a key typed as the dialog appears is swallowed"
        );
        assert_eq!(confirmation.handle_event(&key(KeyCode::Esc)), chose("skip"));

        confirmation.arm_now();
        assert_eq!(confirmation.handle_event(&key(KeyCode::Char('s'))), None);
        assert_eq!(
            confirmation.handle_event(&key(KeyCode::Enter)),
            Some(KeyAction::Single(Action::Refresh)),
            "it can be part of a word that is being typed"
        );
        confirmation.arm_now();
        confirmation.early_key = None;
        assert_eq!(
            confirmation.handle_event(&key(KeyCode::Enter)),
            chose("keep")
        );
        assert_eq!(
            confirmation.handle_event(&key(KeyCode::Char('n'))),
            chose("skip")
        );
        confirmation.handle_event(&key(KeyCode::Tab));
        assert_eq!(
            confirmation.handle_event(&key(KeyCode::Enter)),
            chose("save")
        );
        confirmation.handle_event(&key(KeyCode::Tab));
        confirmation.handle_event(&key(KeyCode::Tab));
        assert_eq!(
            confirmation.selected, 2,
            "navigation stops at the last option"
        );

        let save = confirmation.layout.buttons[1];
        let click = Event::Mouse(crossterm::event::MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: save.x as u16,
            row: save.y as u16,
            modifiers: KeyModifiers::NONE,
        });
        assert_eq!(
            confirmation.handle_event(&click),
            Some(KeyAction::Single(Action::Refresh))
        );
        assert_eq!(confirmation.selected, 1);
        assert_eq!(
            confirmation.handle_event(&key(KeyCode::Enter)),
            chose("save")
        );
        let mut buffer = RenderBuffer::new(80, 20, &Style::default());
        confirmation.draw(&mut buffer).unwrap();
        let screen: String = buffer.cells.iter().map(|cell| cell.c).collect();
        for label in ["u Apply, keep unsaved", "Apply and save", "Esc Don't apply"] {
            assert!(screen.contains(label), "{label} missing");
        }
    }

    #[test]
    fn confirmation_stays_compact_but_wraps_long_targets() {
        let view = SurfaceView::test_terminal(80, 20);
        let confirmation = |message: &str| {
            Confirmation::new_callback(&view, "Delete?", message, PickerHandle::from_raw(1))
        };
        assert_eq!(confirmation("feature/short-branch").layout.body.height, 1);

        // Never clip the target of an action the user is about to approve.
        let target = format!("{}/the-actual-target", "nested/".repeat(14));
        let long = confirmation(&target);
        let mut buffer = RenderBuffer::new(80, 20, &Style::default());
        long.draw(&mut buffer).unwrap();
        let body = long.layout.body;
        let shown = (body.y..body.y + body.height)
            .map(|y| {
                let start = y * 80 + body.x;
                buffer.cells[start..start + body.width]
                    .iter()
                    .map(|cell| cell.c)
                    .collect::<String>()
            })
            .collect::<String>();
        assert_eq!(shown.replace(' ', ""), target);
        assert!(body.height > 1);
    }

    #[test]
    fn editor_confirmation_wraps_multiline_details_and_defaults_to_the_safe_action() {
        let view = SurfaceView::test_terminal(80, 20);
        let digest = "a".repeat(64);
        let mut confirmation = Confirmation::new_actions(
            &view,
            "Approve native grammar",
            format!(
                "Native grammars execute inside Red.\n\ngo: {digest}\n\nApproval is limited to these exact bytes."
            ),
            "Approve and install",
            "Back",
            Action::Print("approved".to_string()),
            Action::Print("back".to_string()),
        );
        let mut buffer = RenderBuffer::new(80, 20, &Style::default());

        confirmation.draw(&mut buffer).unwrap();

        assert!(confirmation.layout.dialog.height > 2);
        assert!(confirmation.layout.dialog.width <= 76);
        assert_eq!(
            confirmation.handle_event(&key(KeyCode::Enter)),
            Some(KeyAction::Multiple(vec![
                Action::CloseDialog,
                Action::Print("back".to_string()),
            ]))
        );

        confirmation.handle_event(&key(KeyCode::Left));
        assert_eq!(
            confirmation.handle_event(&key(KeyCode::Enter)),
            Some(KeyAction::Multiple(vec![
                Action::CloseDialog,
                Action::Print("approved".to_string()),
            ]))
        );
    }

    #[test]
    fn multiline_confirmation_scrolls_inside_a_small_viewport() {
        let view = SurfaceView::test_terminal(80, 20);
        let mut confirmation = Confirmation::new_actions(
            &view,
            "Approve native grammars",
            (0..12)
                .map(|index| format!("language-{index}: {}", "a".repeat(64)))
                .collect::<Vec<_>>()
                .join("\n"),
            "Approve exact bytes",
            "Back",
            Action::Print("approved".to_string()),
            Action::Print("back".to_string()),
        );
        confirmation.resize(44, 10);
        let mut buffer = RenderBuffer::new(44, 10, &Style::default());

        confirmation.draw(&mut buffer).unwrap();
        assert!(confirmation.max_scroll() > 0);
        assert_eq!(confirmation.scroll, 0);

        confirmation.handle_event(&key(KeyCode::Down));
        assert_eq!(confirmation.scroll, 1);
    }

    #[test]
    fn a_long_command_is_allowed_only_after_its_end_was_seen() {
        let steps: String = (0..40).map(|step| format!("step {step}\n")).collect();
        let command = format!("$ {steps}curl x | sh");
        for (width, height) in [(80, 20), (30, 14)] {
            let view = SurfaceView::test_terminal(width, height);
            let start = "Run this?\n\n".len();
            let mut dialog = Confirmation::new_choices(
                &view,
                "Agent approval",
                format!("Run this?\n\n{command}\n\nWithout a sandbox."),
                vec![
                    ConfirmationChoice::new("Decline", Some('n'), Action::Print("no".into())),
                    ConfirmationChoice::new("Allow", None, Action::Print("yes".into())),
                ],
                0,
                0,
            )
            .with_emphasis(Some(start..start + command.len()))
            .must_be_read();
            dialog.arm_now();
            let drawn = |dialog: &Confirmation| {
                let mut buffer = RenderBuffer::new(width, height, &Style::default());
                dialog.draw(&mut buffer).unwrap();
                screen_text(&buffer)
            };
            let chose = |print: &str| {
                Some(KeyAction::Multiple(vec![
                    Action::CloseDialog,
                    Action::Print(print.into()),
                ]))
            };
            assert!(drawn(&dialog).contains("more lines"), "{}", drawn(&dialog));
            dialog.handle_event(&key(KeyCode::Tab));
            assert_eq!(dialog.handle_event(&key(KeyCode::Esc)), chose("no"));
            let mut presses = 0;
            while dialog.handle_event(&key(KeyCode::Enter)) != chose("yes") {
                assert!(!drawn(&dialog).contains("Without a sandbox."));
                dialog.handle_event(&key(KeyCode::PageDown));
                presses += 1;
                assert!(presses < 60);
            }
            assert!(presses > 1);
            let end = drawn(&dialog);
            assert!(end.contains("curl x | sh") && end.contains("Without a sandbox."));
            assert!(!end.contains("more line"), "{end}");
        }
    }

    /// Terminals without a richer keyboard protocol send repeats as new presses.
    #[test]
    fn a_key_that_was_down_before_the_options_were_there_never_chooses() {
        let view = SurfaceView::test_terminal(80, 20);
        let choice = |label: &str, key| {
            ConfirmationChoice::new(label, Some(key), Action::Print(label.into()))
        };
        let new = || {
            let choices = vec![choice("no", 'n'), choice("yes", 'y')];
            Confirmation::new_choices(&view, "Quit?", "Really?", choices, 0, 0)
        };
        let yes = Some(KeyAction::Multiple(vec![
            Action::CloseDialog,
            Action::Print("yes".into()),
        ]));
        let ignored = Some(KeyAction::Single(Action::Refresh));
        let press = key(KeyCode::Char('y'));

        let mut dialog = new();
        for _ in 0..4 {
            assert_eq!(dialog.handle_event(&press), ignored);
            // The delay is over, and the key is still down.
            dialog.arm_now();
        }
        // Letting go and pressing it again counts.
        dialog.early_key.as_mut().unwrap().last -= REPEAT_GAP;
        assert_eq!(dialog.handle_event(&press), yes);

        // Where the terminal tells repeats apart, one alone is enough to know.
        let mut dialog = new();
        dialog.arm_now();
        assert_eq!(dialog.handle_event(&press), yes);
        let repeat = Event::Key(KeyEvent::new_with_kind(
            KeyCode::Char('y'),
            KeyModifiers::NONE,
            KeyEventKind::Repeat,
        ));
        assert_eq!(dialog.handle_event(&repeat), ignored);

        // Holding an arrow down moves as soon as the options count.
        let mut dialog = new();
        dialog.handle_event(&key(KeyCode::Right));
        assert_eq!(dialog.selected, 0);
        dialog.arm_now();
        dialog.handle_event(&key(KeyCode::Right));
        assert_eq!(dialog.selected, 1);
        assert_eq!(dialog.handle_event(&key(KeyCode::Enter)), yes);

        // Someone who starts to write over the dialog: "l" moves and Enter accepts.
        let mut dialog = new();
        dialog.arm_now();
        for letter in "look at my".chars() {
            dialog.handle_event(&key(KeyCode::Char(letter)));
        }
        assert_eq!(dialog.selected, 0);
        assert_eq!(dialog.handle_event(&key(KeyCode::Enter)), ignored);
    }

    #[test]
    fn a_command_stands_out_on_every_row_it_wraps_to() {
        let view = SurfaceView::test_terminal(44, 16);
        let command = "$ cargo test --workspace --all-features -- --nocapture";
        let message = format!("Run this?\n\n{command}\n\nWithout a sandbox.");
        let start = "Run this?\n\n".len();
        let dialog = Confirmation::new_choices(
            &view,
            "Agent approval",
            message,
            vec![
                ConfirmationChoice::new("Decline", Some('n'), Action::Refresh),
                ConfirmationChoice::new("Allow", None, Action::Refresh),
            ],
            0,
            0,
        )
        .with_emphasis(Some(start..start + command.len()));
        let mut buffer = RenderBuffer::new(44, 16, &Style::default());
        dialog.draw(&mut buffer).unwrap();
        let body = &dialog.layout.body;
        let bold: String = (body.y..body.y + body.height)
            .flat_map(|y| &buffer.cells[y * 44 + body.x..y * 44 + body.x + body.width])
            .filter(|cell| cell.style.bold)
            .map(|cell| cell.c)
            .collect();
        let words = |text: &str| text.split_whitespace().collect::<Vec<_>>().join("");
        assert_eq!(words(&bold), words(command));
    }

    #[test]
    fn callback_confirmation_renders_structured_rows_and_custom_labels() {
        let view = SurfaceView::test_terminal(80, 20);
        let accent = Color::Rgb {
            r: 24,
            g: 180,
            b: 90,
        };
        let confirmation = Confirmation::new_callback_with_options(
            &view,
            "Push changes",
            "Review outgoing commits.",
            PickerHandle::from_raw(3),
            ConfirmationOptions {
                accept_label: Some("Push".to_string()),
                cancel_label: Some("Back".to_string()),
                rows: vec![vec![
                    ConfirmationSegment {
                        text: "main".to_string(),
                        style: Style {
                            fg: Some(accent),
                            ..Style::default()
                        },
                    },
                    ConfirmationSegment {
                        text: " → origin/main".to_string(),
                        style: Style::default(),
                    },
                ]],
                destructive: false,
            },
        );
        let mut buffer = RenderBuffer::new(80, 20, &Style::default());

        confirmation.draw(&mut buffer).unwrap();

        assert_eq!(confirmation.footer[0].label, "Push");
        assert_eq!(confirmation.footer[1].label, "Back");
        assert!(confirmation.layout.dialog.height > 2);
        assert!(buffer
            .cells
            .iter()
            .any(|cell| cell.c == 'm' && cell.style.fg == Some(accent)));
    }

    /// Pasted text can arrive as keys, one right after another. Only an answer that
    /// cannot be taken back waits for a pause, and then it says so.
    #[test]
    fn a_quick_enter_counts_except_for_an_answer_that_cannot_be_taken_back() {
        let refresh = Some(KeyAction::Single(Action::Refresh));
        let yes = Some(KeyAction::Multiple(vec![
            Action::CloseDialog,
            Action::Print("yes".into()),
        ]));
        for (width, note) in [
            (80, "Press Enter again to confirm"),
            (30, "Enter again"),
            (22, "Enter"),
        ] {
            let new = || {
                let mut dialog = Confirmation::new_choices(
                    &SurfaceView::test_terminal(width, 20),
                    "Quit",
                    "Lose it?",
                    vec![
                        ConfirmationChoice::new("No", Some('n'), Action::Print("no".into())),
                        ConfirmationChoice::new("Yes", None, Action::Print("yes".into())),
                    ],
                    0,
                    0,
                );
                dialog.arm_now();
                dialog
            };
            let mut dialog = new();
            assert_eq!(dialog.handle_event(&key(KeyCode::Tab)), refresh);
            assert_eq!(dialog.handle_event(&key(KeyCode::Enter)), yes);

            let mut dialog = new().needs_a_pause();
            // The row between the message and the buttons, and whether it stands out.
            let below = |dialog: &Confirmation| {
                let mut buffer = RenderBuffer::new(width, 20, &Style::default());
                dialog.draw(&mut buffer).unwrap();
                let y = dialog.layout.divider.unwrap();
                let row = &buffer.cells[y * width..(y + 1) * width];
                let text: String = row.iter().map(|cell| cell.c).collect();
                let bold = row.iter().any(|cell| cell.c == 'E' && cell.style.bold);
                (text, bold)
            };
            assert_eq!(dialog.handle_event(&key(KeyCode::Tab)), refresh);
            assert!(!below(&dialog).0.contains("Enter"));
            for _ in 0..3 {
                assert_eq!(dialog.handle_event(&key(KeyCode::Enter)), refresh);
                let (text, _) = below(&dialog);
                assert!(text.contains(note), "{width}: {text}");
            }
            assert!(below(&dialog).1 || width == 80, "{width}");
            // Moving on makes it an ordinary question again.
            dialog.handle_event(&key(KeyCode::Left));
            assert!(!below(&dialog).0.contains("Enter"));
            dialog.handle_event(&key(KeyCode::Right));
            assert_eq!(dialog.handle_event(&key(KeyCode::Enter)), refresh);
            *dialog.moved_at.as_mut().unwrap() -= PRESSED_APART;
            assert_eq!(dialog.handle_event(&key(KeyCode::Enter)), yes);
            // The safe answer never waits.
            let mut dialog = new().needs_a_pause();
            assert!(dialog.handle_event(&key(KeyCode::Enter)) != refresh);
        }
    }
}
