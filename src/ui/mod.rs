//! Modal terminal UI components hosted above the editor and plugin surfaces.
//!
//! [`Component`] defines drawing, event handling, resizing, theme updates, cursor
//! placement, and optional passthrough for one active dialog-like surface. Components
//! return editor [`KeyAction`] values instead of mutating the
//! editor directly. Sensitive components must report their input status so tracing and
//! logging do not serialize secrets.

mod action_bar;
mod agent_composer;
mod completion;
mod confirmation;
mod copilot_signin;
mod diagnostic_info;
mod dialog;
pub(crate) mod draft_images;
mod file_picker;
mod geometry;
pub(crate) mod guide;
pub(crate) mod guide_arrows;
pub(crate) mod guide_light;
mod hover_info;
pub(crate) use hover_info::{HoverAction, HoverFocus};
mod icons;
mod info;
mod inline_assist;
mod inline_history;
mod input_prompt;
mod keyboard_shortcuts;
mod keymap_hints;
mod learn;
mod list;
pub(crate) mod markdown;
mod messages;
mod picker;
pub(crate) mod text_link;
pub(crate) use picker::{ThemeBrowser, ThemeCatalogEntry, ThemeSettings};
mod picker_items;
mod picker_matching;
pub(crate) mod pictures;
mod pointer;
mod prompt_buffer;
pub mod render_buffer;
pub use render_buffer::RenderBuffer;
mod rich_text;
mod row;
mod selection;
mod shortcut_catalog;
pub(crate) mod signature_help;
mod spinner;
mod statusline_layout;
#[cfg(test)]
mod surface_tests;
mod unavailable;
mod view;
pub(crate) use view::AnchoredView;
pub use view::{PickerSource, PickerView, SurfaceSource, SurfaceView};
mod welcome;
mod whats_new;

pub(crate) use action_bar::ActionMenu;
pub use action_bar::{
    ActionBar, ActionBarLayout, ActionBarRole, ActionBarSpan, ActionMode, ActionPriority, UiAction,
};
pub(crate) use agent_composer::wrap_text;
pub use agent_composer::AgentComposer;
pub use completion::CompletionUI;
pub use confirmation::{
    Confirmation, ConfirmationChoice, ConfirmationOptions, ConfirmationSegment,
};
pub(crate) use copilot_signin::{CopilotSignInDialog, CopilotSignInModel, CopilotSignInPhase};
use crossterm::event::{Event, KeyCode, MouseEvent, MouseEventKind};
pub(crate) use diagnostic_info::diagnostic_color;
pub use diagnostic_info::DiagnosticInfo;
use dialog::Dialog;
pub use file_picker::FilePicker;
pub(crate) use file_picker::FilePickerCache;
pub use geometry::OverlayLayout;
pub(crate) use geometry::ScreenRect;
pub use hover_info::{HoverInfo, HoverInfoFormat};
pub(crate) use icons::IconCatalog;
pub use info::Info;
pub use inline_assist::{InlineAssistPopup, InlineAssistPopupState};
pub(crate) use inline_history::{
    HistoryBlock, HistoryDetail, HistoryRenderCache, HistoryStatus, HistoryTone,
    InlineHistoryPanel, InlineHistoryRow,
};
pub use input_prompt::InputPrompt;
pub(crate) use keyboard_shortcuts::{
    is_keyboard_shortcuts_alias, KeyboardShortcuts, ShortcutEntry, ShortcutEvent,
    ShortcutHelpRegion, ShortcutTarget,
};
pub(crate) use keymap_hints::draw_keymap_hints;
pub(crate) use keymap_hints::KeymapHint;
pub(crate) use learn::{draw_learn_coach, CoachLayout, LearnHub};
use list::List;
pub(crate) use messages::{MessageRow, MessagesPanel, MessagesView};
pub use picker::{
    LegacyPickerOptions, Picker, PickerIcon, PickerItem, PickerItemLayout, PickerOptions,
    PickerPresentation, PickerPreview, PickerUpdate,
};
pub(crate) use picker::{MAX_UNFOCUSED_PREVIEW_BYTES, MIN_HORIZONTAL_PREVIEW_PANE_WIDTH};
pub(crate) use pointer::{RowClicks, DOUBLE_CLICK_INTERVAL, WHEEL_ROWS};
pub(crate) use prompt_buffer::{
    first_prompt_line, normalize_prompt_newlines, PromptBuffer, PromptInput, PromptKeyPolicy,
    PROMPT_MAX_BYTES,
};
pub(crate) use rich_text::paint_rich_text;
pub(crate) use row::{Placeholder, RowStyles, QUERY_MARKER, ROW_PREFIX_WIDTH, SELECTION_MARKER};
pub(crate) use selection::{FollowTailViewport, SelectionViewport};
pub(crate) use shortcut_catalog::{
    common_shortcut_entries, picker_reference_actions, prompt_reference_actions, reference_actions,
    surface_reference_actions,
};
pub(crate) use spinner::{spinner_frame, SPINNER_FRAME_INTERVAL_MS};
pub use statusline_layout::StatuslineLayoutPanel;
pub(crate) use statusline_layout::{statusline_section_icon, statusline_slot_style};
#[cfg(test)]
pub(crate) use text_link::markdown_link_target;
pub(crate) use text_link::{
    annotation_link_destination, parse_source_location, TextPanelFileLocation, TextPanelLink,
    TextPanelLinkTarget,
};
pub(crate) use unavailable::UnavailableNotice;
pub(crate) use welcome::draw_tutorial_coach;
pub use welcome::{TutorialDemoKind, TutorialDemoPanel, WelcomePanel};
pub use whats_new::WhatsNewPanel;

