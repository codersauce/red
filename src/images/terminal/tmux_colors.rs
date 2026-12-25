//! Whether tmux keeps the exact colors of text. Images in text cells depend on
//! it, because the color of a cell names its image.

use std::{
    env,
    process::{Command, Stdio},
};

/// Asks tmux, so call it in the background. Without an answer it's a no.
pub(super) fn are_exact() -> bool {
    let Ok(pane) = env::var("TMUX_PANE") else {
        return false;
    };
    // The list of features can miss RGB, so look at the commands for colors.
    #[rustfmt::skip]
    let answer = Command::new("tmux")
        .args([
            "list-panes", "-a", "-F", "pane #{pane_id} #{session_id}", ";",
            "list-clients", "-F", "client #{session_id} #{client_tty}", ";",
            "show-messages", "-T",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    answer.is_ok_and(|answer| {
        answer.status.success()
            && every_viewer_gets_them(&String::from_utf8_lossy(&answer.stdout), &pane)
    })
}

/// tmux rounds colors for a terminal if it lacks one of the commands for exact ones.
fn every_viewer_gets_them(answer: &str, pane: &str) -> bool {
    let list = |kind: &'static str| {
        let lines = answer.lines();
        lines.filter_map(move |line| line.strip_prefix(kind)?.split_once(' '))
    };
    // A window can be in several sessions.
    let sessions: Vec<_> = list("pane ")
        .filter(|(id, _)| *id == pane)
        .map(|(_, session)| session)
        .collect();
    let terminals: Vec<_> = answer.split("\nTerminal ").skip(1).collect();
    // Without a terminal, a client is a script that controls tmux.
    let mut viewers = list("client ")
        .filter(|(session, tty)| sessions.contains(session) && !tty.is_empty())
        .map(|(_, tty)| tty)
        .peekable();
    viewers.peek().is_some()
        && viewers.all(|tty| {
            let name = format!(" for {tty},");
            terminals.iter().any(|terminal| {
                terminal
                    .lines()
                    .next()
                    .is_some_and(|line| line.contains(&name))
                    && terminal.contains(": setrgbf: (string)")
                    && terminal.contains(": setrgbb: (string)")
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXACT: &str = " 209: setrgbb: (string) \\033[48;2\n 210: setrgbf: (string) \\033[38;2\n";
    const ROUNDED: &str = " 209: setrgbb: [missing]\n 210: setrgbf: [missing]\n";

    /// Pane 1 is in sessions 0 and 1, and pane 2 in session 2.
    fn answer(clients: &str, terminals: &[(&str, &str)]) -> String {
        let mut answer = format!("pane %1 $0\npane %1 $1\npane %2 $2\n{clients}");
        for (index, (tty, colors)) in terminals.iter().enumerate() {
            answer += &format!("Terminal {index}: xterm-256color for {tty}, flags=0x20:\n{colors}");
        }
        answer
    }

    #[test]
    fn every_terminal_that_shows_the_pane_needs_them() {
        let both = [("/dev/pts/1", EXACT), ("/dev/pts/10", ROUNDED)];
        for (clients, exact) in [
            ("client $0 /dev/pts/1\n", true),
            ("client $0 /dev/pts/10\n", false),
            ("client $0 /dev/pts/1\nclient $1 /dev/pts/10\n", false),
            ("client $0 /dev/pts/1\nclient $2 /dev/pts/10\n", true),
            ("client $0 /dev/pts/1\nclient $0 \n", true),
            ("client $2 /dev/pts/1\n", false),
            ("", false),
        ] {
            let answer = answer(clients, &both);
            assert_eq!(every_viewer_gets_them(&answer, "%1"), exact, "{clients}");
        }
    }

    #[test]
    fn an_unknown_answer_is_a_no() {
        for answer in [
            "",
            "client $0 /dev/pts/1\n",
            "pane %1 $0\nclient $0 /dev/pts/1\n",
        ] {
            assert!(!every_viewer_gets_them(answer, "%1"), "{answer}");
        }
    }
}
