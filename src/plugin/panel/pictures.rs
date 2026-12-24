//! Pictures in the conversation of a text panel: which files it names, and
//! what it knows about them. The editor loads and paints them.

use std::path::Path;

use super::*;
use crate::{
    images::ImageSource,
    ui::pictures::{attached_files, markdown_files, Pictures},
};

impl PanelManager {
    /// The files that a conversation names, whether or not they can be shown.
    pub(crate) fn picture_files(&self, id: &str, base: &Path) -> Vec<ImageSource> {
        let Some(panel) = self.text_panels.get(id) else {
            return Vec::new();
        };
        let mut known = panel.picture_files.borrow_mut();
        if panel.pictures.base != base {
            known.take();
        }
        known
            .get_or_insert_with(|| {
                panel
                    .blocks
                    .iter()
                    .flat_map(|block| match (&block.kind, &block.format) {
                        (TextPanelBlockKind::User | TextPanelBlockKind::Queued, _) => {
                            attached_files(&block.text, &self.images)
                        }
                        (_, TextPanelBlockFormat::Markdown) => markdown_files(&block.text, base),
                        _ => Vec::new(),
                    })
                    .collect()
            })
            .clone()
    }

    /// Takes effect with the next frame.
    pub(crate) fn set_pictures(&mut self, id: &str, pictures: Pictures) {
        let Some(panel) = self.text_panels.get_mut(id) else {
            return;
        };
        if panel.pictures != pictures {
            panel.pictures = pictures;
            // The files that the text names stay the same.
            panel.layout_cache.replace(None);
            panel.search_cache.replace(None);
        }
    }

    #[cfg(test)]
    pub(crate) fn scroll_text_panel_to(&mut self, id: &str, top: usize) {
        let panel = self.text_panels.get_mut(id).unwrap();
        panel.follow_tail = false;
        panel.scroll = top;
        panel.viewport.restore(top, false);
    }
}
