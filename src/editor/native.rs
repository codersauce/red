//! In-process presentation details that do not belong to the detach wire protocol.
use super::DetachedEditorCore;
use crate::{buffer::BufferId, color::Color, window::WindowId};

pub use super::image_frame::NativeImage;

/// Blood mode, without the characters that a terminal paints it with.
pub mod blood {
    pub use crate::editor::blood_mode::{Bleeding, Blood, Drying, Field, Moment, Pane};

    /// How well a letter can be read, from 1 to 21.
    pub fn contrast(ink: crate::color::Color, paper: crate::color::Color) -> f32 {
        crate::color::contrast_ratio(ink, paper)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Viewport {
    pub window: WindowId,
    pub buffer: BufferId,
    pub revision: u64,
    pub origin: (usize, usize),
    pub size: (usize, usize),
    /// Columns of signs, numbers and spacing before the text.
    pub gutter: usize,
    /// Source line and display column at each visible row, including wrapped rows.
    pub anchors: Vec<(usize, usize)>,
}

/// The unpainted grapheme and the same contrast-corrected cursor colors that
/// the terminal would use. This metadata never enters the detach protocol.
pub struct Caret {
    pub position: (usize, usize),
    pub text: String,
    pub style: crate::theme::Style,
    pub shape: crate::config::CursorShape,
    pub mode: crate::editing::Mode,
    /// Available when the theme does not specify a cursor color.
    pub cell_style: Option<crate::theme::Style>,
    /// Only motion within the same document pane may animate.
    pub navigation: Option<(WindowId, BufferId)>,
}

pub struct Presentation {
    pub caret: Option<Caret>,
    pub grid_size: (usize, usize),
    pub selection: Option<(crate::window::Point, crate::window::Point)>,
    pub focus_label: String,
    pub title: String,
    pub wheel_lines: usize,
    pub background: Option<Color>,
    pub viewport: Option<Viewport>,
    pub images: Vec<NativeImage>,
    /// Where blood mode may show moments now.
    pub bleeds_in: Option<blood::Pane>,
    pub calm_blood: bool,
}

impl DetachedEditorCore {
    /// What started to bleed since the last call. Belongs to the next presentation.
    pub fn take_bleeding(&mut self) -> Vec<blood::Bleeding> {
        self.editor.take_bleeding()
    }

    /// Whether the window would paint blood now. Until it says so, it doesn't.
    pub fn set_shows_blood(&mut self, shows: bool) {
        self.editor.set_window_shows_blood(shows);
    }

    pub fn take_update_check(&mut self) -> bool {
        std::mem::take(&mut self.editor.update.desktop_check)
    }

    pub fn update_position(&self) -> Option<(usize, usize)> {
        self.editor
            .update
            .hint_position
            .filter(|_| self.editor.current_dialog.is_none())
    }

    pub fn can_restart_for_update(&self) -> bool {
        self.editor.agent_manager.turn_phase().is_none()
    }

    pub fn reserve_update_hint(
        &mut self,
        show: bool,
    ) -> anyhow::Result<crate::session_ipc::RenderDelta> {
        self.editor.update.reserve_hint = show;
        self.editor.render(&mut self.render_buffer)?;
        self.finish_render()
    }

    pub fn presentation(&self) -> Presentation {
        let e = &self.editor;
        let buffer = e.current_buffer();
        // Keep a hollow outline at the last editor position after focus loss.
        let cursor = if !e.is_focused && !e.workspace_manager.is_active() {
            e.render_cursor_position()
                .filter(|(x, y)| *x < self.render_buffer.width && *y < self.render_buffer.height)
        } else {
            self.cursor_state.position
        };
        let caret = cursor.and_then(|(x, y)| {
            let cell = self
                .render_buffer
                .cells
                .get(y * self.render_buffer.width + x)?;
            // A pending key sequence changes the cursor shape, but the
            // caret stays in this pane. Keep the origin for gg and counts.
            let navigation = (!e.workspace_manager.is_active()
                && !e.panel_manager.has_focused_panel()
                && e.current_dialog.is_none())
            .then(|| (e.window().id, buffer.id()));
            Some(Caret {
                position: (x, y),
                text: cell.text.clone(),
                style: crate::theme::Style {
                    bold: cell.style.bold,
                    italic: cell.style.italic,
                    ..e.theme.synthetic_cursor_style(&cell.style)
                },
                shape: self.cursor_state.shape,
                mode: e.mode,
                cell_style: e
                    .theme
                    .cursor_style
                    .as_ref()
                    .and_then(|s| s.fg)
                    .is_none()
                    .then(|| {
                        let (fg, bg) =
                            super::rendering::resolve_cell_colors(&cell.style, &e.theme.style);
                        crate::theme::Style {
                            fg: Some(bg),
                            bg: Some(fg),
                            bold: cell.style.bold,
                            italic: cell.style.italic,
                            ..Default::default()
                        }
                    }),
                navigation,
            })
        });
        let images = e.images.borrow().frame.native_images();
        let viewport = if e.current_dialog.is_none()
            && self.render_buffer.overlay_rects.is_empty()
            && images.is_empty()
            && e.window_manager.active_window().is_some()
        {
            let w = e.window();
            let layout = e.layout_for_window(w);
            // Non-source rows cannot be translated by a source-line offset.
            (e.window_manager.is_presented(w.id)
                && buffer.directory.is_none()
                && e.explore_sidebar_columns(w) == 0
                && layout.inline_comments.is_empty()
                && layout.inline_prediction.is_empty()
                && layout
                    .rows
                    .iter()
                    .all(|s| s.image.is_none() && s.block.is_none() && s.projection.is_none()))
            .then(|| Viewport {
                window: w.id,
                buffer: buffer.id(),
                revision: buffer.revision(),
                origin: (w.position.x, e.window_to_terminal_y(w, 0)),
                size: (w.inner_width(), e.window_vheight(w)),
                gutter: e.gutter_width_for_window(w) + 1,
                anchors: layout.rows.iter().map(|s| (s.line, s.start_col)).collect(),
            })
        } else {
            None
        };
        let focus_label = if e.current_dialog.is_some() {
            "Dialog".to_owned()
        } else if e.has_term() {
            "Command line".to_owned()
        } else if let Some(panel) = e.panel_manager.focused_panel_id() {
            panel.to_owned()
        } else {
            format!("{} — {:?} mode", buffer.name(), e.mode)
        };
        let selection = if e.is_visual()
            && e.current_dialog.is_none()
            && !e.panel_manager.has_focused_panel()
        {
            self.render_buffer.visual_selection
        } else {
            None
        };
        Presentation {
            caret,
            grid_size: (self.render_buffer.width, self.render_buffer.height),
            selection,
            focus_label,
            wheel_lines: e.config.mouse_scroll_lines.unwrap_or(3).max(1),
            title: format!(
                "{}{} — Revide",
                if buffer.is_dirty() { "● " } else { "" },
                buffer.name()
            ),
            background: e.theme.style.bg,
            viewport,
            images,
            bleeds_in: e.bleeds_in(),
            calm_blood: e.config.calm_blood,
        }
    }
}
