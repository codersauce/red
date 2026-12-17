use crate::{bridge::Request, grid::Grid};
use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind as M};
use eframe::egui::{Event, ImeEvent, Key, Modifiers, MouseWheelUnit, PointerButton, Pos2};
use red::{
    editor::Action,
    headless::{InputEvent, KeyCode as K, KeyKind, KeyModifier},
};

fn key(code: K, m: Modifiers, repeat: bool) -> Request {
    let mut modifiers = vec![];
    if m.ctrl {
        modifiers.push(KeyModifier::Control)
    }
    if m.shift {
        modifiers.push(KeyModifier::Shift)
    }
    if m.alt {
        modifiers.push(KeyModifier::Alt)
    }
    InputEvent::Key {
        code,
        modifiers,
        key_kind: if repeat {
            KeyKind::Repeat
        } else {
            KeyKind::Press
        },
    }
    .into()
}
pub fn text(ch: char, repeat: bool) -> Request {
    key(K::Character(ch), Modifiers::NONE, repeat)
}

fn special(k: Key, m: Modifiers) -> Option<K> {
    Some(match k {
        Key::Enter => K::Enter,
        Key::Backspace => K::Backspace,
        Key::Escape => K::Escape,
        Key::Tab if m.shift => K::BackTab,
        Key::Tab => K::Tab,
        Key::Delete => K::Delete,
        Key::ArrowLeft => K::Left,
        Key::ArrowRight => K::Right,
        Key::ArrowUp => K::Up,
        Key::ArrowDown => K::Down,
        Key::Home => K::Home,
        Key::End => K::End,
        Key::PageUp => K::PageUp,
        Key::PageDown => K::PageDown,
        Key::Space if m.ctrl || m.alt => K::Character(' '),
        _ if k.name().starts_with('F') && k.name().len() > 1 => {
            K::Function(k.name()[1..].parse().ok()?)
        }
        _ if (m.ctrl || m.alt) && k.symbol_or_name().len() == 1 => {
            K::Character(k.symbol_or_name().chars().next()?.to_ascii_lowercase())
        }
        _ => return None,
    })
}
fn mouse(kind: M, p: Pos2, m: Modifiers, g: &Grid) -> Request {
    let (column, row) = g.coords(p);
    let mut modifiers = KeyModifiers::empty();
    modifiers.set(KeyModifiers::CONTROL, m.ctrl);
    modifiers.set(KeyModifiers::SHIFT, m.shift);
    modifiers.set(KeyModifiers::ALT, m.alt);
    InputEvent::Mouse {
        event: MouseEvent {
            kind,
            column,
            row,
            modifiers,
        },
    }
    .into()
}
#[cfg(target_os = "macos")]
mod option;

#[derive(Default)]
pub struct Input {
    #[cfg(target_os = "macos")]
    option_filter: Option<option::OptionFilter>,
    pub preedit: String,
    button: Option<MouseButton>,
    pos: Option<Pos2>,
    wheel: f32,
    pub wheel_lines: usize,
    repeat: bool,
    native_option: bool,
}
impl Input {
    pub fn set_option_as_alt(&mut self, enabled: bool) {
        self.native_option = cfg!(target_os = "macos") && !enabled;
        #[cfg(target_os = "macos")]
        {
            self.option_filter = if enabled {
                option::OptionFilter::install()
            } else {
                None
            };
        }
    }

    /// winit sends the physical/logical key followed by text (for example
    /// Option+A then å). Only consume that adjacent text for a handled chord.
    pub fn events(
        &mut self,
        events: Vec<Event>,
        m: Modifiers,
        g: &Grid,
        send: &mut impl FnMut(Request),
    ) {
        let mut events = events.into_iter().peekable();
        while let Some(e) = events.next() {
            if let Event::Key {
                key: k,
                modifiers,
                pressed: true,
                repeat,
                ..
            } = &e
            {
                if modifiers.alt
                    && !modifiers.mac_cmd
                    && !modifiers.ctrl
                    && !self.native_option
                    && self.preedit.is_empty()
                {
                    if let Some(code @ K::Character(_)) = special(*k, *modifiers) {
                        send(key(code, *modifiers, *repeat));
                        events.next_if(|e| matches!(e, Event::Text(_)));
                        self.repeat = false;
                        continue;
                    }
                }
            }
            self.event(e, m, g, send);
        }
    }

