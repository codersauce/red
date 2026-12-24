//! Images in a message to an agent while it is written: pasting them, and the
//! small pictures above the text. The first message of a conversation is written
//! in a dialog, later ones in the panel.

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use crossterm::event::{Event, KeyCode, KeyModifiers};

use super::{
    image_frame::{ImageRow, ImageSlot, ImageSurface},
    Editor, RenderBuffer,
};
use crate::{
    action::{Action, KeyAction},
    agent_images,
    config::Config,
    editing::Mode,
    images::{raster, ImagePresentation, ImageSource, ImageState},
    plugin::panel::{draft_images::AGENT_PANEL as PANEL, TextPanelNotice},
    ui::{
        draft_images::{insert_image, remove_leftovers, remove_whole_reference, DraftImageArea},
        Component,
    },
    unicode_utils::{display_width, fit_display_width},
};

/// Size of a small picture in cells, and the space after it.
const COLUMNS: usize = 6;
const ROWS: usize = 3;
const GAP: usize = 1;
/// How long Red keeps pasted pictures.
const KEEP: Duration = Duration::from_secs(30 * 24 * 60 * 60);

impl Editor {
    /// The key behind an entry in the shortcut help of the first prompt.
    pub(super) fn agent_composer_key(&self, action: &str) -> Option<Event> {
        let composer = self.current_dialog.as_ref()?.agent_composer()?;
        let actions = composer.surface_actions();
        actions
            .iter()
            .find(|candidate| candidate.id == action && candidate.enabled)?
            .event()
    }

    /// Handles an event for the prompt that starts a conversation. It is a
    /// dialog, while later messages are written in the panel.
    pub(super) fn handle_agent_composer_event(&mut self, event: &Event) -> Option<KeyAction> {
        if let Some(action) = self.paste_draft_image(event) {
            return Some(action);
        }
        let dialog = self.current_dialog.as_mut()?;
        let composer = dialog.agent_composer_mut()?;
        let images = self.panel_manager.images();
        if composer.edit_draft(|draft| remove_whole_reference(images, draft, event)) {
            return Some(KeyAction::Single(Action::Refresh));
        }
        let before = composer.draft().text();
        let action = composer.handle_event(event);
        composer.edit_draft(|draft| remove_leftovers(images, draft, &before));
        action
    }

    /// Takes Ctrl-V with a picture on the clipboard, and a paste that is only
    /// the path of an image file. Everything else stays with the text field.
    pub(super) fn paste_draft_image(&mut self, event: &Event) -> Option<KeyAction> {
        self.paste_draft_image_into(event, &Config::path("agent-images"))
    }

    fn paste_draft_image_into(&mut self, event: &Event, directory: &Path) -> Option<KeyAction> {
        let mode = match &self.current_dialog {
            Some(dialog) => {
                let draft = dialog.agent_composer()?.draft();
                (!draft.history_search_active()).then(|| draft.mode())?
            }
            None => self.panel_manager.focused_draft_mode(PANEL)?,
        };
        let file = match event {
            Event::Paste(text) => agent_images::pasted_image_file(text)?,
            Event::Key(key)
                if key.code == KeyCode::Char('v')
                    && key.modifiers == KeyModifiers::CONTROL
                    && mode == Mode::Insert =>
            {
                match self.save_clipboard_image(directory) {
                    Ok(file) => file?,
                    Err(error) => {
                        self.report_paste_failure(error.to_string());
                        return Some(KeyAction::Single(Action::Refresh));
                    }
                }
            }
            _ => return None,
        };
        match &mut self.current_dialog {
            Some(dialog) => {
                let images = self.panel_manager.images_mut();
                dialog
                    .agent_composer_mut()?
                    .edit_draft(|draft| insert_image(images, draft, file));
            }
            None => {
                self.panel_manager.attach_image(PANEL, file);
            }
        }
        Some(KeyAction::Single(Action::Refresh))
    }

    fn report_paste_failure(&mut self, reason: String) {
        if self.current_dialog.is_some() {
            // The message row stays visible below a dialog.
            self.clipboard_notice = Some(reason);
        } else {
            self.show_focused_text_panel_notice(TextPanelNotice::failed(reason));
        }
    }

    fn save_clipboard_image(&mut self, directory: &Path) -> anyhow::Result<Option<PathBuf>> {
        let Some(image) = self.clipboard.get_image()? else {
            return Ok(None);
        };
        agent_images::remove_old(directory, KEEP, self.panel_manager.images().files());
        agent_images::save_pasted(directory, image.width, image.height, &image.rgba).map(Some)
    }

    /// Reserves the rows for the pictures. Call before anything is drawn.
    pub(super) fn reserve_draft_images(&mut self) {
        let rows = |draft: String| match self.draft_presentation() {
            _ if self.panel_manager.images().in_text(&draft).is_empty() => 0,
            ImagePresentation::Placeholder => 1,
            ImagePresentation::Graphics(_) | ImagePresentation::Halfblocks => ROWS,
        };
        let panel = self.panel_manager.draft(PANEL).map_or(0, rows);
        let dialog = self
            .current_dialog
            .as_ref()
            .and_then(|dialog| dialog.agent_composer())
            .map_or(0, |composer| rows(composer.draft().text()));
        self.panel_manager.set_draft_image_rows(PANEL, panel);
        if let Some(composer) = self
            .current_dialog
            .as_mut()
            .and_then(|dialog| dialog.agent_composer_mut())
        {
            composer.set_image_rows(dialog);
        }
    }

