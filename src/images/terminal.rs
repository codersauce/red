//! What the terminal can draw, and how large its cells are.
//!
//! Everything Red knows about image support goes through [`TerminalGraphics`],
//! so another detection library can replace this file without touching the
//! code that loads or paints images.

use std::time::Duration;

use super::{CellPixels, GraphicsProtocol, ImagePresentation};
use crate::config::MarkdownImagesMode;

const KITTY_GRAPHICS_QUERY: &str = "\u{1b}_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\u{1b}\\";
const DA1_QUERY: &str = "\u{1b}[c";
/// Report cell size in pixels. The reply is `CSI 6 ; height ; width t`.
const CELL_SIZE_QUERY: &str = "\u{1b}[16t";
const PROBE_TIMEOUT: Duration = Duration::from_millis(60);

/// Where the rendered cells and images end up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ImageOutput {
    /// This process writes to the terminal.
    Terminal,
    /// A detached session: only text cells reach the attached terminal.
    DetachedCells,
    /// A native window takes decoded pixels instead of escape sequences.
    NativeWindow,
}

/// The terminal's image support, as asked at startup, and its cell size.
pub(crate) struct TerminalGraphics {
    output: ImageOutput,
    hints: TerminalHints,
    probe: Probe,
    cell: CellPixels,
    /// The size the operating system reported when `cell` was last set. `None`
    /// before the terminal was asked, when the size must not be refreshed.
    observed: Option<Option<(u16, u16)>>,
}

impl TerminalGraphics {
    pub(crate) fn from_env() -> Self {
        Self::with_hints(TerminalHints::from_env(|key| std::env::var(key).ok()))
    }

