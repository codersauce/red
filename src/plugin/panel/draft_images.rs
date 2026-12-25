//! Images in the draft of a text panel: attaching them, and where they go. The
//! editor loads and paints them.

use super::*;
use crate::ui::draft_images::{insert_image, DraftImageArea, PASTE_IMAGE};

#[cfg(test)]
mod tests;

/// The panel whose drafts take images. The editor sends them with the message.
pub(crate) const AGENT_PANEL: &str = "agent-conversation";

impl PanelManager {
    pub(crate) fn images(&self) -> &AttachedImages {
        &self.images
    }

    /// The draft of a panel, unless a picker has replaced its composer.
    pub(crate) fn draft(&self, id: &str) -> Option<String> {
        let composer = self.text_panels.get(id)?.composer.as_ref()?;
        composer
            .temporary_context
            .is_none()
            .then(|| composer.prompt.text())
    }

    /// The editing mode, while the keyboard is in the draft of this panel.
    pub(crate) fn focused_draft_mode(&self, id: &str) -> Option<crate::editing::Mode> {
        if self.focused_panel_id() != Some(id) {
            return None;
        }
        let composer = self.text_panels.get(id)?.composer.as_ref()?;
        (composer.focused
            && composer.enabled
            && composer.temporary_context.is_none()
            && !composer.prompt.history_search_active())
        .then(|| composer.prompt.mode())
    }

    /// The entry in the shortcut help, while the key would paste a picture.
    pub(super) fn draft_image_action(&self, id: &str) -> Option<UiAction> {
        (id == AGENT_PANEL && self.focused_draft_mode(id) == Some(crate::editing::Mode::Insert))
            .then(|| {
                UiAction::new(PASTE_IMAGE, "Ctrl-v", "paste image")
                    .with_group("Composer")
                    .with_description("Attach the picture on the clipboard")
                    .with_priority(ActionPriority::Secondary)
            })
    }

    /// Puts a reference to `file` at the cursor of a draft, apart from the
    /// words around it.
    pub(crate) fn attach_image(&mut self, id: &str, file: std::path::PathBuf) -> bool {
        let Some(composer) = self
            .text_panels
            .get_mut(id)
            .and_then(|panel| panel.composer.as_mut())
        else {
            return false;
        };
        composer.validation = None;
        insert_image(&mut self.images, &mut composer.prompt, file)
    }

    /// The images, to keep their references whole in a draft outside of panels.
    pub(crate) fn images_mut(&mut self) -> &mut AttachedImages {
        &mut self.images
    }

    /// Reserves rows above a draft. Takes effect with the next frame.
    pub(crate) fn set_draft_image_rows(&mut self, id: &str, rows: usize) {
        if let Some(composer) = self
            .text_panels
            .get_mut(id)
            .and_then(|panel| panel.composer.as_mut())
        {
            composer.image_rows = rows;
        }
    }

    /// Where the images go, if the panel is on the screen and has room.
    pub(crate) fn draft_image_area(
        &self,
        id: &str,
        terminal_width: usize,
        terminal_height: usize,
    ) -> Option<DraftImageArea> {
        let placement = self
            .panel_placements(terminal_width, terminal_height)
            .into_iter()
            .find(|placement| placement.id == id)?;
        let panel = self.text_panels.get(id)?;
        let height = panel.composer_height(placement.height, placement.width);
        let rows = panel.composer_image_rows(placement.height);
        if height == 0 || rows == 0 {
            return None;
        }
        let metrics = TextPanelContentMetrics::new(placement.width);
        Some(DraftImageArea {
            x: metrics.x(placement.x),
            y: placement.y + placement.height - height + 1,
            width: metrics.width,
            rows,
        })
    }
}
