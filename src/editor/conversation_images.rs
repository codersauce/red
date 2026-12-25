//! Pictures in the agent's conversation: their sizes before the panel is laid
//! out, and their pixels once it is drawn.

use std::collections::HashMap;

use super::{
    image_frame::{ImageRow, ImageSlot, ImageSurface},
    Editor, RenderBuffer,
};
use crate::{
    agent_backend::types::{RestoredHistory, RestoredItem},
    images::ImagePresentation,
    plugin::panel::draft_images::AGENT_PANEL,
    ui::pictures::Pictures,
};

impl Editor {
    /// Makes the images of a restored conversation known again. The text names
    /// them, so it changes when a number already means another file.
    pub(super) fn adopt_images(&mut self, history: &mut RestoredHistory) {
        let known = self.panel_manager.images_mut();
        for item in history.turns.iter_mut().flat_map(|turn| &mut turn.items) {
            if let RestoredItem::User { text, images, .. } = item {
                if text.is_some() || !images.is_empty() {
                    *text = Some(known.adopt(text.as_deref().unwrap_or_default(), images));
                }
            }
        }
    }

    /// Puts the cursor and the view of a text panel back to where an earlier
    /// session left them, once the panel has its text.
    pub(super) fn restore_text_panel_content(&mut self, id: &str) {
        if id == AGENT_PANEL {
            // The rows of the pictures above count as well.
            self.reserve_conversation_images();
        }
        self.panel_manager.apply_pending_content_restore(
            id,
            usize::from(self.size.1.saturating_sub(2)),
            usize::from(self.size.0),
        );
    }

    /// Tells the panel how much room its pictures need. Call before it is drawn.
    pub(super) fn reserve_conversation_images(&mut self) {
        let base = match self.agent_manager.root() {
            Some(root) => root.to_path_buf(),
            None => std::env::current_dir().unwrap_or_default(),
        };
        let files = self.panel_manager.picture_files(AGENT_PANEL, &base);
        let pictures = {
            let images = &mut *self.images.borrow_mut();
            let mut sizes = HashMap::new();
            if images.terminal.presentation(self.config.markdown_images)
                != ImagePresentation::Placeholder
            {
                for file in files {
                    // Painting notices a file that changes later.
                    if images.store.size(&file).is_none() {
                        images.store.track(&file);
                    }
                    if let Some(size) = images.store.size(&file) {
                        sizes.insert(file, size);
                    }
                }
            }
            Pictures {
                base,
                attached: self.panel_manager.images().clone(),
                cell: images.terminal.cell(),
                sizes,
            }
        };
        self.panel_manager.set_pictures(AGENT_PANEL, pictures);
    }

    /// Paints the pictures that the panels left room for. Call after panels are
    /// drawn and before overlays.
    pub(super) fn paint_conversation_images(&self, buffer: &mut RenderBuffer) {
        let placed = std::mem::take(&mut buffer.pictures);
        if placed.is_empty() {
            return;
        }
        {
            let images = &mut *self.images.borrow_mut();
            let presentation = images.terminal.presentation(self.config.markdown_images);
            for place in placed {
                let picture = place.picture;
                images.paint_row(
                    buffer,
                    &picture.source,
                    ImageRow {
                        slot: ImageSlot {
                            surface: ImageSurface::Conversation,
                            item: (place.first_line as u64, picture.column),
                        },
                        x: place.x,
                        y: place.y,
                        cols: picture.cols,
                        rows: picture.rows,
                        index: picture.index,
                    },
                    usize::from(picture.cols),
                    presentation,
                );
            }
        }
        self.seal_images(buffer);
    }
}

#[cfg(test)]
mod tests;