    fn with_hints(hints: TerminalHints) -> Self {
        Self {
            output: ImageOutput::Terminal,
            hints,
            probe: Probe::default(),
            cell: CellPixels::default(),
            observed: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn outside_tmux() -> Self {
        Self::with_hints(TerminalHints::from_env(|_| None))
    }

    #[cfg(test)]
    pub(crate) fn inside_tmux() -> Self {
        Self::with_hints(TerminalHints::from_env(|key| {
            (key == "TMUX").then(|| "/tmp/tmux".to_string())
        }))
    }

    pub(crate) fn set_output(&mut self, output: ImageOutput) {
        self.output = output;
    }

    /// Asks the terminal what it supports. Returns whether the answer changed.
    pub(crate) fn probe(&mut self) -> bool {
        self.note_probe(probe_terminal(), ioctl_cell_pixels())
    }

    fn note_probe(&mut self, probe: Probe, observed: Option<(u16, u16)>) -> bool {
        let reported = (probe.cell_width > 0 && probe.cell_height > 0)
            .then_some((probe.cell_width, probe.cell_height));
        let cell = reported
            .or(observed)
            .map(|(width, height)| CellPixels::measured(width, height))
            .unwrap_or_default();
        self.observed = Some(observed);
        let changed = probe != self.probe || cell != self.cell;
        self.probe = probe;
        self.cell = cell;
        changed
    }

    /// Zooming changes the cell size, so every frame checks it once. Returns
    /// whether it changed.
    pub(crate) fn refresh_cell_size(&mut self) -> bool {
        self.observed.is_some() && self.note_cell_size(ioctl_cell_pixels())
    }

    fn note_cell_size(&mut self, current: Option<(u16, u16)>) -> bool {
        // The terminal's own answer can differ from the system's by rounding.
        // Only a change of the system's value says that the answer is old.
        let (Some(size), Some(observed)) = (current, self.observed) else {
            return false;
        };
        if observed == Some(size) {
            return false;
        }
        self.observed = Some(current);
        let cell = CellPixels::measured(size.0, size.1);
        let changed = cell != self.cell;
        self.cell = cell;
        changed
    }

    pub(crate) fn cell(&self) -> CellPixels {
        self.cell
    }

    pub(crate) fn presentation(&self, mode: MarkdownImagesMode) -> ImagePresentation {
        let native = !matches!(
            mode,
            MarkdownImagesMode::Off | MarkdownImagesMode::Halfblocks
        );
        if self.output == ImageOutput::NativeWindow && native {
            // Reuse the source rectangles and overlay clipping of Kitty. The
            // window takes the pixels before any payload is encoded.
            return ImagePresentation::Graphics(GraphicsProtocol::Kitty);
        }
        match choose_presentation(mode, &self.hints, self.probe) {
            // The session owner has no terminal to send graphics to. Without
            // this the image would leave blank rows.
            ImagePresentation::Graphics(_) if self.output == ImageOutput::DetachedCells => {
                ImagePresentation::Placeholder
            }
            presentation => presentation,
        }
    }

    /// Wraps a graphics sequence so that it reaches the outer terminal.
    pub(crate) fn wrap(&self, sequence: &str) -> String {
        if self.hints.tmux {
            tmux_passthrough(sequence)
        } else {
            sequence.to_string()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TerminalHints {
    pub term: String,
    pub term_program: String,
    pub lc_terminal: String,
    pub colorterm: String,
    pub kitty: bool,
    pub wezterm: bool,
    pub ghostty: bool,
    pub konsole: bool,
    pub iterm: bool,
    pub vscode: bool,
    pub sixel_term: bool,
    pub tmux: bool,
    pub herdr: bool,
    pub zellij: bool,
    /// GNU screen does not relay Kitty or Sixel. A failed query stays on half-blocks.
    pub screen: bool,
    pub truecolor: bool,
}

impl TerminalHints {
    fn from_env(var: impl Fn(&str) -> Option<String>) -> Self {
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
            term,
            term_program,
            lc_terminal,
            colorterm,
            kitty,
            wezterm,
            ghostty,
            konsole,
            iterm,
            vscode,
            sixel_term,
            tmux,
            herdr,
            zellij,
            screen,
            truecolor,
        }
    }

    /// Multiplexers whose environment lies about the outer terminal.
    ///
    /// Herdr, tmux, and Zellij can relay graphics, but only an answered query
    /// proves it. GNU screen does not relay Kitty or Sixel, so a failed query
    /// is the fallback. Leaked `GHOSTTY_RESOURCES_DIR` or `KITTY_WINDOW_ID`
    /// must not choose a protocol by itself.
    fn query_required(&self) -> bool {
        self.tmux || self.herdr || self.zellij || self.screen
    }

    fn prefer_kitty(&self) -> bool {
        self.kitty || self.wezterm || self.ghostty || self.konsole
    }

    fn prefer_iterm(&self) -> bool {
        self.iterm || self.vscode
    }

    fn prefer_sixel(&self) -> bool {
        self.sixel_term
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Probe {
    pub kitty: bool,
    pub sixel: bool,
    /// From `CSI 16 t` (`CSI 6 ; height ; width t`). Zero means the terminal
    /// did not answer.
    pub cell_width: u16,
    pub cell_height: u16,
}

fn choose_presentation(
    mode: MarkdownImagesMode,
    hints: &TerminalHints,
    probe: Probe,
) -> ImagePresentation {
    match mode {
        MarkdownImagesMode::Off => ImagePresentation::Placeholder,
        MarkdownImagesMode::Halfblocks => ImagePresentation::Halfblocks,
        MarkdownImagesMode::Kitty => ImagePresentation::Graphics(GraphicsProtocol::Kitty),
        MarkdownImagesMode::Iterm2 => ImagePresentation::Graphics(GraphicsProtocol::Iterm2),
        MarkdownImagesMode::Sixel => ImagePresentation::Graphics(GraphicsProtocol::Sixel),
        MarkdownImagesMode::Auto => {
            if let Some(protocol) = detected_graphics(hints, probe) {
                ImagePresentation::Graphics(protocol)
            } else if hints.truecolor {
                ImagePresentation::Halfblocks
            } else {
                ImagePresentation::Placeholder
            }
        }
    }
}

/// Kitty, then iTerm2, then Sixel.
///
/// A successful Kitty or Sixel query wins inside every multiplexer, including
/// Herdr, tmux, and Zellij. Those three parse or relay the protocol, but their
/// environment variables describe the wrong terminal, so hints are used only
/// after the query fails and only outside a multiplexer. GNU screen does not
/// relay graphics; a failed query there stays on half-blocks.
fn detected_graphics(hints: &TerminalHints, probe: Probe) -> Option<GraphicsProtocol> {
    if probe.kitty {
        return Some(GraphicsProtocol::Kitty);
    }
    if hints.query_required() {
        return probe.sixel.then_some(GraphicsProtocol::Sixel);
    }
    if hints.prefer_kitty() {
        return Some(GraphicsProtocol::Kitty);
    }
    if hints.prefer_iterm() {
        return Some(GraphicsProtocol::Iterm2);
    }
    if probe.sixel || hints.prefer_sixel() {
        return Some(GraphicsProtocol::Sixel);
    }
    None
}

fn parse_probe_response(bytes: &[u8]) -> Probe {
    let text = String::from_utf8_lossy(bytes);
    let (cell_height, cell_width) = parse_cell_pixels(bytes).unwrap_or((0, 0));
    Probe {
        kitty: text.contains("i=31;OK") || text.contains("_Gi=31;OK"),
        sixel: da1_has_sixel(bytes),
        cell_width,
        cell_height,
    }
}

/// `CSI 6 ; height ; width t` from `CSI 16 t`.
fn parse_cell_pixels(bytes: &[u8]) -> Option<(u16, u16)> {
    let mut index = 0;
    while index + 3 < bytes.len() {
        if bytes[index] != 0x1b || bytes[index + 1] != b'[' {
            index += 1;
            continue;
        }
        let mut cursor = index + 2;
        let mut numbers = Vec::new();
        let mut number = 0u16;
        let mut saw_digit = false;
        let mut valid = true;
        while cursor < bytes.len() {
            match bytes[cursor] {
                b'0'..=b'9' => {
                    let digit = u16::from(bytes[cursor] - b'0');
                    number = number.saturating_mul(10).saturating_add(digit);
                    saw_digit = true;
                }
                b';' if saw_digit => {
                    numbers.push(number);
                    number = 0;
                    saw_digit = false;
                }
                b't' if saw_digit => {
                    numbers.push(number);
                    if numbers.first() == Some(&6) && numbers.len() >= 3 {
                        let height = numbers[1];
                        let width = numbers[2];
                        if width > 0 && height > 0 {
                            return Some((height, width));
                        }
                    }
                    break;
                }
                _ => {
                    valid = false;
                    break;
                }
            }
            cursor += 1;
        }
        if !valid {
            index += 1;
            continue;
        }
        break;
    }
    None
}

fn da1_has_sixel(bytes: &[u8]) -> bool {
    let mut index = 0;
    while index + 2 < bytes.len() {
        let start = if bytes[index] == 0x1b && bytes[index + 1] == b'[' {
            index + 2
        } else {
            index += 1;
            continue;
        };
        if bytes.get(start) != Some(&b'?') {
            index += 1;
            continue;
        }
        let mut cursor = start + 1;
        let mut number = None;
        let mut saw_four = false;
        let mut valid = true;
        while cursor < bytes.len() {
            match bytes[cursor] {
                b'0'..=b'9' => {
                    let digit = u16::from(bytes[cursor] - b'0');
                    number = Some(
                        number
                            .unwrap_or(0u16)
                            .saturating_mul(10)
                            .saturating_add(digit),
                    );
                }
                b';' => {
                    saw_four |= number == Some(4);
                    number = None;
                }
                b'c' => {
                    saw_four |= number == Some(4);
                    return saw_four || da1_has_sixel(&bytes[cursor + 1..]);
                }
                _ => {
                    valid = false;
                    break;
                }
            }
            cursor += 1;
        }
        if !valid {
            index += 1;
            continue;
        }
        break;
    }
    false
}

fn tmux_passthrough(sequence: &str) -> String {
    let mut out = String::from("\u{1b}Ptmux;\u{1b}");
    for character in sequence.chars() {
        if character == '\u{1b}' {
            out.push('\u{1b}');
        }
        out.push(character);
    }
    out.push_str("\u{1b}\\");
    out
}

fn probe_query(tmux: bool) -> String {
    let parts = [KITTY_GRAPHICS_QUERY, DA1_QUERY, CELL_SIZE_QUERY];
    if tmux {
        parts.into_iter().map(tmux_passthrough).collect()
    } else {
        parts.concat()
    }
}

fn probe_terminal() -> Probe {
    // Only the Unix backend consumes raw probe replies. ConPTY delivers an
    // unanswered device-attributes reply to the editor as ordinary keystrokes.
    if !cfg!(unix) || !std::io::IsTerminal::is_terminal(&std::io::stdin()) {
        return Probe::default();
    }
    let query = probe_query(std::env::var_os("TMUX").is_some());
    let mut output = std::io::stdout();
    if std::io::Write::write_all(&mut output, query.as_bytes()).is_err()
        || std::io::Write::flush(&mut output).is_err()
    {
        return Probe::default();
    }
    let mut probe = parse_probe_response(&read_probe_response(PROBE_TIMEOUT));
    if probe.cell_width == 0 || probe.cell_height == 0 {
        if let Some((width, height)) = ioctl_cell_pixels() {
            probe.cell_width = width;
            probe.cell_height = height;
        }
    }
    probe
}

fn ioctl_cell_pixels() -> Option<(u16, u16)> {
    #[cfg(unix)]
    {
        let mut size = libc::winsize {
            ws_row: 0,
            ws_col: 0,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        let rc = unsafe { libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut size) };
        if rc != 0 || size.ws_col == 0 || size.ws_row == 0 {
            return None;
        }
        // Multiplexers often report a character grid and zero pixel size.
        if size.ws_xpixel == 0 || size.ws_ypixel == 0 {
            return None;
        }
        let width = size.ws_xpixel / size.ws_col;
        let height = size.ws_ypixel / size.ws_row;
        (width > 0 && height > 0).then_some((width, height))
    }
    #[cfg(not(unix))]
    {
        None
    }
}

#[cfg(unix)]
fn read_probe_response(timeout: Duration) -> Vec<u8> {
    let mut buf = Vec::new();
    let deadline = std::time::Instant::now() + timeout;
    while std::time::Instant::now() < deadline {
        let remain = deadline.saturating_duration_since(std::time::Instant::now());
        let mut pollfd = libc::pollfd {
            fd: libc::STDIN_FILENO,
            events: libc::POLLIN,
            revents: 0,
        };
        let millis = i32::try_from(remain.as_millis()).unwrap_or(i32::MAX).max(1);
        let ready = unsafe { libc::poll(&mut pollfd, 1, millis) };
        if ready <= 0 {
            break;
        }
        let mut tmp = [0u8; 2048];
        let read = unsafe { libc::read(libc::STDIN_FILENO, tmp.as_mut_ptr().cast(), tmp.len()) };
        if read <= 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..read as usize]);
        if buf.len() > 8_192 {
            break;
        }
    }
    buf
}

#[cfg(not(unix))]
fn read_probe_response(_timeout: Duration) -> Vec<u8> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hints(vars: &[(&str, &str)]) -> TerminalHints {
        TerminalHints::from_env(|key| {
            vars.iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| (*value).to_string())
        })
    }

    #[test]
    fn probe_response_detects_kitty_ok_and_sixel_attribute() {
        let both = parse_probe_response(b"\x1b_Gi=31;OK\x1b\\\x1b[?64;1;2;4;6c");
        assert!(both.kitty);
        assert!(both.sixel);
        let vt100 = parse_probe_response(b"\x1b[?1;2c");
        assert!(!vt100.kitty);
        assert!(!vt100.sixel);
        assert!(da1_has_sixel(b"\x1b[?4c"));
        assert!(!da1_has_sixel(b"\x1b[?62;22c"));
        let rejected = parse_probe_response(b"\x1b_Gi=31;EINVAL\x1b\\");
        assert!(!rejected.kitty);
    }

    #[test]
    fn env_hints_prefer_kitty_then_iterm_then_sixel() {
        let kitty = hints(&[("KITTY_WINDOW_ID", "1"), ("COLORTERM", "truecolor")]);
        assert_eq!(
            detected_graphics(&kitty, Probe::default()),
            Some(GraphicsProtocol::Kitty)
        );
        let ghostty = hints(&[("GHOSTTY_RESOURCES_DIR", "/usr/share/ghostty")]);
        assert_eq!(
            detected_graphics(&ghostty, Probe::default()),
            Some(GraphicsProtocol::Kitty)
        );
        let wezterm = hints(&[("WEZTERM_EXECUTABLE", "/wezterm")]);
        assert_eq!(
            detected_graphics(&wezterm, Probe::default()),
            Some(GraphicsProtocol::Kitty)
        );
        let iterm = hints(&[("TERM_PROGRAM", "iTerm.app"), ("LC_TERMINAL", "iTerm2")]);
        assert_eq!(
            detected_graphics(&iterm, Probe::default()),
            Some(GraphicsProtocol::Iterm2)
        );
        let vscode = hints(&[("TERM_PROGRAM", "vscode")]);
        assert_eq!(
            detected_graphics(&vscode, Probe::default()),
            Some(GraphicsProtocol::Iterm2)
        );
        let foot = hints(&[("TERM", "foot")]);
        assert_eq!(
            detected_graphics(&foot, Probe::default()),
            Some(GraphicsProtocol::Sixel)
        );
        let queried = hints(&[("TERM", "xterm-256color")]);
        assert_eq!(
            detected_graphics(
                &queried,
                Probe {
                    kitty: true,
                    sixel: true,
                    ..Probe::default()
                }
            ),
            Some(GraphicsProtocol::Kitty)
        );
        assert_eq!(
            detected_graphics(
                &queried,
                Probe {
                    kitty: false,
                    sixel: true,
                    ..Probe::default()
                }
            ),
            Some(GraphicsProtocol::Sixel)
        );
    }

    #[test]
    fn tmux_ignores_env_graphics_until_a_query_succeeds() {
        let kitty_tmux = hints(&[("TMUX", "/tmp/tmux-1"), ("KITTY_WINDOW_ID", "1")]);
        assert_eq!(detected_graphics(&kitty_tmux, Probe::default()), None);
        assert_eq!(
            detected_graphics(
                &kitty_tmux,
                Probe {
                    kitty: true,
                    sixel: false,
                    ..Probe::default()
                }
            ),
            Some(GraphicsProtocol::Kitty)
        );
        assert_eq!(
            choose_presentation(
                MarkdownImagesMode::Auto,
                &kitty_tmux,
                Probe {
                    kitty: true,
                    sixel: false,
                    ..Probe::default()
                }
            ),
            ImagePresentation::Graphics(GraphicsProtocol::Kitty)
        );
        let wrapped = tmux_passthrough(KITTY_GRAPHICS_QUERY);
        assert!(wrapped.starts_with("\u{1b}Ptmux;\u{1b}"));
        assert!(wrapped.contains("\u{1b}\u{1b}_G"));
        assert!(wrapped.ends_with("\u{1b}\\"));
        assert!(probe_query(true).contains("Ptmux"));
        assert!(probe_query(false).starts_with(KITTY_GRAPHICS_QUERY));
        assert!(probe_query(false).contains(DA1_QUERY));
        assert!(probe_query(false).contains(CELL_SIZE_QUERY));
        assert!(probe_query(true).contains(CELL_SIZE_QUERY));
    }

    #[test]
    fn auto_falls_back_to_halfblocks_then_placeholder() {
        let plain = hints(&[("TERM", "xterm-256color"), ("COLORTERM", "truecolor")]);
        assert_eq!(
            choose_presentation(MarkdownImagesMode::Auto, &plain, Probe::default()),
            ImagePresentation::Halfblocks
        );
        let dumb = hints(&[("TERM", "dumb")]);
        assert_eq!(
            choose_presentation(MarkdownImagesMode::Auto, &dumb, Probe::default()),
            ImagePresentation::Placeholder
        );
        assert_eq!(
            choose_presentation(
                MarkdownImagesMode::Off,
                &plain,
                Probe {
                    kitty: true,
                    sixel: true,
                    ..Probe::default()
                }
            ),
            ImagePresentation::Placeholder
        );
        assert_eq!(
            choose_presentation(MarkdownImagesMode::Kitty, &dumb, Probe::default()),
            ImagePresentation::Graphics(GraphicsProtocol::Kitty)
        );
    }

    #[test]
    fn multiplexers_use_kitty_when_the_query_succeeds() {
        let probe = Probe {
            kitty: true,
            sixel: false,
            cell_width: 10,
            cell_height: 22,
        };
        let herdr = hints(&[
            ("HERDR_ENV", "1"),
            ("TERM_PROGRAM", "ghostty"),
            ("GHOSTTY_RESOURCES_DIR", "/usr/share/ghostty"),
        ]);
        assert!(herdr.herdr && herdr.ghostty && herdr.query_required());
        assert_eq!(
            detected_graphics(&herdr, probe),
            Some(GraphicsProtocol::Kitty)
        );
        assert_eq!(
            choose_presentation(MarkdownImagesMode::Auto, &herdr, probe),
            ImagePresentation::Graphics(GraphicsProtocol::Kitty)
        );
        // A leaked Ghostty variable is not a protocol. Herdr answers the query
        // itself; until that answer arrives, auto mode stays on half-blocks.
        assert_eq!(
            choose_presentation(MarkdownImagesMode::Auto, &herdr, Probe::default()),
            ImagePresentation::Halfblocks
        );

        let zellij = hints(&[("ZELLIJ_SESSION_NAME", "dev"), ("COLORTERM", "truecolor")]);
        assert_eq!(
            choose_presentation(MarkdownImagesMode::Auto, &zellij, probe),
            ImagePresentation::Graphics(GraphicsProtocol::Kitty)
        );
        assert_eq!(
            choose_presentation(MarkdownImagesMode::Auto, &zellij, Probe::default()),
            ImagePresentation::Halfblocks
        );

        let screen = hints(&[("STY", "123.pts-0.box"), ("KITTY_WINDOW_ID", "1")]);
        assert!(screen.screen);
        assert_eq!(
            choose_presentation(MarkdownImagesMode::Auto, &screen, Probe::default()),
            ImagePresentation::Halfblocks
        );
        let (height, width) = parse_cell_pixels(b"\x1b[6;22;10t").unwrap();
        assert_eq!((height, width), (22, 10));
        assert!(parse_cell_pixels(b"\x1b[6;0;0t").is_none());
    }

    #[test]
    fn a_detached_session_shows_text_where_its_owner_would_show_graphics() {
        let mut terminal = TerminalGraphics::with_hints(hints(&[
            ("KITTY_WINDOW_ID", "1"),
            ("COLORTERM", "truecolor"),
        ]));
        let kitty = ImagePresentation::Graphics(GraphicsProtocol::Kitty);
        assert_eq!(terminal.presentation(MarkdownImagesMode::Auto), kitty);
        terminal.set_output(ImageOutput::DetachedCells);
        for mode in [
            MarkdownImagesMode::Auto,
            MarkdownImagesMode::Kitty,
            MarkdownImagesMode::Sixel,
        ] {
            assert_eq!(terminal.presentation(mode), ImagePresentation::Placeholder);
        }
        // Half-blocks are cells, so they reach the attached terminal.
        assert_eq!(
            terminal.presentation(MarkdownImagesMode::Halfblocks),
            ImagePresentation::Halfblocks
        );
        terminal.set_output(ImageOutput::NativeWindow);
        assert_eq!(terminal.presentation(MarkdownImagesMode::Sixel), kitty);
        assert_eq!(
            terminal.presentation(MarkdownImagesMode::Off),
            ImagePresentation::Placeholder
        );
    }

    #[test]
    fn zooming_replaces_the_cell_size_that_the_terminal_reported() {
        let mut terminal = TerminalGraphics::with_hints(hints(&[]));
        assert!(!terminal.note_cell_size(Some((8, 16))), "never asked");
        let probe = Probe {
            cell_width: 10,
            cell_height: 22,
            ..Probe::default()
        };
        assert!(terminal.note_probe(probe, Some((10, 21))));
        // The two sources disagree by rounding, which is not a zoom.
        assert!(!terminal.note_cell_size(Some((10, 21))));
        assert!(!terminal.note_cell_size(None));
        assert_eq!(terminal.cell(), CellPixels::measured(10, 22));
        assert!(terminal.note_cell_size(Some((14, 30))));
        assert_eq!(terminal.cell(), CellPixels::measured(14, 30));
        assert!(!terminal.note_cell_size(Some((14, 30))));
    }
}
