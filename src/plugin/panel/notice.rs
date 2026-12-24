//! A short confirmation inside a text panel, such as "Copied 3 lines".
//!
//! [`PanelManager`] holds at most one notice. It paints over a row that the panel
//! already has, so nothing else in the panel moves while it comes and goes.

use std::time::Duration;

use super::*;
use crate::unicode_utils::{truncate_display_width_with_marker, TruncationSide};

#[cfg(test)]
mod tests;

/// How long a notice stays when nobody types.
const NOTICE_DURATION: Duration = Duration::from_secs(3);
/// A key press cannot hide a notice sooner than this, or typing right after a
/// copy would hide it unseen.
const NOTICE_MINIMUM: Duration = Duration::from_secs(1);
/// Blank columns between the status text and a notice on the same row.
const STATUS_GAP: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NoticeKind {
    Copied,
    Info,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TextPanelNotice {
    text: String,
    kind: NoticeKind,
}

impl TextPanelNotice {
    /// Confirms a copy, for example `copied("answer")`.
    pub(crate) fn copied(what: &str) -> Self {
        Self {
            text: format!("Copied {what}"),
            kind: NoticeKind::Copied,
        }
    }

    pub(crate) fn info(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            kind: NoticeKind::Info,
        }
    }

    pub(crate) fn failed(reason: impl Into<String>) -> Self {
        Self {
            text: crate::notification::single_line(&reason.into()),
            kind: NoticeKind::Failed,
        }
    }

    pub(crate) fn text(&self) -> &str {
        &self.text
    }
}

impl TextPanelYank {
    /// Names the copied amount: lines when there are several, otherwise characters.
    pub(crate) fn describe(&self) -> String {
        let count = |amount: usize, unit: &str| {
            let plural = if amount == 1 { "" } else { "s" };
            format!("{amount} {unit}{plural}")
        };
        let lines = self.text.lines().count().max(1);
        if self.linewise || lines > 1 {
            count(lines, "line")
        } else {
            count(self.text.graphemes(true).count(), "character")
        }
    }
}

/// The notice on display and the time at which it goes away.
#[derive(Debug)]
pub(super) struct ShownNotice {
    panel_id: String,
    notice: TextPanelNotice,
    shown_at: Instant,
    until: Instant,
}

impl PanelManager {
    /// Shows `notice` in place of an earlier one. Returns whether its whole text can
    /// be read in the panel; if not, the caller has to show it elsewhere too.
    pub(crate) fn show_text_panel_notice(
        &mut self,
        panel_id: &str,
        notice: TextPanelNotice,
        (terminal_width, terminal_height): (usize, usize),
        now: Instant,
    ) -> bool {
        self.notice = None;
        let Some(placement) = self
            .panel_placements(terminal_width, terminal_height)
            .into_iter()
            .find(|placement| placement.id == panel_id)
        else {
            return false;
        };
        let Some(row) = self
            .text_panels
            .get(panel_id)
            .and_then(|panel| NoticeRow::find(panel, placement.width, placement.height))
        else {
            return false;
        };
        let fits = display_width(&notice.text) <= row.text_width(placement.width);
        self.notice = Some(ShownNotice {
            panel_id: panel_id.to_string(),
            notice,
            shown_at: now,
            until: now + NOTICE_DURATION,
        });
        fits
    }

    /// The panel that currently claims a copy succeeded. A detached client reports
    /// a failed delivery only after the copy was announced.
    pub(crate) fn panel_with_copy_notice(&self) -> Option<&str> {
        self.notice
            .as_ref()
            .filter(|shown| shown.notice.kind == NoticeKind::Copied)
            .map(|shown| shown.panel_id.as_str())
    }

    /// Lets a key press end the notice early. [`Self::poll_text_panel_notice`] then
    /// removes it, because a key alone may not repaint the panel.
    pub(crate) fn dismiss_text_panel_notice(&mut self, now: Instant) {
        if let Some(shown) = &mut self.notice {
            shown.until = shown.until.min(now.max(shown.shown_at + NOTICE_MINIMUM));
        }
    }

    /// Removes a notice whose time is up. Returns true when the screen needs a repaint.
    pub(crate) fn poll_text_panel_notice(&mut self, now: Instant) -> bool {
        self.notice.take_if(|shown| now >= shown.until).is_some()
    }

    /// Paints the notice, if any, over the panel that was just rendered.
    pub(super) fn render_notice(
        &self,
        buffer: &mut RenderBuffer,
        panel: &TextPanel,
        placement: &PanelPlacement,
        theme: &Theme,
    ) {
        let Some(shown) = self
            .notice
            .as_ref()
            .filter(|shown| shown.panel_id == panel.id)
        else {
            return;
        };
        let Some(row) = NoticeRow::find(panel, placement.width, placement.height) else {
            return;
        };
        let palette = text_panel_palette(theme, &panel.config);
        let style = match shown.notice.kind {
            NoticeKind::Copied => &palette.success,
            NoticeKind::Info => &palette.accent,
            NoticeKind::Failed => &palette.error,
        };
        let metrics = TextPanelContentMetrics::new(placement.width);
        let text = truncate_display_width_with_marker(
            &shown.notice.text,
            row.text_width(placement.width),
            "…",
            TruncationSide::Right,
        );
        let left = metrics.x(placement.x);
        let y = placement.y + row.offset();
        let text = match row {
            NoticeRow::Separator(_) => format!(" {text} "),
            NoticeRow::Status(_) => text,
        };
        let start = metrics.width.saturating_sub(display_width(&text));
        let status = text_panel_status_text(panel);
        if status.is_some_and(|status| status.width(&palette) + STATUS_GAP > start) {
            buffer.set_text(left, y, &" ".repeat(metrics.width), &palette.surface);
        }
        buffer.set_text(left + start, y, &text, style);
    }
}

/// The row that lends its right end to a notice, counted from the panel's top.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NoticeRow {
    Status(usize),
    /// The line above the prompt or, in a panel without one, below the title.
    Separator(usize),
}

impl NoticeRow {
    fn find(panel: &TextPanel, width: usize, height: usize) -> Option<Self> {
        let composer_height = panel.composer_height(height, width);
        let row = if panel.status.is_some() {
            Self::Status(
                height
                    .checked_sub(composer_height + panel.action_footer_height())?
                    .checked_sub(1)?,
            )
        } else if composer_height > 0 {
            Self::Separator(height - composer_height)
        } else {
            Self::Separator(text_panel_header_rows(&panel.config).checked_sub(1)?)
        };
        (row.offset() < height).then_some(row)
    }

    fn offset(self) -> usize {
        match self {
            Self::Status(offset) | Self::Separator(offset) => offset,
        }
    }

    /// Columns available for text. A separator keeps a space at either side of it.
    fn text_width(self, panel_width: usize) -> usize {
        let width = TextPanelContentMetrics::new(panel_width).width;
        match self {
            Self::Status(_) => width,
            Self::Separator(_) => width.saturating_sub(2),
        }
    }
}
