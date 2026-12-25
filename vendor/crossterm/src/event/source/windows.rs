use std::time::Duration;

use crossterm_winapi::{Console, Handle, InputRecord, KeyEventRecord};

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
    sys::windows::parse::{handle_key_event, handle_mouse_event},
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
            if let Some(event) = self.parser.next_after_timeout() {
                return Ok(Some(event));
            }
            let timeout = self.parser.poll_timeout(poll_timeout.leftover());
            if let Some(event_ready) = self.poll.poll(timeout)? {
                let number = self.console.number_of_console_input_events()?;
                if event_ready && number != 0 {
                    let event = match self.console.read_single_input_event()? {
                        // What was put back can stop inside a sequence. Its rest comes as keys.
                        InputRecord::KeyEvent(record) if self.parser.is_inside_sequence() => {
                            if let Some(bytes) = typed_bytes(&record) {
                                self.parser.advance(&bytes, true);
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

/// The character of a key that was pressed, as a terminal elsewhere would send it.
fn typed_bytes(record: &KeyEventRecord) -> Option<Vec<u8>> {
    let character = char::from_u32(record.u_char.into())?;
    (record.key_down && character != '\0').then(|| character.to_string().into_bytes())
}
