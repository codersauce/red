//! Vim's `"` prefix: the register that the next command reads or writes.
//!
//! Vimlet always yanks, deletes and pastes through the unnamed register. This module lends it
//! the selected register for a paste, and moves what a yank or delete wrote afterwards.

use super::{red_register, FileVim};
use crate::clipboard::PrimarySelection;
use crate::editing::ContentKind;
use crate::editor::{Action, Content, Editor, KeyAction, DEFAULT_REGISTER};
use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, MouseEventKind};
use vimlet::{Input, Key, Register, Registers, Shape};

const BLACK_HOLE: char = '_';
const REGISTER_NAMES: &str = "register must be a letter, a digit or one of \" - + * _";

/// A `"` prefix, from the quote until the command that uses it ends.
pub(super) struct SelectedRegister {
    /// `None` until the key after the quote names it.
    name: Option<char>,
    /// The count typed before the quote. Vim multiplies it by the one after the name.
    count: Option<u16>,
    /// Vimlet's registers before the command.
    before: Registers,
    /// For a paste, the revision of the unnamed register once it holds this register's text.
    loan: Option<u64>,
}

/// What `.` needs to know beyond vimlet's own recipe.
#[derive(Default, Clone, Copy)]
pub(super) struct LastChange {
    register: Option<char>,
    paste: bool,
}

/// The facts about a command that decide what `.` repeats.
#[derive(Clone, Copy)]
pub(super) struct CommandUse {
    pub(super) paste: bool,
    /// `P` over a selection does not store the text that it replaces.
    keeps_registers: bool,
    repeat: bool,
    /// Typing in Insert mode and history commands leave the last change alone.
    changes_repeat: bool,
    revision: u64,
}

impl CommandUse {
    pub(super) fn new(input: &Input, inserting: bool, revision: u64) -> Self {
        let action = match &input.binding {
            vimlet::Binding::Command(command) => Some(&command.action),
            _ => None,
        };
        Self {
            paste: matches!(action, Some(vimlet::Action::Paste { .. })),
            keeps_registers: matches!(action, Some(vimlet::Action::Paste { before: true })),
            repeat: matches!(action, Some(vimlet::Action::Repeat)),
            changes_repeat: !inserting && !matches!(action, Some(vimlet::Action::History(_))),
            revision,
        }
    }

    /// An operator whose search target was just confirmed.
    pub(super) fn searched_operator(revision: u64) -> Self {
        Self {
            paste: false,
            keeps_registers: false,
            repeat: false,
            changes_repeat: true,
            revision,
        }
    }
}

/// What to do with a command once its register is known.
#[derive(PartialEq, Eq)]
pub(super) enum RegisterUse {
    Ready,
    /// Pasting an empty register over a selection only deletes the selection.
    Empty,
    Cancel,
}

impl FileVim {
    /// A `"` prefix was typed and its command has not ended.
    pub(in crate::editor) fn register_pending(&self) -> bool {
        self.register.is_some()
    }

    /// The prefix names a register other than the unnamed one, which a paste must borrow.
    pub(super) fn borrows_register(&self) -> bool {
        self.register
            .as_ref()
            .and_then(|selected| selected.name)
            .is_some_and(|name| name != DEFAULT_REGISTER)
    }

    pub(in crate::editor) fn forget_register(&mut self) {
        self.register = None;
    }

    /// A change that vimlet did not make has no register to repeat with.
    pub(in crate::editor) fn forget_repeat_register(&mut self) {
        self.last_change = LastChange::default();
    }
}

fn is_register(name: char) -> bool {
    name.is_ascii_alphanumeric() || matches!(name, DEFAULT_REGISTER | '-' | '+' | '*' | BLACK_HOLE)
}

/// Registers of Vim that Red does not have.
fn is_missing_register(name: char) -> bool {
    matches!(name, '.' | '%' | '#' | ':' | '/' | '=')
}

fn is_clipboard(name: char) -> bool {
    matches!(name, '+' | '*')
}

pub(in crate::editor) fn vim_register(content: &Content) -> Register {
    match content.kind {
        ContentKind::Linewise => Register::from_text(content.text.as_str(), Shape::Line),
        ContentKind::Charwise => Register::from_text(content.text.as_str(), Shape::Character),
        ContentKind::Blockwise => Register::from_text(
            content.text.strip_suffix('\n').unwrap_or(&content.text),
            Shape::Block { width: 1 },
        ),
    }
}