    /// Paints the pictures of the panel. Call after panels are drawn and before
    /// overlays.
    pub(super) fn paint_panel_draft_images(&self, buffer: &mut RenderBuffer) {
        let area = self.panel_manager.draft_image_area(
            PANEL,
            usize::from(self.size.0),
            usize::from(self.size.1),
        );
        if let (Some(area), Some(draft)) = (area, self.panel_manager.draft(PANEL)) {
            self.paint_draft_images(buffer, ImageSurface::Panels, area, &draft);
        }
    }

    /// Paints the pictures of the first prompt. Call right after its dialog.
    pub(super) fn paint_dialog_draft_images(&self, buffer: &mut RenderBuffer) {
        let composer = self
            .current_dialog
            .as_ref()
            .and_then(|dialog| dialog.agent_composer());
        if let Some((composer, area)) = composer.and_then(|it| Some((it, it.image_area()?))) {
            let draft = composer.draft().text();
            self.paint_draft_images(buffer, ImageSurface::Dialog, area, &draft);
        }
    }

    fn paint_draft_images(
        &self,
        buffer: &mut RenderBuffer,
        surface: ImageSurface,
        area: DraftImageArea,
        draft: &str,
    ) {
        let images: Vec<_> = self
            .panel_manager
            .images()
            .in_text(draft)
            .into_iter()
            .map(|image| (image.number, ImageSource::File(image.file.to_path_buf())))
            .collect();
        match self.draft_presentation() {
            ImagePresentation::Placeholder => self.name_draft_images(buffer, area, &images),
            presentation => self.paint_thumbnails(buffer, surface, area, &images, presentation),
        }
        self.seal_images(buffer);
    }

    fn draft_presentation(&self) -> ImagePresentation {
        self.images
            .borrow()
            .terminal
            .presentation(self.config.markdown_images)
    }

    fn paint_thumbnails(
        &self,
        buffer: &mut RenderBuffer,
        surface: ImageSurface,
        area: DraftImageArea,
        images: &[(usize, ImageSource)],
        presentation: ImagePresentation,
    ) {
        let shown = fitting(&vec![COLUMNS; images.len()], area.width);
        let store = &mut *self.images.borrow_mut();
        for (index, (number, source)) in images[..shown].iter().enumerate() {
            let x = area.x + index * (COLUMNS + GAP);
            store.store.track(source);
            let size = store.store.size(source);
            if let Some(size) = size {
                let (cols, rows) = raster::image_cell_grid(
                    size.width,
                    size.height,
                    COLUMNS,
                    ROWS,
                    store.terminal.cell(),
                );
                for row in 0..rows.min(area.rows as u16) {
                    store.paint_row(
                        buffer,
                        source,
                        ImageRow {
                            slot: ImageSlot {
                                surface,
                                item: (*number as u64, 0),
                            },
                            x,
                            y: area.y + usize::from(row),
                            cols,
                            rows,
                            index: row,
                        },
                        COLUMNS,
                        presentation,
                    );
                }
            }
            if size.is_none() || matches!(store.store.state(source), ImageState::Failed(_)) {
                let name = fit_display_width(&format!("[{number}] ?"), COLUMNS);
                buffer.set_text(x, area.y, &name, &self.theme.ui_style.muted);
            }
        }
        self.paint_rest(buffer, area, images.len() - shown);
    }

    /// One row of text for terminals that can't show pictures.
    fn name_draft_images(
        &self,
        buffer: &mut RenderBuffer,
        area: DraftImageArea,
        images: &[(usize, ImageSource)],
    ) {
        let names: Vec<_> = images
            .iter()
            .map(|(number, source)| self.draft_image_name(*number, source))
            .collect();
        let widths: Vec<_> = names.iter().map(|name| display_width(name)).collect();
        let shown = fitting(&widths, area.width);
        let mut x = area.x;
        for (name, width) in names.iter().zip(&widths).take(shown) {
            buffer.set_text(x, area.y, name, &self.theme.ui_style.muted);
            x += width + GAP;
        }
        self.paint_rest(buffer, area, names.len() - shown);
    }

    fn draft_image_name(&self, number: usize, source: &ImageSource) -> String {
        let store = &mut self.images.borrow_mut().store;
        store.track(source);
        let name = match source {
            ImageSource::File(path) => path.file_name().unwrap_or_default().to_string_lossy(),
            _ => "image".into(),
        };
        // Pasted pictures are named by their content, which tells nobody anything.
        let name = if name.len() > 40 {
            "pasted".into()
        } else {
            name
        };
        let detail = match (store.state(source), store.size(source)) {
            (ImageState::Failed(reason), _) => reason,
            (_, Some(size)) => format!("{}x{}", size.width, size.height),
            _ => String::new(),
        };
        format!("[{number}] {name} {detail}").trim_end().to_string()
    }

    /// `+2` at the right edge, for the images that don't fit.
    fn paint_rest(&self, buffer: &mut RenderBuffer, area: DraftImageArea, rest: usize) {
        if rest > 0 {
            let text = format!("+{rest}");
            let x = area.x + area.width.saturating_sub(display_width(&text));
            buffer.set_text(x, area.y, &text, &self.theme.ui_style.muted);
        }
    }
}

/// How many items fit side by side, with room for `+N` when some don't.
fn fitting(widths: &[usize], available: usize) -> usize {
    let count = |available: usize| {
        let mut used = 0;
        widths
            .iter()
            .take_while(|width| {
                used += **width + GAP;
                used <= available + GAP
            })
            .count()
    };
    let all = count(available);
    if all == widths.len() {
        return all;
    }
    count(available.saturating_sub(GAP + format!("+{}", widths.len()).len()))
}

#[cfg(test)]
mod tests;
