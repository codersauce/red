//! Asks the terminal, tmux and Rex, with the detty library.

use std::{sync::mpsc, thread, time::Duration};

use detty::{Colors, Detector, Fact, Layer, MultiplexerKind, Report, Support, TerminalKind};

use crate::images::GraphicsProtocol;

/// How long the terminal may take to answer. Usually it needs a few milliseconds.
/// An answer that comes later than this would look like typed text, so a slow
/// connection gets some time. Only a terminal that never answers takes all of it.
const ASKING_LIMIT: Duration = Duration::from_millis(500);

pub(super) struct Detection {
    /// What the nearest layer can do: the terminal, or the multiplexer around Red.
    nearest: Report,
    /// Who looks through the multiplexer. Asking it can take a while, so this
    /// arrives after the first frame.
    viewers: Option<Report>,
    asking: Option<mpsc::Receiver<Report>>,
}

impl Detection {
    pub(super) fn from_env() -> Self {
        Self::with_report(Detector::new().detect_quickly())
    }

    fn with_report(nearest: Report) -> Self {
        Self {
            nearest,
            viewers: None,
            asking: None,
        }
    }

    #[cfg(test)]
    pub(super) fn for_test(variables: &[(&str, &str)]) -> Self {
        Self::with_report(tests::report(variables, b""))
    }

    pub(super) fn ask(&mut self) {
        if !std::io::IsTerminal::is_terminal(&std::io::stdin()) {
            return;
        }
        let asked = Detector::new().ask_terminal(&mut self.nearest, ASKING_LIMIT);
        if !asked.typed.is_empty() {
            // The bytes come without their timing, so Esc and a key pressed right after it
            // are read as that key with Alt.
            crossterm::event::unread(&asked.typed);
        }
        self.ask_viewers();
    }

    /// The size of a cell in pixels.
    pub(super) fn cell(&self) -> Option<(u16, u16)> {
        let cell = self.nearest.capabilities.cell.value()?;
        Some((cell.width, cell.height))
    }

    /// Asks the multiplexer in the background who is looking.
    pub(super) fn ask_viewers(&mut self) {
        if self.nearest.inside.is_empty() || self.asking.is_some() {
            return;
        }
        let previous = self.viewers.clone();
        let (sender, receiver) = mpsc::channel();
        self.asking = Some(receiver);
        thread::spawn(move || {
            let detector = Detector::new();
            let news = match previous {
                Some(previous) => detector.detect_again(&previous),
                None => Some(detector.detect()),
            };
            if let Some(report) = news {
                let _ = sender.send(report);
            }
        });
    }

    /// Takes in the multiplexer's answer. Returns whether there was news.
    pub(super) fn poll_viewers(&mut self) -> bool {
        let Some(asking) = &self.asking else {
            return false;
        };
        match asking.try_recv() {
            Ok(report) => {
                self.viewers = Some(report);
                self.asking = None;
                true
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.asking = None;
                false
            }
            Err(mpsc::TryRecvError::Empty) => false,
        }
    }

    pub(super) fn in_multiplexer(&self) -> bool {
        !self.nearest.inside.is_empty()
    }

    pub(super) fn in_tmux(&self) -> bool {
        let nearest = self.nearest.inside.first();
        nearest.is_some_and(|nearest| nearest.kind.value() == Some(&MultiplexerKind::Tmux))
    }

    pub(super) fn truecolor(&self) -> bool {
        self.nearest.capabilities.colors.value() == Some(&Colors::TrueColor)
    }

    /// Kitty, then iTerm2, then Sixel. In tmux only Kitty, and only if every
    /// screen can show it.
    pub(super) fn graphics(&self) -> Option<GraphicsProtocol> {
        if self.in_tmux() {
            let viewers = self.viewers.as_ref()?;
            return can(&viewers.capabilities.kitty_through_tmux)
                .then_some(GraphicsProtocol::Kitty);
        }
        let answers = &self.nearest.capabilities;
        // A slow connection can cost the answer. The kind of terminal still tells.
        let kind = self.terminal();
        let has_kitty = match answers.kitty_graphics.value() {
            Some(support) => *support == Support::Yes,
            None => matches!(
                kind,
                Some(
                    TerminalKind::Kitty
                        | TerminalKind::Ghostty
                        | TerminalKind::WezTerm
                        | TerminalKind::Konsole
                )
            ),
        };
        if has_kitty {
            Some(GraphicsProtocol::Kitty)
        } else if can(&answers.iterm2_images) {
            Some(GraphicsProtocol::Iterm2)
        } else {
            can(&answers.sixel).then_some(GraphicsProtocol::Sixel)
        }
    }