/// The text of a register. Red shows a recorded macro in key notation, but the text of the
/// macro is the keys themselves.
fn stored_register(shown: Option<&Content>, bank: &Registers, name: char) -> Option<Register> {
    let recorded = bank.get(name).filter(|register| {
        shown.is_none_or(|content| {
            let keys = register.playback();
            content.kind == ContentKind::Charwise
                && content.text
                    == keys
                        .iter()
                        .map(Editor::file_macro_notation)
                        .collect::<String>()
        })
    });
    recorded.cloned().or_else(|| shown.map(vim_register))
}

/// Appends as Vim does for an uppercase name. Only characterwise text joins the last line.
fn append(old: &Register, new: &Register) -> Register {
    let mut text = old.text().to_owned();
    let shape = match (old.shape(), new.shape()) {
        (_, Shape::Line) => Shape::Line,
        (shape, _) => shape,
    };
    if shape != Shape::Character && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(new.text());
    if shape == Shape::Line && !text.ends_with('\n') {
        text.push('\n');
    }
    Register::from_text(text, shape)
}

/// Whether the action can still use the selected register.
fn uses_register(action: &KeyAction) -> bool {
    match action {
        KeyAction::Single(action) => {
            matches!(action, Action::VimletInput(_) | Action::RepeatLastChange)
        }
        KeyAction::Repeating(_, action) => uses_register(action),
        _ => false,
    }
}

impl Editor {
    /// Handles the quote and the register name. Other keys go on to their bindings.
    pub(in crate::editor) fn register_prefix_input(&mut self, event: &Event) -> Option<KeyAction> {
        let Event::Key(key) = event else { return None };
        if !matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) {
            return None;
        }
        let selected = self.file_vim.register.as_ref();
        let named = selected.is_some_and(|selected| selected.name.is_some());
        let quote = key.code == KeyCode::Char('"')
            && matches!(key.modifiers, KeyModifiers::NONE | KeyModifiers::SHIFT)
            && !self.file_vim.pending()
            && !self.file_vim.state.awaiting_macro_register()
            && self.pending_mark_action.is_none()
            && self.config.editing_model != crate::config::EditingModel::Helix
            && !self.quote_is_mapped();
        if quote && (selected.is_none() || named) {
            // Another prefix replaces the first one, but keeps its count.
            let before = selected.and_then(|selected| selected.count);
            let count = match (before, self.repeater.take()) {
                (Some(before), Some(count)) => Some(before.saturating_mul(count)),
                (before, count) => before.or(count),
            };
            self.file_vim.register = Some(SelectedRegister {
                name: None,
                count,
                before: self.file_vim.session.registers().clone(),
                loan: None,
            });
            self.waiting_command = Some("\"".into());
            return Some(KeyAction::None);
        }
        self.file_vim.register.as_ref()?;

        if !named {
            let name = match crate::keyboard::modal_key(*key) {
                Some(Key::Char(name)) if is_register(name) || is_missing_register(name) => name,
                Some(Key::Escape) => {
                    self.cancel_register_prefix();
                    return Some(KeyAction::None);
                }
                _ => {
                    self.cancel_register_prefix();
                    self.set_legacy_message(Some(REGISTER_NAMES.into()));
                    return Some(KeyAction::None);
                }
            };
            if self.has_multi_cursor_session() {
                self.cancel_register_prefix();
                self.set_legacy_message(Some(
                    "registers cannot be selected with several cursors".into(),
                ));
                return Some(KeyAction::None);
            }
            if let Some(selected) = &mut self.file_vim.register {
                selected.name = Some(name);
            }
            self.waiting_command = Some(format!("\"{name}"));
            return Some(KeyAction::None);
        }

