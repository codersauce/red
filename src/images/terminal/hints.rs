//! Looks only at the variables that terminals and multiplexers set.
//!
//! Red doesn't ask the terminal on Windows: ConPTY delivers a reply that nobody
//! reads as ordinary keys.

use crate::images::GraphicsProtocol;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Detection {
    kitty: bool,
    wezterm: bool,
    ghostty: bool,
    konsole: bool,
    iterm: bool,
    sixel_term: bool,
    tmux: bool,
    herdr: bool,
    zellij: bool,
    screen: bool,
    truecolor: bool,
}

impl Detection {
    pub(super) fn from_env() -> Self {
        Self::from_variables(|name| std::env::var(name).ok())
    }

    fn from_variables(var: impl Fn(&str) -> Option<String>) -> Self {
        let term = var("TERM").unwrap_or_default();
        let term_program = var("TERM_PROGRAM").unwrap_or_default();
        let lc_terminal = var("LC_TERMINAL").unwrap_or_default();
        let colorterm = var("COLORTERM").unwrap_or_default();
        let kitty = var("KITTY_WINDOW_ID").is_some()
            || term == "xterm-kitty"
            || term_program.eq_ignore_ascii_case("kitty");
        let wezterm =
            var("WEZTERM_EXECUTABLE").is_some() || term_program.eq_ignore_ascii_case("wezterm");
        let ghostty =
            var("GHOSTTY_RESOURCES_DIR").is_some() || term_program.eq_ignore_ascii_case("ghostty");
        let konsole = var("KONSOLE_VERSION").is_some();
        let iterm = term_program.eq_ignore_ascii_case("iterm.app")
            || term_program.eq_ignore_ascii_case("iterm2")
            || lc_terminal.eq_ignore_ascii_case("iterm2");
        let vscode = term_program.eq_ignore_ascii_case("vscode");
        let sixel_term = term == "foot"
            || term.starts_with("foot-")
            || term == "mlterm"
            || term.starts_with("mlterm")
            || var("WT_SESSION").is_some()
            || var("WT_PROFILE_ID").is_some();
        let tmux = var("TMUX").is_some();
        // Herdr sanitizes TERM_PROGRAM but panes keep HERDR_ENV=1. A leaked
        // GHOSTTY_RESOURCES_DIR must not override that and select Kitty.
        let herdr =
            var("HERDR_ENV").as_deref() == Some("1") || term_program.eq_ignore_ascii_case("herdr");
        let zellij = var("ZELLIJ").is_some()
            || var("ZELLIJ_SESSION_NAME").is_some()
            || term_program.eq_ignore_ascii_case("zellij");
        let screen = var("STY").is_some() || term == "screen" || term.starts_with("screen.");
        let known_truecolor =
            kitty || wezterm || ghostty || konsole || iterm || vscode || sixel_term;
        let truecolor = known_truecolor
            || colorterm.eq_ignore_ascii_case("truecolor")
            || colorterm.eq_ignore_ascii_case("24bit")
            || term.contains("truecolor");
        Self {
            kitty,
            wezterm,
            ghostty,
            konsole,
            iterm,
            sixel_term,
            tmux,
            herdr,
            zellij,
            screen,
            truecolor,
        }
    }

    #[cfg(test)]
    pub(super) fn for_test(variables: &[(&str, &str)]) -> Self {
        Self::from_variables(|name| {
            let found = variables.iter().find(|(key, _)| *key == name);
            found.map(|(_, value)| (*value).to_string())
        })
    }

    /// Nothing is asked, so nothing typed gets lost.
    pub(super) fn ask(&mut self) {}

    pub(super) fn cell(&self) -> Option<(u16, u16)> {
        None
    }

    pub(super) fn ask_viewers(&mut self) {}

    pub(super) fn poll_viewers(&mut self) -> bool {
        false
    }

    pub(super) fn in_multiplexer(&self) -> bool {
        self.tmux || self.herdr || self.zellij || self.screen
    }

    pub(super) fn in_tmux(&self) -> bool {
        self.tmux
    }

    pub(super) fn truecolor(&self) -> bool {
        self.truecolor
    }

    /// Nothing in a multiplexer, where the variables describe the wrong terminal.
    pub(super) fn graphics(&self) -> Option<GraphicsProtocol> {
        if self.in_multiplexer() {
            None
        } else if self.kitty || self.wezterm || self.ghostty || self.konsole {
            Some(GraphicsProtocol::Kitty)
        } else if self.iterm {
            Some(GraphicsProtocol::Iterm2)
        } else {
            self.sixel_term.then_some(GraphicsProtocol::Sixel)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variables_choose_kitty_then_iterm_then_sixel() {
        for (variable, value, protocol) in [
            ("KITTY_WINDOW_ID", "1", GraphicsProtocol::Kitty),
            ("GHOSTTY_RESOURCES_DIR", "/ghostty", GraphicsProtocol::Kitty),
            ("WEZTERM_EXECUTABLE", "/wezterm", GraphicsProtocol::Kitty),
            ("TERM_PROGRAM", "iTerm.app", GraphicsProtocol::Iterm2),
            ("WT_SESSION", "1", GraphicsProtocol::Sixel),
        ] {
            let hints = Detection::for_test(&[(variable, value)]);
            assert_eq!(hints.graphics(), Some(protocol), "{variable}");
            assert!(hints.truecolor());
        }
        assert_eq!(
            Detection::for_test(&[("COLORTERM", "truecolor")]).graphics(),
            None
        );
        assert!(!Detection::for_test(&[("TERM", "dumb")]).truecolor());
        // VS Code can draw images, but only if the user has switched that on.
        let vscode = Detection::for_test(&[("TERM_PROGRAM", "vscode")]);
        assert_eq!((vscode.graphics(), vscode.truecolor()), (None, true));
    }

    #[test]
    fn variables_inside_a_multiplexer_choose_nothing() {
        for multiplexer in ["TMUX", "ZELLIJ", "STY"] {
            let hints = Detection::for_test(&[(multiplexer, "1"), ("KITTY_WINDOW_ID", "1")]);
            assert_eq!(hints.graphics(), None, "{multiplexer}");
            assert_eq!(hints.in_tmux(), multiplexer == "TMUX");
        }
    }
}
