//! Modal notice for a command that could not open its interface.
//!
//! It takes the place of the missing interface: keys typed for a picker that never opened stay
//! here instead of running as editor commands, until Escape returns to the editor.

use super::{
    dialog::{Dialog, SurfaceRole},
    Component, SurfaceSource, UiAction,
};
use crate::{theme::Theme, ui::RenderBuffer, unicode_utils::display_width};

const MAX_WIDTH: usize = 64;

pub(crate) struct UnavailableNotice {
    reason: String,
    lines: Vec<String>,
    theme: Theme,
    dialog: Dialog,
}

impl UnavailableNotice {
    pub(crate) fn new(host: &(impl SurfaceSource + ?Sized), reason: impl Into<String>) -> Self {
        let view = host.surface_view();
        let title = Some("Command unavailable".to_string());
        let mut notice = Self {
            reason: reason.into(),
            lines: Vec::new(),
            theme: view.theme.clone(),
            dialog: Dialog::new(title, 0, 0, 0, 0, SurfaceRole::Dialog),
        };
        notice.dialog.set_actions(notice.surface_actions());
        notice.reflow(view.width, view.height);
        notice
    }

    fn reflow(&mut self, viewport_width: usize, viewport_height: usize) {
        let limit = viewport_width.saturating_sub(2).clamp(1, MAX_WIDTH);
        self.lines = self
            .reason
            .lines()
            .flat_map(|line| textwrap::wrap(line, limit))
            .map(|line| line.into_owned())
            .collect();
        let title = self.dialog.title().map_or(0, display_width) + 2;
        let width = self.lines.iter().map(|line| display_width(line)).max();
        let width = width.unwrap_or(0).max(title).min(limit);
        // One empty row separates the text from the footer.
        let height = (self.lines.len() + 2).min(viewport_height.saturating_sub(2));
        self.dialog.place(
            viewport_width.saturating_sub(width + 2) / 2,
            viewport_height.saturating_sub(height + 2) / 2,
            width,
            height,
        );
    }
}

impl Component for UnavailableNotice {
    fn shortcut_context(&self) -> &str {
        self.dialog.title().unwrap_or("Dialog")
    }

    fn surface_actions(&self) -> Vec<UiAction> {
        vec![UiAction::new("close", "Esc", "close")]
    }

    fn resize(&mut self, viewport_width: usize, viewport_height: usize) -> bool {
        self.reflow(viewport_width, viewport_height);
        true
    }

    fn set_theme(&mut self, theme: &Theme) {
        self.theme = theme.clone();
    }

    fn draw(&self, buffer: &mut RenderBuffer) -> anyhow::Result<()> {
        self.dialog.draw(buffer, &self.theme);
        let style = self
            .theme
            .ui_style
            .dialog
            .with_concrete_bg(self.theme.concrete_popup_bg());
        let rows = self.dialog.height.saturating_sub(1);
        for (row, line) in self.lines.iter().take(rows).enumerate() {
            buffer.set_text(self.dialog.x + 1, self.dialog.y + 1 + row, line, &style);
        }
        Ok(())
    }
}