        if self.file_vim.pending() {
            return None;
        }
        if key.code == KeyCode::Esc {
            self.cancel_register_prefix();
            // In Visual mode, Escape also ends the selection.
            return self.is_normal().then_some(KeyAction::None);
        }
        let name = self.file_vim.register.as_ref().and_then(|r| r.name);
        if let Some(name) = name.filter(|name| is_missing_register(*name)) {
            // Without the register, a paste would insert unrelated text.
            self.cancel_register_prefix();
            self.set_legacy_message(Some(format!("register {name} is not supported")));
            return Some(KeyAction::None);
        }
        let digit = matches!(key.code, KeyCode::Char(c) if c.is_ascii_digit()
            && (c != '0' || self.repeater.is_some()));
        if !digit {
            self.waiting_command = None;
            let count = self.file_vim.register.as_mut().and_then(|r| r.count.take());
            if let Some(count) = count {
                self.repeater = Some(count.saturating_mul(self.repeater.unwrap_or(1)));
            }
        }
        None
    }

    fn quote_is_mapped(&self) -> bool {
        if self.is_normal() {
            self.config.keys.normal.contains_key("\"")
        } else {
            self.config
                .keys
                .visual_mappings(self.mode)
                .contains_key("\"")
        }
    }

    fn cancel_register_prefix(&mut self) {
        self.file_vim.forget_register();
        self.waiting_command = None;
        self.repeater = None;
    }

    /// Drops the register once a key starts something that cannot use it, such as a motion.
    pub(in crate::editor) fn settle_register_prefix(
        &mut self,
        event: &Event,
        action: Option<&KeyAction>,
    ) {
        let input = match event {
            Event::Key(key) => key.kind != KeyEventKind::Release,
            Event::Mouse(mouse) => mouse.kind != MouseEventKind::Moved,
            _ => false,
        };
        if !input {
            return;
        }
        let Some(selected) = &self.file_vim.register else {
            return;
        };
        let waiting = selected.name.is_none() && matches!(event, Event::Key(_))
            || self.file_vim.pending()
            || matches!(action, Some(KeyAction::None)) && self.waiting_command.is_some()
            || action.is_none() && self.repeater.is_some();
        if !waiting && !action.is_some_and(uses_register) {
            self.file_vim.forget_register();
            if matches!(event, Event::Mouse(_)) {
                self.waiting_command = None;
                self.repeater = None;
            }
        }
    }

    /// Prepares the selected or repeated register.
    pub(super) async fn begin_register_use(&mut self, command: &CommandUse) -> RegisterUse {
        let last = self.file_vim.last_change;
        if let Some(name) = last.register.filter(|_| command.repeat) {
            // The change repeats with its own register, even after another prefix.
            // Numbered registers step through the earlier deletes.
            let name = match name {
                '1'..='8' => char::from(name as u8 + 1),
                _ => name,
            };
            self.file_vim.register = Some(SelectedRegister {
                name: Some(name),
                count: None,
                before: self.file_vim.session.registers().clone(),
                loan: None,
            });
        }
        let Some(name) = self.file_vim.register.as_ref().and_then(|r| r.name) else {
            return RegisterUse::Ready;
        };
        if name == DEFAULT_REGISTER || !(command.paste || command.repeat && last.paste) {
            return RegisterUse::Ready;
        }
        match self.read_register(name).await {
            Ok(Some(register)) => {
                let bank = self.file_vim.session.registers_mut();
                bank.set(DEFAULT_REGISTER, register);
                self.file_vim.register_revision = bank.unnamed_revision();
                if let Some(selected) = &mut self.file_vim.register {
                    selected.loan = Some(self.file_vim.register_revision);
                }
                RegisterUse::Ready
            }
            result => {
                let empty = result.is_ok();
                self.set_legacy_message(Some(match result {
                    Err(error) => error,
                    _ => format!("nothing in register {name}"),
                }));
                self.file_vim.forget_register();
                if empty && command.paste && self.is_visual() {
                    if command.keeps_registers {
                        self.file_vim.register = Some(SelectedRegister {
                            name: Some(BLACK_HOLE),
                            count: None,
                            before: self.file_vim.session.registers().clone(),
                            loan: None,
                        });
                    }
                    RegisterUse::Empty
                } else {
                    RegisterUse::Cancel
                }
            }
        }
    }

    /// The register that `Ctrl-r` inserts, or a message that says why there is none.
    pub(in crate::editor) async fn register_to_insert(
        &mut self,
        name: char,
    ) -> Result<Register, String> {
        if is_missing_register(name) {
            return Err(format!("register {name} is not supported"));
        }
        if !is_register(name) {
            return Err(REGISTER_NAMES.into());
        }
        if name == DEFAULT_REGISTER {
            self.refresh_default_register_from_system_clipboard().await;
        }
        self.read_register(name)
            .await?
            .ok_or_else(|| format!("nothing in register {name}"))
    }

    async fn read_register(&mut self, name: char) -> Result<Option<Register>, String> {
        if name == BLACK_HOLE {
            return Ok(None);
        }
        let name = name.to_ascii_lowercase();
        let stored = self.registers.get(&name).cloned();
        if is_clipboard(name) {
            let text = self.read_clipboard_register(name).await?;
            // The clipboard has no shape. Text that Red put there keeps the one it had.
            let known = [name, DEFAULT_REGISTER]
                .iter()
                .filter_map(|name| self.registers.get(name))
                .find(|content| Some(&content.text) == text.as_ref());
            if let Some(known) = known {
                return Ok(Some(vim_register(known)));
            }
            return Ok(match (text, stored) {
                (Some(text), _) if text.ends_with('\n') => {
                    Some(Register::from_text(text, Shape::Line))
                }
                (Some(text), _) => Some(Register::from_text(text, Shape::Character)),
                (None, Some(stored))
                    if self.clipboard.uses_saved_yank()
                        || name == '*'
                            && self.clipboard.primary_selection()
                                == PrimarySelection::WriteOnly =>
                {
                    Some(vim_register(&stored))
                }
                (None, _) => None,
            });
        }
        Ok(stored_register(
            stored.as_ref(),
            self.file_vim.session.registers(),
            name,
        ))
    }

    /// Platforms without a primary selection give `*` the system clipboard, like Neovim.
    fn uses_primary_selection(&self, name: char) -> bool {
        name == '*' && self.clipboard.primary_selection() != PrimarySelection::Unavailable
    }

    async fn read_clipboard_register(&mut self, name: char) -> Result<Option<String>, String> {
        if !self.config.clipboard.enabled {
            return Err("the clipboard is disabled".into());
        }
        if self.uses_primary_selection(name) {
            self.clipboard.read_primary().await
        } else {
            self.clipboard.read_text().await
        }
        .map_err(|error| format!("clipboard read failed: {error}"))
    }

    async fn write_clipboard_register(&mut self, name: char, text: &str) -> Result<(), String> {
        if !self.config.clipboard.enabled {
            return Err("the clipboard is disabled; text kept in Red's register".into());
        }
        if self.uses_primary_selection(name) {
            self.clipboard.copy_primary(text, &mut self.stdout).await
        } else {
            self.clipboard
                .copy_system_for_edit(text, &mut self.stdout)
                .await
        }
        .map_err(|error| format!("clipboard write failed: {error}"))
    }

    /// Copies what vimlet just wrote into Red's registers, or into the selected one.
    pub(super) async fn store_vim_registers(&mut self, vim: &mut FileVim) {
        let selected = vim
            .register
            .as_ref()
            .filter(|selected| selected.loan.is_none())
            .and_then(|selected| Some((selected.name?, selected.before.clone())));
        let written = vim.session.registers().get(DEFAULT_REGISTER).cloned();
        let mut unnamed = written.clone();
        if let Some(((name, mut bank), written)) = selected
            .filter(|(name, _)| *name != DEFAULT_REGISTER)
            .zip(written)
        {
            unnamed = None;
            if name != BLACK_HOLE {
                // A delete of whole lines also shifts the numbered registers.
                for digit in '1'..='9' {
                    if let Some(register) = vim.session.registers().get(digit) {
                        bank.set(digit, register.clone());
                    }
                }
                let lower = name.to_ascii_lowercase();
                let old = stored_register(self.registers.get(&lower), &bank, lower);
                let register = match old.filter(|_| name.is_ascii_uppercase()) {
                    Some(old) => append(&old, &written),
                    None => written,
                };
                let content = red_register(&register);
                if is_clipboard(name) {
                    if let Err(error) = self.write_clipboard_register(name, &content.text).await {
                        self.clipboard_notice = Some(error);
                    }
                }
                bank.set(lower, register.clone());
                bank.set(DEFAULT_REGISTER, register);
                self.registers.insert(lower, content.clone());
                self.registers.insert(DEFAULT_REGISTER, content);
            }
            *vim.session.registers_mut() = bank;
        }
        vim.register_revision = vim.session.registers().unnamed_revision();
        for (name, register) in vim
            .session
            .registers()
            .iter()
            .filter(|(name, _)| name.is_ascii_digit() || *name == '-')
        {
            self.registers.insert(name, red_register(register));
        }
        if let Some(register) = unnamed {
            self.set_default_register(red_register(&register));
        }
    }

    /// Ends the prefix with its command. A command that still waits for keys keeps it.
    pub(super) fn end_register_use(&self, vim: &mut FileVim, command: CommandUse) {
        if vim.state.has_pending_input() || vim.search.is_some() {
            return;
        }
        let selected = vim.register.take();
        let name = selected.as_ref().and_then(|selected| selected.name);
        if let Some(selected) = selected {
            // The revision moves on when pasting over a selection stores the replaced text.
            let bank = vim.session.registers_mut();
            if selected.loan == Some(bank.unnamed_revision()) {
                *bank = selected.before;
                vim.register_revision = bank.unnamed_revision();
            }
        }
        if command.repeat {
            vim.last_change.register = name.or(vim.last_change.register);
        } else if command.changes_repeat && self.current_buffer().revision() != command.revision {
            vim.last_change = LastChange {
                register: name,
                paste: command.paste,
            };
        }
    }
}
