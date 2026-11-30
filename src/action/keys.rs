//! Key mapping representation and visual-mode inheritance.

use super::{Action, Mode};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
#[serde(untagged)]
/// One configured key mapping, including prefixes and repeat counts.
pub enum KeyAction {
    /// Explicitly consume the mapping without an editor action.
    None,
    /// Execute one editor action.
    Single(Action),
    /// Execute actions in order.
    Multiple(Vec<Action>),
    /// Continue resolving a key-prefix map.
    Nested(HashMap<String, KeyAction>),
    /// Execute a mapping a fixed number of times.
    Repeating(u16, Box<KeyAction>),
}

#[derive(Debug, Serialize, Deserialize, Default)]
/// Key mappings grouped by editor mode.
pub struct Keys {
    /// Normal-mode mappings.
    #[serde(default)]
    pub normal: HashMap<String, KeyAction>,
    /// Insert-mode mappings.
    #[serde(default)]
    pub insert: HashMap<String, KeyAction>,
    /// Command-line-mode mappings.
    #[serde(default)]
    pub command: HashMap<String, KeyAction>,
    /// Characterwise visual-mode mappings.
    #[serde(default)]
    pub visual: HashMap<String, KeyAction>,
    /// Linewise visual-mode mappings.
    #[serde(default)]
    pub visual_line: HashMap<String, KeyAction>,
    /// Blockwise visual-mode mappings.
    #[serde(default)]
    pub visual_block: HashMap<String, KeyAction>,
}

impl KeyAction {
    pub(crate) fn is_pure_motion(&self) -> bool {
        match self {
            KeyAction::Single(action) => action.is_pure_motion(),
            KeyAction::Multiple(actions) => actions.iter().all(Action::is_pure_motion),
            KeyAction::Repeating(_, action) => action.is_pure_motion(),
            KeyAction::None | KeyAction::Nested(_) => false,
        }
    }

    pub(crate) fn is_navigation(&self) -> bool {
        match self {
            KeyAction::Single(action) => action.is_navigation(),
            KeyAction::Multiple(actions) => {
                !actions.is_empty() && actions.iter().all(Action::is_navigation)
            }
            KeyAction::Repeating(_, action) => action.is_navigation(),
            KeyAction::None | KeyAction::Nested(_) => false,
        }
    }

    fn visual_inherited_subset(&self, mode: Mode) -> Option<KeyAction> {
        match self {
            KeyAction::Single(action) if action.is_visual_inherited(mode) => {
                Some(KeyAction::Single(action.clone()))
            }
            KeyAction::Multiple(actions)
                if !actions.is_empty()
                    && actions
                        .iter()
                        .all(|action| action.is_visual_inherited(mode)) =>
            {
                Some(KeyAction::Multiple(actions.clone()))
            }
            KeyAction::Nested(mappings) => {
                let mappings = mappings
                    .iter()
                    .filter_map(|(key, action)| {
                        action
                            .visual_inherited_subset(mode)
                            .map(|action| (key.clone(), action))
                    })
                    .collect::<HashMap<_, _>>();
                (!mappings.is_empty()).then_some(KeyAction::Nested(mappings))
            }
            KeyAction::Repeating(times, action) => action
                .visual_inherited_subset(mode)
                .map(|action| KeyAction::Repeating(*times, Box::new(action))),
            KeyAction::None | KeyAction::Single(_) | KeyAction::Multiple(_) => None,
        }
    }

    pub(crate) fn repeats_last_change(&self) -> bool {
        match self {
            KeyAction::Single(Action::RepeatLastChange)
            | KeyAction::Single(Action::VimletInput(vimlet::Input {
                binding:
                    vimlet::Binding::Command(vimlet::Command {
                        action: vimlet::Action::History(_),
                        ..
                    }),
                ..
            })) => true,
            KeyAction::Multiple(actions) => actions
                .iter()
                .any(|action| matches!(action, Action::RepeatLastChange)),
            KeyAction::Repeating(_, action) => action.repeats_last_change(),
            KeyAction::None | KeyAction::Single(_) | KeyAction::Nested(_) => false,
        }
    }
}

impl Keys {
    pub(crate) fn visual_mappings(&self, mode: Mode) -> HashMap<String, KeyAction> {
        let mut mappings = self
            .normal
            .iter()
            .filter_map(|(key, action)| {
                action
                    .visual_inherited_subset(mode)
                    .map(|action| (key.clone(), action))
            })
            .collect::<HashMap<_, _>>();

        Self::merge_key_mappings(&mut mappings, &self.visual);
        match mode {
            Mode::VisualLine => Self::merge_key_mappings(&mut mappings, &self.visual_line),
            Mode::VisualBlock => Self::merge_key_mappings(&mut mappings, &self.visual_block),
            Mode::Visual | Mode::Normal | Mode::Insert | Mode::Command | Mode::Search => {}
        }
        mappings
    }

    fn merge_key_mappings(
        mappings: &mut HashMap<String, KeyAction>,
        overrides: &HashMap<String, KeyAction>,
    ) {
        for (key, action) in overrides {
            if let (Some(KeyAction::Nested(mappings)), KeyAction::Nested(overrides)) =
                (mappings.get_mut(key), action)
            {
                Self::merge_key_mappings(mappings, overrides);
            } else {
                mappings.insert(key.clone(), action.clone());
            }
        }
    }
}
