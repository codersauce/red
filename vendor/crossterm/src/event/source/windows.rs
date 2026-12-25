use std::time::Duration;

use crossterm_winapi::{Console, Handle, InputRecord};

use crate::event::{
    sys::windows::{parse::MouseButtonsPressed, poll::WinApiPoll},
    Event,
};

#[cfg(feature = "event-stream")]
use crate::event::sys::Waker;
use crate::event::{
    source::{
        parser::{Parser, QUIET_END},
        EventSource,
    },
    sys::windows::parse::{handle_key_event, handle_mouse_event, typed_character},
    timeout::PollTimeout,
    InternalEvent,
};

pub(crate) struct WindowsEventSource {
    console: Console,
    poll: WinApiPoll,
    surrogate_buffer: Option<u16>,
    mouse_buttons_pressed: MouseButtonsPressed,
    /// Only for bytes that were put back. The console itself gives events.
    parser: Parser,
}

impl WindowsEventSource {
    pub(crate) fn new() -> std::io::Result<WindowsEventSource> {
        let console = Console::from(Handle::current_in_handle()?);
        Ok(WindowsEventSource {
            console,

            #[cfg(not(feature = "event-stream"))]
            poll: WinApiPoll::new(),
            #[cfg(feature = "event-stream")]
            poll: WinApiPoll::new()?,

            surrogate_buffer: None,
            mouse_buttons_pressed: MouseButtonsPressed::default(),
            parser: Parser::with_quiet_end(QUIET_END),
        })
    }
}

impl EventSource for WindowsEventSource {
    fn try_read(&mut self, timeout: Option<Duration>) -> std::io::Result<Option<InternalEvent>> {
        if let Some(event) = self.parser.next() {
            return Ok(Some(event));
        }

        let poll_timeout = PollTimeout::new(timeout);

        loop {
            let timeout = self.parser.poll_timeout(poll_timeout.leftover());
            if let Some(event_ready) = self.poll.poll(timeout)? {
                let number = self.console.number_of_console_input_events()?;
                if event_ready && number != 0 {
                    let event = match self.console.read_single_input_event()? {
                        // What was put back can stop inside a sequence. Its rest comes as keys.
                        InputRecord::KeyEvent(record) if self.parser.is_inside_sequence() => {
                            if let Some(typed) =
                                typed_character(&record, &mut self.surrogate_buffer)
                            {
                                self.parser.advance(typed.to_string().as_bytes(), true);
                            }
                            if let Some(event) = self.parser.next() {
                                return Ok(Some(event));
                            }
                            None
                        }
                        InputRecord::KeyEvent(record) => {
                            handle_key_event(record, &mut self.surrogate_buffer)
                        }
                        InputRecord::MouseEvent(record) => {
                            let mouse_event =
                                handle_mouse_event(record, &self.mouse_buttons_pressed);
                            self.mouse_buttons_pressed = MouseButtonsPressed {
                                left: record.button_state.left_button(),
                                right: record.button_state.right_button(),
                                middle: record.button_state.middle_button(),
                            };

                            mouse_event
                        }
                        InputRecord::WindowBufferSizeEvent(record) => {
                            // windows starts counting at 0, unix at 1, add one to replicate unix behaviour.
                            Some(Event::Resize(
                                record.size.x as u16 + 1,
                                record.size.y as u16 + 1,
                            ))
                        }
                        InputRecord::FocusEvent(record) => {
                            let event = if record.set_focus {
                                Event::FocusGained
                            } else {
                                Event::FocusLost
                            };
                            Some(event)
                        }
                        _ => None,
                    };

                    if let Some(event) = event {
                        return Ok(Some(InternalEvent::Event(event)));
                    }
                }
            } else if let Some(event) = self.parser.next_after_timeout() {
                // Only now, as the rest may have been waiting while the program was busy.
                return Ok(Some(event));
            }

            if poll_timeout.elapsed() {
                return Ok(None);
            }
        }
    }

    fn unread(&mut self, bytes: &[u8], more: bool) {
        self.parser.advance(bytes, more);
    }

    #[cfg(feature = "event-stream")]
    fn waker(&self) -> Waker {
        self.poll.waker()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::KeyCode;
    use winapi::um::{
        consoleapi::AllocConsole,
        wincon::{FlushConsoleInputBuffer, WriteConsoleInputW, INPUT_RECORD, KEY_EVENT},
    };

    /// Puts the keys of `text` into the console, as it does with a paste.
    fn type_in(text: &str) {
        let mut records = Vec::new();
        for unit in text.encode_utf16() {
            for down in [1, 0] {
                // INPUT_RECORD is a Windows POD record.
                let mut record: INPUT_RECORD = unsafe { std::mem::zeroed() };
                record.EventType = KEY_EVENT;
                unsafe {
                    let key = record.Event.KeyEvent_mut();
                    key.bKeyDown = down;
                    key.wRepeatCount = 1;
                    *key.uChar.UnicodeChar_mut() = unit;
                }
                records.push(record);
            }
        }
        let console = Handle::current_in_handle().unwrap();
        let (count, mut written) = (records.len() as u32, 0);
        let ok = unsafe { WriteConsoleInputW(*console, records.as_ptr(), count, &mut written) };
        assert!(ok != 0 && written == count, "{}", std::io::Error::last_os_error());
    }

    #[test]
    fn red_reads_the_waiting_rest_of_a_paste_after_a_long_pause() {
        // Fails if there is a console already, which is just as good.
        unsafe { AllocConsole() };
        let mut source = WindowsEventSource::new().unwrap();
        unsafe { FlushConsoleInputBuffer(*Handle::current_in_handle().unwrap()) };

        source.unread(b"\x1b[200~:q!", true);
        type_in("\rd\u{1F600}d");
        std::thread::sleep(QUIET_END * 2);

        let started = std::time::Instant::now();
        let mut events = Vec::new();
        while events.is_empty() && started.elapsed() < Duration::from_secs(5) {
            // The editor asks without waiting, too.
            events.extend(source.try_read(Some(Duration::ZERO)).unwrap());
        }
        let paste = Event::Paste(":q!\rd\u{1F600}d".into());
        assert_eq!(events, [InternalEvent::Event(paste)]);

        // Esc was a key of its own, so it doesn't become Alt with the one that waits.
        source.unread(b"\x1b", false);
        type_in(":");
        std::thread::sleep(QUIET_END);
        for code in [KeyCode::Esc, KeyCode::Char(':')] {
            let key = source.try_read(Some(Duration::from_secs(5))).unwrap();
            assert_eq!(key, Some(InternalEvent::Event(Event::Key(code.into()))));
        }
    }
}
