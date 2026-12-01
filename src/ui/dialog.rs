//! Interior geometry and chrome for dialog and popup frames. Widgets lend their active theme at draw time.

use crate::{
    theme::{Style, Theme},
    ui::RenderBuffer,
    unicode_utils::{display_width, truncate_display_width},
};

use super::{ActionBar, ScreenRect, UiAction};

pub struct Dialog {
    title: Option<String>,
    header_status: Option<String>,
    actions: Vec<UiAction>,
    action_inset: usize,
    left_aligned_title: bool,
    pub x: usize,
    pub y: usize,
    pub width: usize,
    pub height: usize,
    pub border_style: BorderStyle,
    role: SurfaceRole,
    uniform_background: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BorderStyle {
    Single,
    Rounded,
}

impl BorderStyle {
    /// Returns horizontal, vertical, and the four clockwise frame-corner glyphs.
    #[must_use]
    pub(crate) const fn glyphs(self) -> [char; 6] {
        match self {
            Self::Single => ['─', '│', '┌', '┐', '└', '┘'],
            Self::Rounded => ['─', '│', '╭', '╮', '╰', '╯'],
        }
    }
}

/// Selects the theme-owned styles for a shared dialog or popup surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SurfaceRole {
    Dialog,
    Popup,
}

impl Dialog {
    pub fn new(
        title: Option<String>,
        x: usize,
        y: usize,
        width: usize,
        height: usize,
        border_style: BorderStyle,
        role: SurfaceRole,
    ) -> Self {
        Self {
            title,
            header_status: None,
            actions: Vec::new(),
            action_inset: 0,
            left_aligned_title: false,
            x,
            y,
            width,
            height,
            border_style,
            role,
            uniform_background: false,
        }
    }

    pub(super) fn with_uniform_background(mut self) -> Self {
        self.uniform_background = true;
        self
    }

    pub(super) fn place(&mut self, x: usize, y: usize, width: usize, height: usize) {
        self.x = x;
        self.y = y;
        self.width = width;
        self.height = height;
    }

    pub(super) fn bounds(&self) -> ScreenRect {
        ScreenRect {
            x: self.x,
            y: self.y,
            width: self.width.saturating_add(2),
            height: self.height.saturating_add(2),
        }
    }

    /// Places a modal title inside the left edge of its top border.
    #[must_use]
    pub(crate) const fn with_left_aligned_title(mut self) -> Self {
        self.left_aligned_title = true;
        self
    }

    pub(crate) fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    pub fn set_title(&mut self, title: Option<String>) {
        self.title = title;
    }

    /// Sets compact, right-aligned metadata in the dialog header.
    pub(crate) fn set_header_status(&mut self, status: Option<String>) {
        self.header_status = status;
    }

    pub fn set_actions(&mut self, actions: Vec<UiAction>) {
        self.actions = actions;
    }

    pub(crate) fn actions(&self) -> Vec<UiAction> {
        self.actions.clone()
    }

    /// Keeps responsive footer actions a consistent distance from both borders.
    pub(crate) fn set_action_inset(&mut self, inset: usize) {
        self.action_inset = inset;
    }

