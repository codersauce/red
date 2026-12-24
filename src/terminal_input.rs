//! Bounded, order-preserving terminal event collection shared by both clients.

use crate::perf;
use crossterm::event::{self, Event};
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

const RESIZE_BATCH_BUDGET: Duration = Duration::from_millis(16);
const RESIZE_QUIET_PERIOD: Duration = Duration::from_millis(2);
pub(crate) const RESIZE_EVENTS_PER_BATCH: usize = 64;

/// Reads the next ready terminal event while collapsing only adjacent
/// resize notifications. A short, bounded collection window also catches
/// sizes that arrive while a terminal divider is still moving. A key,
/// paste, or other event ends the run without changing input order.
pub fn read_ready_event(pending_events: &mut VecDeque<Event>) -> anyhow::Result<Option<Event>> {
    let first = if let Some(event) = pending_events.pop_front() {
        event
    } else {
        if !event::poll(Duration::from_millis(0))? {
            return Ok(None);
        }
        event::read()?
    };

    if !matches!(first, Event::Resize(_, _)) {
        return Ok(Some(first));
    }

    read_resize_batch(first, pending_events, RESIZE_BATCH_BUDGET, |timeout| {
        if event::poll(timeout)? {
            Ok(Some(event::read()?))
        } else {
            Ok(None)
        }
    })
    .map(Some)
}

pub(crate) fn read_resize_batch(
    first: Event,
    pending_events: &mut VecDeque<Event>,
    budget: Duration,
    mut read: impl FnMut(Duration) -> anyhow::Result<Option<Event>>,
) -> anyhow::Result<Event> {
    let started = Instant::now();
    let queued_before = pending_events.len();
    let mut latest = coalesce_resize_run(first, pending_events);
    let mut count = 1 + queued_before - pending_events.len();
    while pending_events.is_empty() && count < RESIZE_EVENTS_PER_BATCH {
        let remaining = budget.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            break;
        }
        // An isolated resize should not pay the full frame budget. Keep
        // collecting only while more sizes arrive in the same short burst.
        match read(remaining.min(RESIZE_QUIET_PERIOD))? {
            Some(event @ Event::Resize(_, _)) => {
                latest = event;
                count += 1;
            }
            Some(event) => {
                pending_events.push_front(event);
                break;
            }
            None => break,
        }
    }
    perf::increment("resize:batches", 1);
    perf::increment("resize:events_coalesced", count.saturating_sub(1) as u64);
    Ok(latest)
}

pub(crate) fn coalesce_resize_run(first: Event, pending_events: &mut VecDeque<Event>) -> Event {
    let Event::Resize(mut width, mut height) = first else {
        return first;
    };

    while let Some(Event::Resize(next_width, next_height)) = pending_events.front() {
        width = *next_width;
        height = *next_height;
        pending_events.pop_front();
    }

    Event::Resize(width, height)
}

/// Keys from bytes that were read before the editor's own reader started: text,
/// control keys and arrows. Other sequences are left out.
pub(crate) fn typed_events(bytes: &[u8]) -> Vec<Event> {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let text = String::from_utf8_lossy(bytes);
    let mut rest = text.as_ref();
    let mut events = Vec::new();
    while let Some(character) = rest.chars().next() {
        if let Some(sequence) = rest.strip_prefix("\x1b[").or(rest.strip_prefix("\x1bO")) {
            let end = sequence.find(|c: char| ('@'..='~').contains(&c));
            let arrow = match &sequence[..end.map_or(sequence.len(), |end| end + 1)] {
                "A" => Some(KeyCode::Up),
                "B" => Some(KeyCode::Down),
                "C" => Some(KeyCode::Right),
                "D" => Some(KeyCode::Left),
                _ => None,
            };
            events.extend(arrow.map(|code| KeyEvent::new(code, KeyModifiers::NONE)));
            rest = end.map_or("", |end| &sequence[end + 1..]);
            continue;
        }
        rest = &rest[character.len_utf8()..];
        events.push(match character {
            '\r' => KeyEvent::from(KeyCode::Enter),
            '\t' => KeyEvent::from(KeyCode::Tab),
            '\x1b' => KeyEvent::from(KeyCode::Esc),
            '\x7f' => KeyEvent::from(KeyCode::Backspace),
            '\x01'..='\x1a' => {
                let letter = char::from(character as u8 + b'a' - 1);
                KeyEvent::new(KeyCode::Char(letter), KeyModifiers::CONTROL)
            }
            // Other control characters stand for keys that differ between terminals.
            _ if character.is_control() => continue,
            _ if character.is_uppercase() => {
                KeyEvent::new(KeyCode::Char(character), KeyModifiers::SHIFT)
            }
            _ => KeyEvent::from(KeyCode::Char(character)),
        });
    }
    events.into_iter().map(Event::Key).collect()
}

/// Subscribe to terminal appearance notifications and request the current value.
pub fn start_appearance_reports(output: &mut impl std::io::Write) -> std::io::Result<()> {
    if cfg!(unix) {
        output.write_all(b"\x1b[?2031h")?;
    }
    query_appearance(output)
}

/// Request a terminal appearance report without blocking on a reply.
pub fn query_appearance(output: &mut impl std::io::Write) -> std::io::Result<()> {
    if cfg!(unix) {
        output.write_all(b"\x1b[?996n")?;
        output.flush()?;
    }
    Ok(())
}

/// Stop appearance notifications before restoring the terminal.
pub fn stop_appearance_reports(output: &mut impl std::io::Write) -> std::io::Result<()> {
    if cfg!(unix) {
        output.write_all(b"\x1b[?2031l")?;
        output.flush()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    #[test]
    fn typed_bytes_become_the_keys_that_were_pressed() {
        let key = |code| Event::Key(KeyEvent::from(code));
        let with = |code, modifiers| Event::Key(KeyEvent::new(code, modifiers));
        assert_eq!(
            typed_events("iaÉ\r\t\x7f\x1b:\x17\x1b[A\x1bOD\x1b[3~\0x\x1b[".as_bytes()),
            [
                key(KeyCode::Char('i')),
                key(KeyCode::Char('a')),
                with(KeyCode::Char('É'), KeyModifiers::SHIFT),
                key(KeyCode::Enter),
                key(KeyCode::Tab),
                key(KeyCode::Backspace),
                key(KeyCode::Esc),
                key(KeyCode::Char(':')),
                with(KeyCode::Char('w'), KeyModifiers::CONTROL),
                key(KeyCode::Up),
                key(KeyCode::Left),
                key(KeyCode::Char('x')),
            ]
        );
    }
}
