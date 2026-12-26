//! The first `.blood` file that someone opens bleeds once, and then never again.
//!
//! Blood spills over the page and flows back by itself. The theme stays.

use std::time::{Duration, Instant};

use super::Bleeding;
use crate::{
    buffer::{Buffer, BufferId},
    config::BLOOD_EXTENSIONS,
    editor::Editor,
    ui::render_buffer::RenderBuffer,
};

const MESSAGE: &str = "Your first Blood file. Type :blood to bring the blood back.";
/// The blood takes up to ten seconds, and nobody reads while it moves.
const READ: Duration = Duration::from_secs(15);
/// The name of the empty file that remembers it.
const PLAYED: &str = "first-blood";

fn is_blood(buffer: &Buffer) -> bool {
    let extension = buffer
        .file
        .as_deref()
        .and_then(|file| std::path::Path::new(file).extension()?.to_str());
    buffer.directory.is_none() && extension.is_some_and(|it| BLOOD_EXTENSIONS.contains(&it))
}

impl Editor {
    /// Call this only after the user did something, with the buffer from before. Files
    /// that a session, an agent or a plugin opens are not the user's first.
    pub(crate) fn user_opened_file(&mut self, before: Option<BufferId>) {
        let buffer = self.current_buffer();
        if before != Some(buffer.id()) {
            self.blood.opened = is_blood(buffer).then(|| buffer.id());
        }
    }

    /// Starts as soon as the opened file is on the screen.
    pub(super) fn watch_first_file(&mut self, buffer: &mut RenderBuffer) -> anyhow::Result<()> {
        let Some(opened) = self.blood.opened else {
            return Ok(());
        };
        if self.current_buffer().id() != opened
            || self.config.agent.reduced_motion
            || self.wears_blood()
            || (self.blood.remote.0 && !self.native_window)
        {
            self.blood.opened = None;
            return Ok(());
        }
        let painted = if self.native_window {
            self.blood.window_shows_blood
        } else {
            let frame = self.previous_render_buffer.as_ref();
            self.terminal_output_enabled && frame.is_some_and(|frame| frame.height > 2)
        };
        if !painted
            || self.render_is_deferred()
            || self.current_dialog.is_some()
            || self.workspace_manager.is_active()
            || self.last_rendered_viewport.is_none()
            || self.last_rendered_viewport != self.rendered_viewport()
        {
            return Ok(());
        }
        self.blood.opened = None;
        if !self.preferences.claim_once(PLAYED) {
            return Ok(());
        }
        // `toggle_blood_mode` here instead would leave the page in the Blood theme.
        let before = self.previous_render_buffer.clone();
        self.move_blood(Bleeding::Visit, before, self.theme.style.clone());
        self.set_legacy_message(Some(MESSAGE.into()));
        if let Some(message) = &mut self.transient_message {
            message.until = Instant::now() + READ;
        }
        self.render(buffer)
    }
}
