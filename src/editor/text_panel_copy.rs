//! Copies from text panels, and the notices that confirm them.

use super::*;

#[cfg(test)]
mod tests;

impl Editor {
    pub(super) fn copy_text_panel_selection(&mut self, selection: TextPanelYank) {
        let amount = selection.describe();
        let content = if selection.linewise {
            Content::linewise(selection.text)
        } else {
            Content::charwise(selection.text)
        };
        self.copy_focused_text_panel(content, &amount);
    }

    pub(super) fn copy_focused_text_panel(&mut self, content: Content, what: &str) {
        if let Some(panel_id) = self.panel_manager.focused_panel_id().map(str::to_owned) {
            self.copy_from_text_panel(&panel_id, content, what);
        }
    }

    /// Copies as a yank does, then says so in the panel. `what` completes "Copied …".
    pub(super) fn copy_from_text_panel(&mut self, panel_id: &str, content: Content, what: &str) {
        // A failed delivery leaves its reason here, usually for the message row.
        self.clipboard_notice = None;
        self.set_default_register(content);
        let notice = match self.clipboard_notice.take() {
            Some(reason) => TextPanelNotice::failed(reason),
            None => TextPanelNotice::copied(what),
        };
        self.show_text_panel_notice(panel_id, notice);
    }

    /// A detached client learns only after the copy that it could not be delivered.
    /// Correct the panel that announced it; other copies report on the message row.
    pub(super) fn show_clipboard_failure(&mut self, reason: String) {
        let panel_id = self
            .panel_manager
            .panel_with_copy_notice()
            .map(str::to_owned);
        match panel_id {
            Some(panel_id) => {
                self.show_text_panel_notice(&panel_id, TextPanelNotice::failed(reason));
            }
            None => self.set_quiet_message(Some(reason)),
        }
    }

    pub(super) fn show_focused_text_panel_notice(&mut self, notice: TextPanelNotice) {
        if let Some(panel_id) = self.panel_manager.focused_panel_id().map(str::to_owned) {
            self.show_text_panel_notice(&panel_id, notice);
        }
    }

    /// Shows a notice in its panel, where it replaces the message row. That row still
    /// takes over when the panel is out of sight or too narrow for the whole text.
    pub(super) fn show_text_panel_notice(&mut self, panel_id: &str, notice: TextPanelNotice) {
        let message = notice.text().to_owned();
        let terminal_size = (usize::from(self.size.0), usize::from(self.size.1));
        let readable = self.panel_manager.show_text_panel_notice(
            panel_id,
            notice,
            terminal_size,
            Instant::now(),
        ) && !self.workspace_manager.is_active();
        self.set_quiet_message(None);
        // Running the action of this key or click clears the message row once more,
        // so leave the message for the render that follows.
        self.clipboard_notice = (!readable).then_some(message);
    }
}
