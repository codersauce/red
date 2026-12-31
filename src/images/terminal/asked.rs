//! Asks the terminal, tmux and Rex, with the deitty library.

use std::{sync::mpsc, thread, time::Duration};

use deitty::{
    Asked, Colors, Detector, Fact, MultiplexerKind, Nearest, Question, Reaction, Report, Support,
    TerminalKind,
};

use super::tmux_colors;
use crate::images::GraphicsProtocol;

/// How long the terminal may take to answer. Usually it needs a few milliseconds.
/// An answer that comes later than this would look like typed text, so a slow
/// connection gets some time. Only a terminal that never answers takes all of it.
const ASKING_LIMIT: Duration = Duration::from_millis(500);

/// What tmux says. There is no report if it is still the same.
struct News {
    report: Option<Report>,
    exact_colors: bool,
}

pub(super) struct Detection {
    /// What the terminal said, or tmux, and who looks through tmux. Asking tmux can take
    /// a while, so that part arrives after the first frame.
    report: Report,
    asking: Option<mpsc::Receiver<News>>,
    /// Whether tmux keeps the exact colors of text.
    exact_colors: bool,
    /// The Windows console stands between Red and the terminal, as in Git Bash. It
    /// passes an iTerm2 image on, but doesn't know that the image takes any room.
    behind_console: bool,
}

impl Detection {
    pub(super) fn from_env() -> Self {
        Self::with_report(Detector::new().detect_quickly())
    }

    fn with_report(report: Report) -> Self {
        Self {
            report,
            asking: None,
            exact_colors: false,
            behind_console: false,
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
        if self.has_questions() {
            let asked = Detector::new().ask_terminal(&mut self.report, ASKING_LIMIT);
            give_back(&asked);
            self.behind_console = asked.reaction(Question::KittyGraphics) == Reaction::Intercepted;
        }
        self.ask_viewers();
    }

    /// tmux takes the questions about Kitty images for a new title of the pane. Red has no
    /// use for its answers: it asks tmux with commands, and the system for the cell size.
    fn has_questions(&self) -> bool {
        !self.in_tmux()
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
            let _ = sender.send(News {
                report: Detector::new().detect_again(&previous),
                exact_colors: tmux_colors::are_exact(),
            });
        });
    }

    /// Takes in the multiplexer's answer. Returns whether there was news.
    pub(super) fn poll_viewers(&mut self) -> bool {
        let Some(asking) = &self.asking else {
            return false;
        };
        match asking.try_recv() {
            Ok(news) => {
                self.asking = None;
                self.take_in(news)
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.asking = None;
                false
            }
            Err(mpsc::TryRecvError::Empty) => false,
        }
    }

    fn take_in(&mut self, news: News) -> bool {
        let is_new = news.report.is_some() || news.exact_colors != self.exact_colors;
        self.exact_colors = news.exact_colors;
        if let Some(report) = news.report {
            self.report = report;
        }
        is_new
    }

    pub(super) fn in_multiplexer(&self) -> bool {
        matches!(self.report.nearest(), Some(Nearest::Multiplexer(_)))
    }

    pub(super) fn in_tmux(&self) -> bool {
        matches!(self.report.nearest(), Some(Nearest::Multiplexer(multiplexer))
            if multiplexer.kind.value() == Some(&MultiplexerKind::Tmux))
    }

    pub(super) fn truecolor(&self) -> bool {
        // The console and the terminals behind it can, but Git Bash only says 256.
        // tmux takes them from every program, and rounds them itself if it has to.
        self.behind_console
            || self.in_tmux()
            || self.report.capabilities.colors.value() == Some(&Colors::TrueColor)
    }

    /// Kitty, then iTerm2, then Sixel. In tmux only Kitty, and only if every
    /// screen can show it and gets the colors that name the images.
    pub(super) fn graphics(&self) -> Option<GraphicsProtocol> {
        if self.in_tmux() {
            let through = can(&self.report.capabilities.kitty_through_tmux);
            return (through && self.exact_colors).then_some(GraphicsProtocol::Kitty);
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
        } else if can(&answers.iterm2_images) && !self.behind_console {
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
    use deitty::{system::FakeSystem, Probe};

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
    fn iterm2_images_need_the_terminal_itself() {
        let answers = report(&[], b"\x1bP>|mintty 3.8.3\x1b\\\x1b[?62;c");
        let mut detection = Detection::with_report(answers);
        assert_eq!(detection.graphics(), Some(GraphicsProtocol::Iterm2));
        assert!(!detection.truecolor());
        detection.behind_console = true;
        assert_eq!(detection.graphics(), None);
        assert!(detection.truecolor(), "block characters instead");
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
    fn in_tmux_images_need_the_exact_colors() {
        let pane = format!("pane|1|%1|{}|$0|3.7c|on|external", FakeSystem::PROCESS_ID);
        let answer = format!("{pane}\nclient|50|$0|/dev/pts/1|xterm-kitty||kitty(0.42.0)\n");
        let system = machine(&[("TMUX", "/tmp/tmux,1,0"), ("TMUX_PANE", "%1")])
            .command(&["tmux", "list-panes"], Ok(&answer));
        let mut detection = Detection::with_report(Detector::with_system(system).detect());
        assert_eq!(detection.graphics(), None);
        assert!(detection.truecolor(), "block characters instead");

        let mut colors = |exact_colors| {
            let report = None;
            let is_new = detection.take_in(News {
                report,
                exact_colors,
            });
            (is_new, detection.graphics())
        };
        assert_eq!(colors(false), (false, None));
        assert_eq!(colors(true), (true, Some(GraphicsProtocol::Kitty)));
        assert_eq!(colors(true), (false, Some(GraphicsProtocol::Kitty)));
        // Somebody attached with another terminal.
        assert_eq!(colors(false), (true, None));
    }

    #[test]
    fn tmux_is_not_asked_because_it_would_change_its_title() {
        let is_asked = |variables: &[_]| Detection::for_test(variables).has_questions();
        assert!(!is_asked(&[("TMUX", "/tmp/tmux,1,0")]));
        // Over ssh from a tmux.
        let ssh = ("SSH_CONNECTION", "192.0.2.1 50000 192.0.2.2 22");
        assert!(!is_asked(&[ssh, ("TERM", "tmux-256color")]));
        assert!(is_asked(&[ssh]));
        assert!(is_asked(&[]));
        assert!(is_asked(&[("HERDR_ENV", "1")]));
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
