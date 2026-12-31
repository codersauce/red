//! What the terminal can draw, and how large its cells are.
//!
//! Everything Red knows about image support goes through [`TerminalGraphics`].
//! `asked` finds it out with the deitty library, which asks the terminal and tmux.

use super::{CellPixels, GraphicsProtocol, ImagePresentation};
use crate::config::MarkdownImagesMode;

mod asked;
mod tmux_colors;

use asked::Detection;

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
    detection: Detection,
    cell: CellPixels,
    /// The size the operating system reported when `cell` was last set. `None`
    /// before the terminal was asked, when the size must not be refreshed.
    observed: Option<Option<(u16, u16)>>,
}

impl TerminalGraphics {
    pub(crate) fn from_env() -> Self {
        Self::with_detection(Detection::from_env())
    }

    fn with_detection(detection: Detection) -> Self {
        Self {
            output: ImageOutput::Terminal,
            detection,
            cell: CellPixels::default(),
            observed: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn outside_tmux() -> Self {
        Self::with_detection(Detection::for_test(&[]))
    }

    #[cfg(test)]
    pub(crate) fn inside_tmux() -> Self {
        Self::with_detection(Detection::for_test(&[("TMUX", "/tmp/tmux,1,0")]))
    }

    pub(crate) fn set_output(&mut self, output: ImageOutput) {
        self.output = output;
    }

    /// Asks the terminal what it supports. What the user types meanwhile arrives as
    /// ordinary events afterwards.
    pub(crate) fn probe(&mut self) {
        self.detection.ask();
        self.note_cell(self.detection.cell(), ioctl_cell_pixels());
    }

    /// Finds out in the background who looks through the multiplexer. Call it
    /// again when somebody else may have attached.
    pub(crate) fn ask_viewers(&mut self) {
        self.detection.ask_viewers();
    }

    /// Takes in who is looking. Returns whether that is news.
    pub(crate) fn poll_viewers(&mut self) -> bool {
        self.detection.poll_viewers()
    }

    fn note_cell(&mut self, told: Option<(u16, u16)>, observed: Option<(u16, u16)>) {
        self.cell = told
            .or(observed)
            .map(|(width, height)| CellPixels::measured(width, height))
            .unwrap_or_default();
        self.observed = Some(observed);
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
        match choose_presentation(mode, &self.detection) {
            // The session owner has no terminal to send graphics to. Without
            // this the image would leave blank rows.
            ImagePresentation::Graphics(_) if self.output == ImageOutput::DetachedCells => {
                ImagePresentation::Placeholder
            }
            presentation => presentation,
        }
    }

    /// Whether Kitty images are shown by text cells. tmux moves, clips and
    /// covers those like any text, while a sequence that it passes through
    /// draws wherever its cursor happens to be.
    pub(crate) fn images_in_text(&self) -> bool {
        self.output == ImageOutput::Terminal && self.detection.in_tmux()
    }

    /// The number before that of the first Kitty image. Programs that share a
    /// terminal also share its image numbers, so there each starts elsewhere.
    pub(crate) fn image_ids_after(&self) -> u32 {
        use std::hash::{BuildHasher, RandomState};
        if self.detection.in_multiplexer() {
            // Terminals can address numbers up to 24 bits by a color.
            RandomState::new().hash_one(()) as u32 & 0x00ff_ffff
        } else {
            0
        }
    }

    /// Wraps a graphics sequence so that it reaches the outer terminal.
    pub(crate) fn wrap(&self, sequence: &str) -> String {
        if self.detection.in_tmux() {
            tmux_passthrough(sequence)
        } else {
            sequence.to_string()
        }
    }
}

fn choose_presentation(mode: MarkdownImagesMode, detection: &Detection) -> ImagePresentation {
    match mode {
        MarkdownImagesMode::Off => ImagePresentation::Placeholder,
        MarkdownImagesMode::Halfblocks => ImagePresentation::Halfblocks,
        MarkdownImagesMode::Kitty => ImagePresentation::Graphics(GraphicsProtocol::Kitty),
        MarkdownImagesMode::Iterm2 => ImagePresentation::Graphics(GraphicsProtocol::Iterm2),
        MarkdownImagesMode::Sixel => ImagePresentation::Graphics(GraphicsProtocol::Sixel),
        MarkdownImagesMode::Auto => {
            if let Some(protocol) = detection.graphics() {
                ImagePresentation::Graphics(protocol)
            } else if detection.truecolor() {
                ImagePresentation::Halfblocks
            } else {
                ImagePresentation::Placeholder
            }
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    const KITTY: ImagePresentation = ImagePresentation::Graphics(GraphicsProtocol::Kitty);

    #[test]
    fn a_detached_session_shows_text_where_its_owner_would_show_graphics() {
        let variables = [("KITTY_WINDOW_ID", "1"), ("COLORTERM", "truecolor")];
        let mut terminal = TerminalGraphics::with_detection(Detection::for_test(&variables));
        assert_eq!(terminal.presentation(MarkdownImagesMode::Auto), KITTY);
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
        assert_eq!(terminal.presentation(MarkdownImagesMode::Sixel), KITTY);
        assert_eq!(
            terminal.presentation(MarkdownImagesMode::Off),
            ImagePresentation::Placeholder
        );
    }

    #[test]
    fn a_terminal_without_images_gets_half_blocks_if_it_has_the_colors() {
        let colors = Detection::for_test(&[("COLORTERM", "truecolor")]);
        let plain = Detection::for_test(&[]);
        let auto = |detection| choose_presentation(MarkdownImagesMode::Auto, detection);
        assert_eq!(auto(&colors), ImagePresentation::Halfblocks);
        assert_eq!(auto(&plain), ImagePresentation::Placeholder);
        assert_eq!(
            choose_presentation(MarkdownImagesMode::Kitty, &plain),
            KITTY
        );
    }

    #[test]
    fn zooming_replaces_the_cell_size_that_the_terminal_reported() {
        let mut terminal = TerminalGraphics::outside_tmux();
        assert!(!terminal.note_cell_size(Some((8, 16))), "never asked");
        terminal.note_cell(Some((10, 22)), Some((10, 21)));
        // The two sources disagree by rounding, which is not a zoom.
        assert!(!terminal.note_cell_size(Some((10, 21))));
        assert!(!terminal.note_cell_size(None));
        assert_eq!(terminal.cell(), CellPixels::measured(10, 22));
        assert!(terminal.note_cell_size(Some((14, 30))));
        assert_eq!(terminal.cell(), CellPixels::measured(14, 30));
        assert!(!terminal.note_cell_size(Some((14, 30))));
    }

    #[test]
    fn tmux_gets_wrapped_sequences() {
        let wrapped = TerminalGraphics::inside_tmux().wrap("\u{1b}_Gi=1\u{1b}\\");
        assert!(wrapped.starts_with("\u{1b}Ptmux;\u{1b}"));
        assert!(wrapped.ends_with("\u{1b}\u{1b}_Gi=1\u{1b}\u{1b}\\\u{1b}\\"));
        assert_eq!(TerminalGraphics::outside_tmux().wrap("x"), "x");
    }
}
