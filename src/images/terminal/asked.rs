//! Asks the terminal, tmux and Rex, with the detty library.

use std::{sync::mpsc, thread, time::Duration};

use detty::{
    Asked, Colors, Detector, Fact, MultiplexerKind, Nearest, Report, Support, TerminalKind,
};

use crate::images::GraphicsProtocol;

/// How long the terminal may take to answer. Usually it needs a few milliseconds.
/// An answer that comes later than this would look like typed text, so a slow
/// connection gets some time. Only a terminal that never answers takes all of it.
const ASKING_LIMIT: Duration = Duration::from_millis(500);

pub(super) struct Detection {
    /// What the terminal said, or tmux, and who looks through tmux. Asking tmux can take
    /// a while, so that part arrives after the first frame.
    report: Report,
    asking: Option<mpsc::Receiver<Report>>,
    /// For the trial only: how asking went.
    pub(super) asked: Option<(Asked, Duration)>,
}

impl Detection {
    pub(super) fn from_env() -> Self {
        Self::with_report(Detector::new().detect_quickly())
    }

    fn with_report(report: Report) -> Self {
        Self {
            report,
            asking: None,
            asked: None,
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
        let start = std::time::Instant::now();
        let asked = Detector::new().ask_terminal(&mut self.report, ASKING_LIMIT);
        let time = start.elapsed();
        give_back(&asked);
        self.asked = Some((asked, time));
        self.ask_viewers();
    }

    /// For the trial only: everything that detty found out.
    pub(super) fn describe(&self) -> String {
        let report = detty::json::report(&self.report, detty::json::Privacy::Hide);
        format!("{:#?}\n{report:#}", self.asked)
    }

    /// The size of a cell in pixels.
    pub(super) fn cell(&self) -> Option<(u16, u16)> {
        let cell = self.report.capabilities.cell.value()?;
        Some((cell.width, cell.height))
    }

    /// Asks tmux in the background who is looking. In other multiplexers a newer report
    /// would come without the terminal's answers, and Red has no use for it.
    pub(super) fn ask_viewers(&mut self) {
        if !self.in_tmux() || self.asking.is_some() {
            return;
        }
        let previous = self.report.clone();
        let (sender, receiver) = mpsc::channel();
        self.asking = Some(receiver);
        thread::spawn(move || {
            if let Some(report) = Detector::new().detect_again(&previous) {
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
                self.report = report;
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

    pub(super) fn in_tmux(&self) -> bool {
        matches!(self.report.nearest(), Some(Nearest::Multiplexer(multiplexer))
            if multiplexer.kind.value() == Some(&MultiplexerKind::Tmux))
    }

    pub(super) fn truecolor(&self) -> bool {
        self.report.capabilities.colors.value() == Some(&Colors::TrueColor)
    }

    /// Kitty, then iTerm2, then Sixel. In tmux only Kitty, and only if every
    /// screen can show it.
    pub(super) fn graphics(&self) -> Option<GraphicsProtocol> {
        if self.in_tmux() {
            return can(&self.report.capabilities.kitty_through_tmux)
                .then_some(GraphicsProtocol::Kitty);
        }
        let answers = &self.report.capabilities;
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

    /// The terminal that draws Red, if no multiplexer is in between.
    fn terminal(&self) -> Option<TerminalKind> {
        match self.report.nearest()? {
            Nearest::Terminal(terminal) => terminal.kind.value().copied(),
            Nearest::Multiplexer(_) => None,
        }
    }
}

/// Lets crossterm read what the user typed meanwhile, one read after the other. So Esc and
/// a key after it don't become that key with Alt.
fn give_back(asked: &Asked) {
    let mut rest = asked.typed.as_slice();
    let mut start = 0;
    for &end in &asked.read_ends {
        let (read, later) = rest.split_at(end - start);
        crossterm::event::unread(read, false);
        (rest, start) = (later, end);
    }
    if !rest.is_empty() {
        // Asking may have stopped inside a sequence.
        crossterm::event::unread(rest, true);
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

    /// The question of the trial: what changes on Windows without the old hints?
    #[test]
    fn compare_with_the_hints() {
        use crate::images::terminal::hints;
        /// What the console in between answers on its own, and what each terminal can.
        const CONPTY: &[u8] = b"\x1b[?61;6;7;21;22;23;24;28;32;42c";
        const TERMINAL_1_25: &[u8] = b"\x1b[6;20;10t\x1b[?61;4;6;7;14;21;22;23;24;28;32;42;52c";
        const CONSOLE: &[u8] = b"\x1b[?61;1;6;7;21;22;23;24;28;32;42c";
        let with = |name: &[u8], rest: &[u8]| [name, rest].concat();
        for (what, variables, reply) in [
            (
                "Windows Terminal 1.25",
                &[("WT_SESSION", "1")][..],
                TERMINAL_1_25.to_vec(),
            ),
            (
                "Windows Terminal 1.18",
                &[("WT_SESSION", "1")],
                CONPTY.to_vec(),
            ),
            ("Windows Terminal, silent", &[("WT_SESSION", "1")], vec![]),
            ("console", &[], CONSOLE.to_vec()),
            ("console, silent", &[], vec![]),
            (
                "WezTerm",
                &[("TERM_PROGRAM", "WezTerm")],
                with(b"\x1bP>|WezTerm 2024\x1b\\", CONPTY),
            ),
            ("WezTerm, silent", &[("TERM_PROGRAM", "WezTerm")], vec![]),
            (
                "WezTerm passing all",
                &[("TERM_PROGRAM", "WezTerm")],
                KITTY_YES.to_vec(),
            ),
            ("VS Code", &[("TERM_PROGRAM", "vscode")], CONPTY.to_vec()),
            (
                "mintty",
                &[("TERM_PROGRAM", "mintty")],
                with(b"\x1bP>|mintty 3.8.3\x1b\\", CONPTY),
            ),
            ("Alacritty", &[("TERM", "alacritty")], CONPTY.to_vec()),
            (
                "WT_PROFILE_ID only",
                &[("WT_PROFILE_ID", "1")],
                CONPTY.to_vec(),
            ),
            (
                "Ghostty variable",
                &[("GHOSTTY_RESOURCES_DIR", "1")],
                vec![],
            ),
            ("Konsole", &[("KONSOLE_VERSION", "1")], vec![]),
            ("mlterm", &[("TERM", "mlterm")], vec![]),
            ("mlterm-256color", &[("TERM", "mlterm-256color")], vec![]),
            ("foot-extra", &[("TERM", "foot-extra")], vec![]),
            ("LC_TERMINAL iTerm2", &[("LC_TERMINAL", "iTerm2")], vec![]),
            ("COLORTERM 24bit", &[("COLORTERM", "24bit")], vec![]),
            ("TERM truecolor", &[("TERM", "xterm-truecolor")], vec![]),
            (
                "TERM_PROGRAM herdr",
                &[("TERM_PROGRAM", "herdr"), ("KITTY_WINDOW_ID", "1")],
                vec![],
            ),
            (
                "ZELLIJ_SESSION_NAME",
                &[("ZELLIJ_SESSION_NAME", "a"), ("KITTY_WINDOW_ID", "1")],
                vec![],
            ),
            (
                "TERM screen",
                &[("TERM", "screen.xterm-256color"), ("KITTY_WINDOW_ID", "1")],
                vec![],
            ),
        ] {
            let system = variables
                .iter()
                .fold(FakeSystem::windows(), |system, (name, value)| {
                    system.variable(name, value)
                });
            let mut report = Detector::with_system(system).detect_quickly();
            if !reply.is_empty() {
                let mut probe = Probe::new(&report);
                assert_eq!(probe.feed(&reply), b"", "{what}");
                probe.finish(&mut report);
            }
            let new = Detection::with_report(report);
            let old = hints::Detection::for_test(variables);
            println!(
                "{what:26} before {:?} {}, now {:?} {} ({:?})",
                old.graphics(),
                old.truecolor(),
                new.graphics(),
                new.truecolor(),
                new.terminal(),
            );
        }
    }
}
