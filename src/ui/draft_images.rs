//! Images in a draft to an agent, shared by every text field that takes them.
//!
//! The draft names its images in its text. These functions keep the references
//! whole while the text is edited.

use std::path::PathBuf;

use crossterm::event::{Event, KeyCode};

use super::PromptBuffer;
use crate::{agent_images::AttachedImages, editing::Mode, unicode_utils::grapheme_to_byte};

/// The action that pastes a picture, in the shortcut help.
pub(crate) const PASTE_IMAGE: &str = "paste_image";

/// The rows above a draft that show its images, in screen cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DraftImageArea {
    pub x: usize,
    pub y: usize,
    pub width: usize,
    pub rows: usize,
}

/// Puts a reference to `file` at the cursor, apart from the words around it.
pub(crate) fn insert_image(
    images: &mut AttachedImages,
    prompt: &mut PromptBuffer,
    file: PathBuf,
) -> bool {
    let text = prompt.text();
    let cursor = grapheme_to_byte(&text, prompt.cursor());
    let before = text[..cursor]
        .chars()
        .next_back()
        .is_some_and(|character| !character.is_whitespace());
    let after = text[cursor..]
        .chars()
        .next()
        .is_none_or(|character| !character.is_whitespace());
    let reference = images.attach(file);
    let space = |needed| if needed { " " } else { "" };
    prompt.insert(&format!("{}{reference}{}", space(before), space(after)))
}

/// Handles the keys that delete one character, when it is part of a reference.
/// Then the whole reference goes, in one step that undo can bring back.
pub(crate) fn remove_whole_reference(
    images: &AttachedImages,
    prompt: &mut PromptBuffer,
    event: &Event,
) -> bool {
    let Event::Key(key) = event else {
        return false;
    };
    if !key.modifiers.is_empty() || prompt.history_search_active() || prompt.has_pending_input() {
        return false;
    }
    let backwards = match (prompt.mode(), key.code) {
        (Mode::Insert, KeyCode::Backspace) => true,
        (Mode::Insert, KeyCode::Delete) | (Mode::Normal, KeyCode::Char('x') | KeyCode::Delete) => {
            false
        }
        _ => return false,
    };
    let text = prompt.text();
    let cursor = prompt.cursor();
    let start = if backwards {
        match cursor.checked_sub(1) {
            Some(start) => start,
            None => return false,
        }
    } else {
        cursor
    };
    let character = grapheme_to_byte(&text, start)..grapheme_to_byte(&text, start + 1);
    images
        .reference_at(&text, &character)
        .is_some_and(|reference| prompt.remove(reference))
}

/// Clears up after any other edit that cut a reference, such as deleting a word.
/// One undo brings back the edit and the reference.
pub(crate) fn remove_leftovers(
    images: &AttachedImages,
    prompt: &mut PromptBuffer,
    before: &str,
) -> bool {
    images
        .leftovers(before, &prompt.text())
        .is_some_and(|left| prompt.remove_with_last_edit(left))
}