    /// The terminal that draws Red, if nothing but a connection is in between.
    fn terminal(&self) -> Option<TerminalKind> {
        let path = self.nearest.screens.value()?.first()?.path.iter();
        let mut path = path.filter(|layer| !matches!(layer, Layer::Connection(_)));
        match path.next()? {
            Layer::Terminal(terminal) => terminal.kind.value().copied(),
            _ => None,
        }
    }
}

fn can(fact: &Fact<Support>) -> bool {
    fact.value() == Some(&Support::Yes)
}

#[cfg(test)]
mod tests {
    use detty::{system::FakeSystem, Probe};

    use super::*;

    const KITTY_YES: &[u8] = b"\x1b_Gi=4207;OK\x1b\\\x1b[?62;c";

    fn machine(variables: &[(&str, &str)]) -> FakeSystem {
        let system = FakeSystem::linux().variable("TERM", "xterm-256color");
        variables
            .iter()
            .fold(system, |system, (name, value)| system.variable(name, value))
    }

    /// A machine with these variables, whose terminal sends `reply`.
    pub(super) fn report(variables: &[(&str, &str)], reply: &[u8]) -> Report {
        let mut report = Detector::with_system(machine(variables)).detect_quickly();
        if !reply.is_empty() {
            let mut probe = Probe::new(&report);
            assert_eq!(probe.feed(reply), b"");
            probe.finish(&mut report);
        }
        report
    }

    fn graphics(variables: &[(&str, &str)], reply: &[u8]) -> Option<GraphicsProtocol> {
        Detection::with_report(report(variables, reply)).graphics()
    }

    #[test]
    fn answers_choose_the_protocol() {
        assert_eq!(graphics(&[], KITTY_YES), Some(GraphicsProtocol::Kitty));
        let sixel = b"\x1b[?62;4c";
        assert_eq!(graphics(&[], sixel), Some(GraphicsProtocol::Sixel));
        assert_eq!(graphics(&[], b"\x1b[?62;c"), None);
        let answers = report(&[], b"\x1b[6;22;10t\x1b[?62;c");
        assert_eq!(Detection::with_report(answers).cell(), Some((10, 22)));
    }

    #[test]
    fn a_known_terminal_shows_images_when_its_answer_is_late() {
        for (variable, value, protocol) in [
            ("KITTY_WINDOW_ID", "1", GraphicsProtocol::Kitty),
            ("TERM_PROGRAM", "ghostty", GraphicsProtocol::Kitty),
            ("TERM_PROGRAM", "WezTerm", GraphicsProtocol::Kitty),
            ("TERM_PROGRAM", "iTerm.app", GraphicsProtocol::Iterm2),
        ] {
            assert_eq!(
                graphics(&[(variable, value)], b""),
                Some(protocol),
                "{value}"
            );
        }
    }

    #[test]
    fn vs_code_shows_images_only_if_it_says_so() {
        // Its setting for images is off unless the user changes it.
        let vscode = [("TERM_PROGRAM", "vscode"), ("COLORTERM", "truecolor")];
        assert_eq!(graphics(&vscode, b""), None);
        assert_eq!(graphics(&vscode, b"\x1b[?1;2c"), None);
        assert!(Detection::with_report(report(&vscode, b"")).truecolor());
        assert_eq!(graphics(&vscode, KITTY_YES), Some(GraphicsProtocol::Kitty));
        let sixel = graphics(&vscode, b"\x1b[?62;4;9;22c");
        assert_eq!(sixel, Some(GraphicsProtocol::Sixel));
    }

    #[test]
    fn a_leaked_variable_is_no_answer_inside_a_multiplexer() {
        for (variable, value) in [
            ("TMUX", "/tmp/tmux,1,0"),
            ("HERDR_ENV", "1"),
            ("ZELLIJ", "0"),
            ("STY", "123.pts-0.box"),
        ] {
            let variables = [(variable, value), ("GHOSTTY_RESOURCES_DIR", "/ghostty")];
            assert_eq!(graphics(&variables, b""), None, "{variable}");
        }
        let herdr = graphics(&[("HERDR_ENV", "1")], KITTY_YES);
        assert_eq!(herdr, Some(GraphicsProtocol::Kitty));
    }
}