    pub(super) fn draw(&self, buffer: &mut RenderBuffer, theme: &Theme) {
        let bounds = self.bounds();
        buffer.note_overlay(bounds);
        let (width, height) = (bounds.width, bounds.height);

        let styles = &theme.ui_style;
        let (surface, border, title) = match self.role {
            SurfaceRole::Dialog => (&styles.dialog, &styles.dialog_border, &styles.dialog_title),
            SurfaceRole::Popup => (&styles.popup, &styles.popup_border, &styles.popup_title),
        };
        // A concrete background keeps terminal graphics beneath the frame.
        let bg = theme.concrete_popup_bg();
        let style = surface.with_concrete_bg(bg);
        let chrome = |style_ref: &Style| {
            if self.uniform_background {
                style_ref.with_bg(style.bg)
            } else {
                style_ref.with_concrete_bg(bg)
            }
        };
        let border_draw_style = chrome(border);
        let title_style = chrome(title);
        let footer_base = chrome(&styles.muted);

        // Draw the dialog box
        buffer.fill_rect(self.x, self.y, width, height, ' ', &style, theme);

        // Draw the border
        let [top, left, top_left, top_right, bottom_left, bottom_right] =
            self.border_style.glyphs();
        let bottom = top;
        let right = left;

        buffer.fill_rect(self.x, self.y, width, 1, top, &border_draw_style, theme);
        buffer.fill_rect(
            self.x,
            self.y + height - 1,
            width,
            1,
            bottom,
            &border_draw_style,
            theme,
        );
        buffer.fill_rect(self.x, self.y, 1, height, left, &border_draw_style, theme);
        buffer.fill_rect(
            self.x + width - 1,
            self.y,
            1,
            height,
            right,
            &border_draw_style,
            theme,
        );

        buffer.set_char(self.x, self.y, top_left, &border_draw_style, theme);
        buffer.set_char(
            self.x + width - 1,
            self.y,
            top_right,
            &border_draw_style,
            theme,
        );
        buffer.set_char(
            self.x,
            self.y + height - 1,
            bottom_left,
            &border_draw_style,
            theme,
        );
        buffer.set_char(
            self.x + width - 1,
            self.y + height - 1,
            bottom_right,
            &border_draw_style,
            theme,
        );
        let inset = 1usize;
        let inner_width = self.width;

        if let Some(ref title) = self.title {
            let title = format!(" {} ", title);
            let status_width = self
                .header_status
                .as_ref()
                .map_or(0, |status| display_width(status).saturating_add(3));
            let title_width_limit = inner_width.saturating_sub(status_width);
            let title = truncate_display_width(&title, title_width_limit);
            let title_width = display_width(&title);
            let cx = if self.left_aligned_title {
                self.x.saturating_add(inset)
            } else {
                self.x
                    .saturating_add(inset)
                    .saturating_add(inner_width.saturating_sub(title_width) / 2)
            };
            buffer.set_text(cx, self.y, &title, &title_style);
        }

        let footer_style = footer_base.with_bg(style.bg);

        if let Some(status) = self.header_status.as_deref() {
            let status = format!(" {status} ");
            let status = truncate_display_width(&status, inner_width);
            let status_x = self
                .x
                .saturating_add(width.saturating_sub(inset))
                .saturating_sub(display_width(&status));
            buffer.set_text(status_x, self.y, &status, &footer_style);
        }

        let footer_x = self.x.saturating_add(inset);
        let footer_y = self
            .y
            .saturating_add(height.saturating_sub(inset.saturating_add(1)));
        if !self.actions.is_empty() && inner_width > 0 {
            let action_inset = self.action_inset.min(inner_width.saturating_sub(1) / 2);
            let available_width = inner_width.saturating_sub(action_inset.saturating_mul(2));
            let action_x = footer_x.saturating_add(action_inset);
            ActionBar::new(&self.actions).render_right_aligned(
                buffer,
                action_x,
                footer_y,
                available_width,
                theme,
                &footer_style,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rendered_cells(buffer: &RenderBuffer, y: usize, x: usize, width: usize) -> Vec<char> {
        buffer.cells[y * buffer.width + x..y * buffer.width + x + width]
            .iter()
            .map(|cell| cell.c)
            .collect()
    }

    #[test]
    fn long_title_does_not_underflow_when_centered() {
        let style = Style::default();
        let theme = Theme::default();
        let mut buffer = RenderBuffer::new(10, 4, &style);
        let dialog = Dialog::new(
            Some("very long title".to_string()),
            0,
            0,
            3,
            1,
            BorderStyle::Single,
            SurfaceRole::Dialog,
        );

        dialog.draw(&mut buffer, &theme);

        let header = rendered_cells(&buffer, 0, 0, 5);
        assert_eq!(header.first(), Some(&'┌'));
        assert_eq!(header.last(), Some(&'┐'));
    }

    #[test]
    fn centered_title_and_metadata_preserve_both_corners() {
        let style = Style::default();
        let theme = Theme::default();
        let mut buffer = RenderBuffer::new(16, 4, &style);
        let mut dialog = Dialog::new(
            Some("very long title".to_string()),
            0,
            0,
            10,
            1,
            BorderStyle::Single,
            SurfaceRole::Dialog,
        );
        dialog.set_header_status(Some("12".to_string()));

        dialog.draw(&mut buffer, &theme);

        let header = rendered_cells(&buffer, 0, 0, 12);
        assert_eq!(header.first(), Some(&'┌'));
        assert_eq!(header.last(), Some(&'┐'));
        assert!(header.into_iter().collect::<String>().contains(" 12 "));
    }

    #[test]
    fn rounded_border_preserves_all_four_corners() {
        let style = Style::default();
        let theme = Theme::default();
        let mut buffer = RenderBuffer::new(8, 4, &style);
        let dialog = Dialog::new(None, 1, 0, 4, 1, BorderStyle::Rounded, SurfaceRole::Dialog);

        dialog.draw(&mut buffer, &theme);

        assert_eq!(buffer.cells[1].c, '╭');
        assert_eq!(buffer.cells[6].c, '╮');
        assert_eq!(buffer.cells[2 * buffer.width + 1].c, '╰');
        assert_eq!(buffer.cells[2 * buffer.width + 6].c, '╯');
    }

    #[test]
    fn themed_surface_refreshes_every_chrome_style() {
        use crate::color::Color;

        let mut dialog = Dialog::new(
            Some("A".into()),
            0,
            0,
            8,
            3,
            BorderStyle::Single,
            SurfaceRole::Popup,
        );
        dialog.set_header_status(Some("B".into()));
        let mut updated = Theme::default();
        updated.ui_style.popup.fg = Some(Color::Rgb { r: 1, g: 2, b: 3 });
        updated.ui_style.popup_border.fg = Some(Color::Rgb { r: 4, g: 5, b: 6 });
        updated.ui_style.popup_title.fg = Some(Color::Rgb { r: 7, g: 8, b: 9 });
        updated.ui_style.muted.fg = Some(Color::Rgb {
            r: 10,
            g: 11,
            b: 12,
        });

        let mut buffer = RenderBuffer::new(12, 6, &Style::default());
        dialog.draw(&mut buffer, &updated);
        let fg = |ch| {
            buffer
                .cells
                .iter()
                .find(|cell| cell.c == ch)
                .unwrap()
                .style
                .fg
        };
        assert_eq!(
            buffer.cells[buffer.width + 1].style.fg,
            updated.ui_style.popup.fg
        );
        assert_eq!(fg('┌'), updated.ui_style.popup_border.fg);
        assert_eq!(fg('A'), updated.ui_style.popup_title.fg);
        assert_eq!(fg('B'), updated.ui_style.muted.fg);
    }

    #[test]
    fn title_placement_uses_display_width() {
        let style = Style::default();
        let theme = Theme::default();
        let mut buffer = RenderBuffer::new(12, 4, &style);
        let dialog = Dialog::new(
            Some("👋".to_string()),
            0,
            0,
            8,
            1,
            BorderStyle::Single,
            SurfaceRole::Dialog,
        );

        dialog.draw(&mut buffer, &theme);

        assert_eq!(rendered_cells(&buffer, 0, 3, 4), vec![' ', '👋', ' ', ' ']);
    }

    #[test]
    fn responsive_footer_preserves_complete_actions_inside_dialog_border() {
        let style = Style::default();
        let theme = Theme::default();
        let mut buffer = RenderBuffer::new(32, 5, &style);
        let mut dialog = Dialog::new(None, 0, 0, 28, 2, BorderStyle::Single, SurfaceRole::Dialog);
        dialog.set_actions(vec![
            UiAction::new("select", "Enter", "Select"),
            UiAction::new("close", "Esc", "Close"),
        ]);

        dialog.draw(&mut buffer, &theme);

        let footer = rendered_cells(&buffer, 2, 1, 28)
            .into_iter()
            .collect::<String>();
        assert!(footer.contains("Enter Select"));
        assert!(footer.contains("Esc Close"));
        assert_eq!(buffer.cells[3 * buffer.width].c, '└');
        assert_eq!(buffer.cells[3 * buffer.width + 29].c, '┘');
    }

    #[test]
    fn header_metadata_preserves_both_corners_and_the_left_aligned_title() {
        let style = Style::default();
        let theme = Theme::default();
        let mut buffer = RenderBuffer::new(40, 6, &style);
        let mut dialog = Dialog::new(
            Some("Themes".to_string()),
            2,
            1,
            30,
            3,
            BorderStyle::Single,
            SurfaceRole::Dialog,
        )
        .with_left_aligned_title();
        dialog.set_header_status(Some("133".to_string()));

        dialog.draw(&mut buffer, &theme);

        let header = rendered_cells(&buffer, 1, 2, 32)
            .into_iter()
            .collect::<String>();
        assert!(header.starts_with("┌ Themes "), "{header:?}");
        assert!(header.ends_with(" 133 ┐"), "{header:?}");
    }

    #[test]
    fn footer_actions_inherit_the_dialog_background() {
        use crate::color::Color;

        let surface_background = Color::Rgb { r: 9, g: 8, b: 7 };
        let footer_background = Color::Rgb { r: 1, g: 2, b: 3 };
        let style = Style {
            bg: Some(surface_background),
            ..Style::default()
        };
        let footer = Style {
            bg: Some(footer_background),
            ..Style::default()
        };
        let mut theme = Theme::default();
        theme.ui_style.dialog = style;
        theme.ui_style.muted = footer;
        let mut buffer = RenderBuffer::new(30, 5, &Style::default());
        let mut dialog = Dialog::new(None, 0, 0, 24, 2, BorderStyle::Single, SurfaceRole::Dialog);
        dialog.set_actions(vec![UiAction::new("close", "Esc", "Close")]);

        dialog.draw(&mut buffer, &theme);

        let row = &buffer.cells[2 * buffer.width + 1..2 * buffer.width + 25];
        assert!(row
            .iter()
            .all(|cell| cell.style.bg == Some(surface_background)));
        assert_eq!(buffer.cells[3 * buffer.width].c, '└');
        assert_eq!(buffer.cells[3 * buffer.width + 25].c, '┘');
    }
}
