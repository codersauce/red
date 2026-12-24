//! Keys and commands that jump in the transcript of the focused text panel.

use super::*;
use plugin::panel::{TranscriptJump, TranscriptJumpKeys};

#[cfg(test)]
mod tests;

impl Editor {
    /// Tells the panels which keys to show, because users can rebind them.
    pub(super) fn refresh_transcript_jump_keys(&mut self) {
        let key = |action| command_palette::normal_shortcut_for_action(&self.config.keys, &action);
        self.panel_manager
            .set_transcript_jump_keys(TranscriptJumpKeys {
                answer: key(Action::TextPanelAnswerStart),
                latest: key(Action::TextPanelLatestOutput),
            });
    }

    /// Finds a jump before the prompt or the transcript sees the key. A key that types
    /// text stays theirs, even if the user bound it to a jump.
    pub(super) fn transcript_jump_for_key(&self, event: &Event) -> Option<Action> {
        let Event::Key(key) = event else {
            return None;
        };
        let types_text = matches!(key.code, KeyCode::Char(_))
            && key.modifiers.difference(KeyModifiers::SHIFT).is_empty();
        if types_text || !self.panel_manager.transcript_focused() {
            return None;
        }
        match self
            .config
            .keys
            .normal
            .get(&Self::key_string_for_event(event)?)?
        {
            KeyAction::Single(action) if is_transcript_jump(action) => Some(action.clone()),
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
