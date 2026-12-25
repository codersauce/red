//! Keys and commands that jump in the transcript of the focused text panel.

use super::*;
use plugin::panel::{TranscriptJump, TranscriptJumpKeys};

#[cfg(test)]
mod tests;

impl Editor {
    /// Tells the panels which keys to show, because users can rebind them.
    pub(super) fn refresh_transcript_jump_keys(&mut self) {
        let key = |jump| {
            self.config
                .keys
                .normal
                .keys()
                .filter(|key| self.transcript_jump_on(key) == Some(&jump))
                .min_by_key(|key| (key.len(), *key))
                .cloned()
        };
        let keys = TranscriptJumpKeys {
            answer: key(Action::TextPanelAnswerStart),
            latest: key(Action::TextPanelLatestOutput),
        };
        self.panel_manager.set_transcript_jump_keys(keys);
    }

    /// Finds a jump before the prompt or the transcript sees the key.
    pub(super) fn transcript_jump_for_key(&self, event: &Event) -> Option<Action> {
        if !self.panel_manager.transcript_focused() {
            return None;
        }
        self.transcript_jump_on(&Self::key_string_for_event(event)?)
            .cloned()
    }

    /// The jump that `key` makes wherever a text panel has the focus. A key that types
    /// text stays with the prompt and the transcript, even if it is bound to a jump.
    fn transcript_jump_on(&self, key: &str) -> Option<&Action> {
        let types_text = key == "Space" || key.chars().count() == 1;
        match self.config.keys.normal.get(key)? {
            KeyAction::Single(action) if !types_text && is_transcript_jump(action) => Some(action),
            _ => None,
        }
    }

    /// Leaves the keys of the jumps unbound wherever there is no transcript to jump in.
    pub(super) fn key_has_transcript(&self, action: &KeyAction) -> bool {
        !matches!(action, KeyAction::Single(action) if is_transcript_jump(action))
            || self.panel_manager.transcript_focused()
    }

    pub(super) fn jump_in_text_panel(&mut self, action: &Action) {
        let jump = match action {
            Action::TextPanelAnswerStart => TranscriptJump::Answer,
            _ => TranscriptJump::Latest,
        };
        let (width, height) = (usize::from(self.size.0), usize::from(self.size.1));
        if !self.panel_manager.jump_in_transcript(jump, width, height) {
            // Only the command palette gets here: elsewhere the keys do nothing.
            self.set_quiet_message(Some("Focus a text panel first".to_string()));
        }
    }
}

fn is_transcript_jump(action: &Action) -> bool {
    matches!(
        action,
        Action::TextPanelAnswerStart | Action::TextPanelLatestOutput
    )
}