    pub fn dragging(&self) -> bool {
        self.button.is_some()
    }

    fn event(&mut self, e: Event, m: Modifiers, g: &Grid, send: &mut impl FnMut(Request)) {
        match e {
            Event::Key {
                pressed: true,
                key: k,
                modifiers,
                repeat,
                ..
            } => {
                self.repeat = repeat;
                if modifiers.mac_cmd {
                    match k {
                        Key::S => send(Action::Save.into()),
                        Key::O => send(Action::FilePicker.into()),
                        Key::P if modifiers.shift => send(Action::CommandPalette.into()),
                        Key::Q | Key::W => send(Action::Quit(false).into()),
                        Key::Z => send(
                            if modifiers.shift {
                                Action::Redo
                            } else {
                                Action::Undo
                            }
                            .into(),
                        ),
                        _ => {}
                    }
                } else if let Some(code) = special(k, modifiers) {
                    if !(modifiers.alt && !modifiers.ctrl && matches!(code, K::Character(_))) {
                        send(key(code, modifiers, repeat));
                    }
                }
            }
            Event::Text(s) => {
                for c in s.chars() {
                    send(text(c, self.repeat))
                }
                self.repeat = false;
            }
            Event::Ime(ImeEvent::Preedit(s)) => self.preedit = s,
            Event::Ime(ImeEvent::Commit(s)) => {
                self.preedit.clear();
                if !s.is_empty() {
                    send(InputEvent::Paste { text: s }.into())
                }
            }
            Event::Ime(ImeEvent::Disabled) => self.preedit.clear(),
            // egui translates Ctrl+C/X/V into clipboard commands on Linux and Windows.
            // Keep plain Ctrl for Red. Ctrl+Shift performs desktop clipboard actions.
            Event::Copy | Event::Cut | Event::Paste(_) if m.ctrl && !m.shift && !m.mac_cmd => {
                let c = match e {
                    Event::Copy => 'c',
                    Event::Cut => 'x',
                    _ => 'v',
                };
                send(key(K::Character(c), m, false))
            }
            Event::Paste(text) => send(InputEvent::Paste { text }.into()),
            Event::Copy => send(Action::Yank.into()),
            Event::Cut => send(Action::Delete.into()),
            Event::WindowFocused(f) => {
                if !f {
                    self.button = None;
                    self.preedit.clear();
                }
                send(Request::Focus(f));
            }
            Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers,
            } => {
                let b = match button {
                    PointerButton::Primary => MouseButton::Left,
                    PointerButton::Secondary => MouseButton::Right,
                    PointerButton::Middle => MouseButton::Middle,
                    _ => return,
                };
                self.button = pressed.then_some(b);
                self.pos = Some(pos);
                send(mouse(
                    if pressed { M::Down(b) } else { M::Up(b) },
                    pos,
                    modifiers,
                    g,
                ))
            }
            Event::PointerMoved(pos) => {
                if self.pos.map(|p| g.coords(p)) != Some(g.coords(pos)) {
                    if let Some(b) = self.button {
                        send(mouse(M::Drag(b), pos, m, g))
                    }
                }
                self.pos = Some(pos);
            }
            Event::MouseWheel {
                unit,
                delta,
                modifiers,
            } if !modifiers.command => {
                // Red applies mouse_scroll_lines per wheel event. Pixel/page deltas
                // already measure displacement, so convert them to wheel ticks once.
                let lines = self.wheel_lines.max(1) as f32;
                self.wheel += match unit {
                    MouseWheelUnit::Point => delta.y / (g.cell.y * lines),
                    MouseWheelUnit::Line => delta.y,
                    MouseWheelUnit::Page => delta.y * g.size.1 as f32 / lines,
                };
                for _ in 0..(self.wheel.abs() as usize).min(64) {
                    send(mouse(
                        if self.wheel > 0. {
                            M::ScrollUp
                        } else {
                            M::ScrollDown
                        },
                        self.pos.unwrap_or(g.rect.center()),
                        modifiers,
                        g,
                    ));
                }
                self.wheel = self.wheel.fract();
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{vec2, Context, Rect};
    fn events(input: &mut Input, ms: Modifiers, events: Vec<Event>) -> Vec<Request> {
        let ctx = Context::default();
        ctx.begin_pass(Default::default());
        let grid = Grid::new(
            &ctx,
            Rect::from_min_size(Pos2::ZERO, vec2(1000., 700.)),
            16.,
        );
        let mut out = Vec::new();
        input.events(events, ms, &grid, &mut |r| out.push(r));
        let _ = ctx.end_pass();
        out
    }
    #[test]
    fn option_shortcut_and_native_text_are_mutually_exclusive() {
        let option = || {
            vec![
                Event::Key {
                    key: Key::A,
                    physical_key: Some(Key::A),
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::ALT,
                },
                Event::Text("å".into()),
                Event::Text("z".into()),
            ]
        };
        let codes = |out: Vec<Request>| {
            out.into_iter()
                .map(|r| match r {
                    Request::Input(InputEvent::Key {
                        code: K::Character(c),
                        modifiers,
                        ..
                    }) => (c, modifiers),
                    _ => panic!("unexpected request"),
                })
                .collect::<Vec<_>>()
        };
        let mut input = Input::default();
        assert_eq!(
            codes(events(&mut input, Modifiers::NONE, option())),
            [('a', vec![KeyModifier::Alt]), ('z', vec![])]
        );
        input.native_option = true;
        assert_eq!(
            codes(events(&mut input, Modifiers::ALT, option())),
            [('å', vec![]), ('z', vec![])]
        );
    }

    #[test]
    fn key_text_pair_inserts_once() {
        let input = events(
            &mut Input::default(),
            Modifiers::NONE,
            vec![
                Event::Key {
                    key: Key::A,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                },
                Event::Text("á".into()),
            ],
        );
        assert!(matches!(
            input.as_slice(),
            [Request::Input(InputEvent::Key {
                code: K::Character('á'),
                ..
            })]
        ));
    }
    #[test]
    fn composition_stays_local_until_commit() {
        let mut input = Input::default();
        let out = events(
            &mut input,
            Modifiers::NONE,
            vec![
                Event::Ime(ImeEvent::Enabled),
                Event::Ime(ImeEvent::Preedit("tou".into())),
                Event::Ime(ImeEvent::Commit("東京".into())),
                Event::Ime(ImeEvent::Disabled),
            ],
        );
        assert!(input.preedit.is_empty());
        assert!(matches!(out.as_slice(),[Request::Input(InputEvent::Paste{text})] if text=="東京"));
    }
    #[test]
    fn ctrl_shortcuts_are_not_desktop_actions() {
        let out = events(
            &mut Input::default(),
            Modifiers::CTRL,
            vec![Event::Copy, Event::Paste("a".into()), Event::Cut],
        );
        let chars = out
            .into_iter()
            .map(|e| match e {
                Request::Input(InputEvent::Key {
                    code: K::Character(c),
                    modifiers,
                    ..
                }) if modifiers == [KeyModifier::Control] => c,
                _ => panic!("lost Ctrl key"),
            })
            .collect::<String>();
        assert_eq!(chars, "cvx");
    }
    #[test]
    fn trackpad_accumulates_fractional_ticks() {
        let mut input = Input {
            wheel_lines: 3,
            ..Default::default()
        };
        let wheel = Event::MouseWheel {
            unit: MouseWheelUnit::Point,
            delta: vec2(0., -25.),
            modifiers: Modifiers::NONE,
        };
        assert!(events(&mut input, Modifiers::NONE, vec![wheel.clone()]).is_empty());
        let out = events(&mut input, Modifiers::NONE, vec![wheel.clone(), wheel]);
        assert!(matches!(
            out.as_slice(),
            [Request::Input(InputEvent::Mouse {
                event: MouseEvent {
                    kind: M::ScrollDown,
                    ..
                }
            })]
        ));
    }
}
