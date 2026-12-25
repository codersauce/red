//! When Flare has the keyboard, and what its keys ask for.
//!
//! Keys only become wishes here. [`Editor::service_guide`] carries them out.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEventKind};

use crate::{
    color::Color,
    editor::{Action, Editor, KeyAction, Mode},
    guide::{KEY, NAME},
    ui::{
        guide::{GuideKey, GuideLayer},
        guide_light::Glow,
    },
};

/// `u` and digits act at once only if no letter follows: "use tabs" starts with one.
pub(super) const KEY_OR_WORD: Duration = Duration::from_millis(280);

/// Who has the keyboard while the layer is open but does not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Away {
    /// A menu that the guide opened. The layer takes over again when it closes.
    Menu(Mode),
    /// The user clicked into the editor and keeps the layer beside their work.
    Editor,
}

/// A letter that is a shortcut if no word follows.
pub(super) struct HeldKey {
    pub(super) pressed: Instant,
    typed: char,
    pub(super) wish: GuideKey,
    /// The time is over. A busy editor may not have read the next letter yet, so the
    /// shortcut counts when red has looked for input once more.
    pub(super) due: bool,
}

impl Editor {
    pub(in crate::editor) fn guide_is_open(&self) -> bool {
        self.guide.open
    }

    pub(in crate::editor) fn guide_has_keyboard(&self) -> bool {
        self.guide.open && self.guide.away.is_none()
    }

    pub(in crate::editor) fn guide_covers_terminal(&self) -> bool {
        self.guide_has_keyboard()
            && self.active_live_terminal().is_some()
            && !self.panel_manager.has_focused_panel()
    }

    pub(in crate::editor) fn guide_cursor_position(&self) -> Option<(usize, usize)> {
        if self.guide.motion.light.is_waking(Instant::now()) {
            return None;
        }
        self.guide.layer.cursor()
    }

    /// The text cursor is part of the light while the layer has the keyboard.
    pub(in crate::editor) fn guide_cursor_color(&self) -> Option<Color> {
        self.guide_has_keyboard()
            .then(|| Glow::new(&self.theme).ember)
    }

    pub(in crate::editor) fn toggle_guide(&mut self) {
        if self.guide_has_keyboard() {
            self.close_guide();
            return;
        }
        if !GuideLayer::fits(usize::from(self.size.0), usize::from(self.size.1)) {
            self.set_legacy_message(Some(format!("{NAME} needs a larger screen")));
            return;
        }
        self.close_guide_menu();
        self.waiting_key_action = None;
        self.waiting_command = None;
        self.clear_keymap_hints();
        let motion = &mut self.guide.motion;
        motion.light.still = self.config.agent.reduced_motion;
        if !self.guide.open {
            motion.wake(Instant::now());
        }
        self.guide.layer.still = self.config.agent.reduced_motion;
        self.guide.layer.suggestions = self.guide_suggestions();
        self.guide.open = true;
        self.guide.lost = false;
        self.guide.away = None;
        self.guide.closed_at = None;
        self.guide.dirty = true;
    }

    /// Whether something that a command opened takes the user's keys: a menu, a dialog or
    /// the mode for resizing.
    pub(super) fn menu_is_open(&self) -> bool {
        self.current_dialog.is_some()
            || self.keyboard_shortcuts.is_some()
            || self.pane_resize_mode.is_some()
    }

    /// Closes a menu that the guide opened, so that it never waits behind the layer.
    pub(super) fn close_guide_menu(&mut self) {
        if matches!(self.guide.away, Some(Away::Menu(_))) {
            self.current_dialog = None;
            self.keyboard_shortcuts = None;
            self.pane_resize_mode = None;
            self.guide.away = None;
        }
    }

    pub(super) fn close_guide(&mut self) {
        self.guide.open = false;
        self.guide.away = None;
        self.guide.held_key = None;
        self.guide.closed_at = Some(Instant::now());
        self.guide.arrows.clear();
        self.guide.motion.leave(Instant::now());
        self.stop_guide();
        self.guide.dirty = true;
    }

