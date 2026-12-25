//! Maps Crossterm keys to the physical keys Ghostty encodes.
//!
//! Crossterm reports the produced character, so the physical key is inferred from a US
//! layout. It only matters to programs that ask for the Kitty protocol; the text and
//! modifiers are exact either way.

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ghostty_vt::key::{Action, Event, Key, Mods};

/// Fills `event` from `key`. Returns false for input a terminal has no bytes for.
pub(super) fn fill(event: &mut Event, key: &KeyEvent) -> bool {
    let action = match key.kind {
        KeyEventKind::Press => Action::Press,
        KeyEventKind::Repeat => Action::Repeat,
        KeyEventKind::Release => return false,
    };
    let mut mods = modifiers(key.modifiers);
    let mut text = None;
    let mut unshifted = None;
    let physical = match key.code {
        KeyCode::Char(c) => {
            let (physical, base) = character(c);
            text = Some(c);
            unshifted = Some(base);
            physical
        }
        KeyCode::Null => {
            mods |= Mods::CTRL;
            text = Some(' ');
            unshifted = Some(' ');
            Key::Space
        }
        KeyCode::BackTab => {
            mods |= Mods::SHIFT;
            Key::Tab
        }
        KeyCode::Backspace => Key::Backspace,
        KeyCode::Enter => Key::Enter,
        KeyCode::Left => Key::ArrowLeft,
        KeyCode::Right => Key::ArrowRight,
        KeyCode::Up => Key::ArrowUp,
        KeyCode::Down => Key::ArrowDown,
        KeyCode::Home => Key::Home,
        KeyCode::End => Key::End,
        KeyCode::PageUp => Key::PageUp,
        KeyCode::PageDown => Key::PageDown,
        KeyCode::Tab => Key::Tab,
        KeyCode::Delete => Key::Delete,
        KeyCode::Insert => Key::Insert,
        KeyCode::Esc => Key::Escape,
        KeyCode::Menu => Key::ContextMenu,
        KeyCode::F(number @ 1..=25) => offset(Key::F1, i32::from(number) - 1),
        _ => return false,
    };
    // Shift already did its work when it selected another character.
    let consumed = if text.is_some() && text != unshifted {
        Mods::SHIFT
    } else {
        Mods::empty()
    };
    event
        .set_action(action)
        .set_key(physical)
        .set_mods(mods)
        .set_consumed_mods(consumed)
        .set_utf8(text.map(String::from))
        .set_unshifted_codepoint(unshifted.unwrap_or('\0'));
    true
}

/// Control keys that share a byte with Escape, Tab or Enter.
pub(super) fn control_byte(key: &KeyEvent) -> Option<u8> {
    match (key.code, key.modifiers) {
        (KeyCode::Char('['), KeyModifiers::CONTROL) => Some(0x1b),
        (KeyCode::Char('i'), KeyModifiers::CONTROL) => Some(b'\t'),
        (KeyCode::Char('m'), KeyModifiers::CONTROL) => Some(b'\r'),
        _ => None,
    }
}

pub(super) fn modifiers(modifiers: KeyModifiers) -> Mods {
    [
        (KeyModifiers::SHIFT, Mods::SHIFT),
        (KeyModifiers::CONTROL, Mods::CTRL),
        (KeyModifiers::ALT | KeyModifiers::META, Mods::ALT),
        (KeyModifiers::SUPER, Mods::SUPER),
    ]
    .into_iter()
    .filter(|(from, _)| modifiers.intersects(*from))
    .fold(Mods::empty(), |mods, (_, to)| mods | to)
}

fn offset(first: Key, by: i32) -> Key {
    Key::try_from(first as i32 + by).unwrap_or(Key::Unidentified)
}

/// The key that types `c`, and the character that key types without Shift.
fn character(c: char) -> (Key, char) {
    const SHIFTED: &str = "~|{}<>)!@#$%^&*(+_:\"?";
    const PLAIN: &str = "`\\[],.0123456789=-;'/";
    let base = SHIFTED
        .chars()
        .position(|shifted| shifted == c)
        .and_then(|at| PLAIN.chars().nth(at))
        .unwrap_or(c)
        .to_ascii_lowercase();
    let key = match base {
        'a'..='z' => offset(Key::A, base as i32 - 'a' as i32),
        '0'..='9' => offset(Key::Digit0, base as i32 - '0' as i32),
        '`' => Key::Backquote,
        '\\' => Key::Backslash,
        '[' => Key::BracketLeft,
        ']' => Key::BracketRight,
        ',' => Key::Comma,
        '.' => Key::Period,
        '=' => Key::Equal,
        '-' => Key::Minus,
        ';' => Key::Semicolon,
        '\'' => Key::Quote,
        '/' => Key::Slash,
        ' ' => Key::Space,
        _ => Key::Unidentified,
    };
    (key, base)
}