use crate::{
    action::{Action, KeyAction},
    editing::Mode,
    lsp::types::CompletionResponseItem,
    plugin_contract::dialogs::{ComposerHandle, PickerHandle},
    theme::Theme,
};

pub trait Component: Send {
    fn draw(&self, buffer: &mut RenderBuffer) -> anyhow::Result<()>;

    /// Uses the whole terminal's editor area rather than the active split.
    fn uses_full_editor_viewport(&self) -> bool {
        false
    }

    fn is_message_history(&self) -> bool {
        false
    }

    /// Whether this component currently owns a visible keyboard-help context.
    /// Hidden, pass-through popups can leave help with the underlying editor.
    fn has_shortcut_context(&self) -> bool {
        true
    }

    /// User-facing name used by contextual keyboard help.
    fn shortcut_context(&self) -> &str {
        "Dialog"
    }

    /// Snapshot of an inline popup, including an unsent draft, before hiding it.
    fn inline_assist_state(&self) -> Option<InlineAssistPopupState> {
        None
    }

    /// Lets an unsent inline prompt confirm dismissal without replacing its editor.
    fn request_inline_assist_close(&mut self) -> Option<Action> {
        None
    }

    fn is_inline_draft_confirmation(&self) -> bool {
        false
    }

    fn is_inline_history(&self) -> bool {
        false
    }

    /// Stable source annotation owning a full-comment viewer, if any.
    fn inline_comment_id(&self) -> Option<uuid::Uuid> {
        None
    }

    fn scroll_inline_history(&mut self, _delta: isize) -> Option<usize> {
        None
    }

    /// Actions for the surface-local F1 menu. The default keeps passive popups unchanged.
    fn surface_actions(&self) -> Vec<UiAction> {
        Vec::new()
    }

    fn activate_surface_action(&mut self, id: &str) -> Option<KeyAction> {
        let event = self
            .surface_actions()
            .iter()
            .find(|action| action.id == id && action.enabled)?
            .event()?;
        self.handle_event(&event)
    }

    fn tick(&mut self) -> anyhow::Result<bool> {
        Ok(false)
    }

    fn update_picker(&mut self, _id: i32, _update: PickerUpdate) -> bool {
        false
    }

    /// Whether this surface can consume an owned completion update directly.
    fn accepts_completion_updates(&self) -> bool {
        false
    }

    fn update_completion(&mut self, _items: Vec<CompletionResponseItem>, _filter: &str) -> bool {
        false
    }

    /// Selected ordinary completion, if this component owns a completion menu.
    fn selected_completion(&self) -> Option<&CompletionResponseItem> {
        None
    }

    fn picker_id(&self) -> Option<i32> {
        None
    }

    fn picker_handle(&self) -> Option<PickerHandle> {
        None
    }

    fn composer_handle(&self) -> Option<ComposerHandle> {
        None
    }

    /// The prompt for an agent, which takes images besides text.
    fn agent_composer(&self) -> Option<&AgentComposer> {
        None
    }

    fn agent_composer_mut(&mut self) -> Option<&mut AgentComposer> {
        None
    }

    fn resize(&mut self, _viewport_width: usize, _viewport_height: usize) -> bool {
        false
    }

    /// Whether resizing needs a new terminal position from the active cursor.
    fn anchors_to_cursor(&self) -> bool {
        false
    }

    fn update_overlay_layout(&mut self, _layout: OverlayLayout) -> bool {
        false
    }

    fn set_theme(&mut self, _theme: &Theme) {}

    fn set_terminal_appearance(&mut self, _appearance: Option<crate::theme::ThemeMode>) {}

    fn handle_event(&mut self, ev: &Event) -> Option<crate::action::KeyAction> {
        match ev {
            Event::Key(event) => match event.code {
                KeyCode::Esc => Some(KeyAction::Single(Action::CloseDialog)),
                _ => None,
            },
            Event::Mouse(ev) => {
                let MouseEvent { kind, .. } = ev;
                match kind {
                    MouseEventKind::Down(_) => Some(KeyAction::Single(Action::CloseDialog)),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Only language-server hovers participate in preview and focus handling.
    fn lsp_hover(&mut self) -> Option<&mut HoverInfo> {
        None
    }

    fn allows_event_passthrough(&self) -> bool {
        false
    }

    /// Whether this is a completion popup with no selectable item.
    /// Filtering can leave such a popup installed even when it draws nothing.
    fn is_empty_completion(&self) -> bool {
        false
    }

    /// Absolute bounds of an interactive completion popup, including its border.
    fn completion_popup_bounds(&self) -> Option<(usize, usize, usize, usize)> {
        None
    }

    fn is_sensitive_input(&self) -> bool {
        false
    }

    fn cursor_position(&self) -> Option<(usize, usize)> {
        None
    }

    fn cursor_mode(&self) -> Option<Mode> {
        None
    }
}