    /// The first look at every event. `None` leaves it to the rest of the editor.
    pub(in crate::editor) fn guide_event(&mut self, event: &Event) -> Option<Option<KeyAction>> {
        if self.opens_guide(event) {
            self.toggle_guide();
            self.service_background_before_next_input = true;
            return Some(None);
        }
        let pressed = matches!(event, Event::Key(key) if key.kind != KeyEventKind::Release);
        if pressed && self.guide.motion.light.skip() {
            self.guide.dirty = true;
        }
        if !self.guide.open {
            return None;
        }
        match event {
            Event::Mouse(mouse) => {
                let rect = self.guide.layer.rect();
                let (x, y) = (usize::from(mouse.column), usize::from(mouse.row));
                let inside = (rect.x..rect.x + rect.width).contains(&x)
                    && (rect.y..rect.y + rect.height).contains(&y);
                // A question keeps the keyboard until it is answered.
                let asking = self.guide.consent.asking.is_some();
                if matches!(mouse.kind, MouseEventKind::Down(_)) && !asking {
                    self.guide.dirty = true;
                    if inside {
                        self.guide.away = None;
                    } else if self.guide.away.is_none() {
                        self.guide.away = Some(Away::Editor);
                        self.give_up_late_result();
                    }
                }
                inside.then_some(None)
            }
            Event::Key(_) | Event::Paste(_) if self.guide.away.is_none() => {
                self.guide_key(event);
                self.guide.dirty = true;
                self.service_background_before_next_input = true;
                Some(None)
            }
            _ => None,
        }
    }

    /// The key opens the layer unless the user bound it to something else, in Normal mode
    /// or in the current one.
    pub(in crate::editor) fn opens_guide(&self, event: &Event) -> bool {
        if !matches!(event, Event::Key(key) if key.kind == KeyEventKind::Press)
            || Self::key_string_for_event(event).as_deref() != Some(KEY)
        {
            return false;
        }
        let keys = &self.config.keys;
        let is_free = |keys: &HashMap<String, KeyAction>| {
            keys.get(KEY)
                .is_none_or(|action| *action == KeyAction::Single(Action::Guide))
        };
        let in_mode = match self.mode {
            Mode::Insert => is_free(&keys.insert),
            Mode::Command => is_free(&keys.command),
            Mode::Visual => is_free(&keys.visual),
            Mode::VisualLine => is_free(&keys.visual) && is_free(&keys.visual_line),
            Mode::VisualBlock => is_free(&keys.visual) && is_free(&keys.visual_block),
            _ => true,
        };
        // Without AI there is nothing to open, and a program may have a use for the key.
        let for_program =
            self.config.disable_ai && !self.guide.open && self.focused_terminal().is_some();
        is_free(&keys.normal) && in_mode && !for_program
    }

    pub(super) fn guide_key(&mut self, event: &Event) {
        if let Event::Key(key) = event {
            if key.kind == KeyEventKind::Release {
                return;
            }
            if key.code == KeyCode::F(1) {
                // The footer names this key, as in every other surface.
                self.open_keyboard_shortcuts(None, None);
                self.guide.away = Some(Away::Menu(self.mode));
                return;
            }
        }
        if let Some(HeldKey { typed, wish, .. }) = self.guide.held_key.take() {
            let more_text = matches!(
                event,
                Event::Paste(_)
                    | Event::Key(KeyEvent {
                        code: KeyCode::Char(_) | KeyCode::Backspace | KeyCode::Enter,
                        modifiers: KeyModifiers::NONE | KeyModifiers::SHIFT,
                        ..
                    })
            );
            if more_text {
                self.guide.layer.type_text(&typed.to_string());
            } else {
                self.guide.wishes.push_back(wish);
            }
        }
        let wish = self.guide.layer.handle(event);
        self.guide.motion.light.typed(Instant::now());
        self.guide.typed_at = (wish == GuideKey::Taken).then(Instant::now);
        match (&wish, event) {
            (GuideKey::Taken, _) => {}
            // These two only touch the layer, so they need not wait.
            (GuideKey::Close, _) => self.close_guide(),
            (GuideKey::Stop, _) => self.stop_guide(),
            (
                GuideKey::Undo | GuideKey::Offer(_),
                Event::Key(KeyEvent {
                    code: KeyCode::Char(typed),
                    ..
                }),
            ) => {
                self.guide.held_key = Some(HeldKey {
                    pressed: Instant::now(),
                    typed: *typed,
                    wish,
                    due: false,
                });
            }
            _ => self.guide.wishes.push_back(wish),
        }
    }

    /// Gives the keyboard to a menu that a command opened, also if it comes late.
    pub(super) fn watch_guide_menu(&mut self) {
        let Some(until) = self.guide.opening else {
            return;
        };
        let open = self.current_dialog.is_some() || self.keyboard_shortcuts.is_some();
        if open && self.guide.away.is_none() {
            self.guide.away = Some(Away::Menu(self.mode));
        }
        if open || until <= Instant::now() {
            self.guide.opening = None;
        }
    }
}
