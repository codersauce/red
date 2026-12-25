//! Terminal emulation and child processes for terminal windows.
//!
//! libghostty-vt owns the screen, scrollback and key encoding; a PTY owns the child.
//! Nothing here knows about editor windows. The rest of Red sees [`TerminalSession`]
//! and the plain types below, so builds without the `terminal` feature link a stub
//! whose `spawn` explains what is missing.

use std::path::PathBuf;

use tokio::sync::mpsc;

use crate::{color::Color, theme::Style};

mod sgr;

#[cfg(feature = "terminal")]
mod input;
#[cfg(feature = "terminal")]
mod keys;
#[cfg(feature = "terminal")]
mod session;
#[cfg(not(feature = "terminal"))]
#[path = "stub.rs"]
mod session;

pub use session::{end_programs, TerminalSession};

/// Whether this build can draw terminals.
pub const AVAILABLE: bool = cfg!(feature = "terminal");

/// Chunks of a few kilobytes that may wait for the screen.
const REMOTE_CHUNKS: usize = 64;

/// What to run and how the terminal starts out.
#[derive(Debug, Clone)]
#[cfg_attr(not(feature = "terminal"), allow(dead_code))]
pub struct SpawnOptions {
    /// Interactive shell, or the shell that runs `command`.
    pub shell: String,
    /// A command line passed to `shell -c`. `None` starts the shell itself.
    pub command: Option<String>,
    pub cwd: PathBuf,
    pub screen: ScreenOptions,
    /// The agent started it: the user watches, and nothing pages its output.
    pub for_agent: bool,
}

/// Pagers for a terminal whose output an agent reads: it cannot turn pages.
pub(crate) const PAGERS: [(&str, &str); 3] =
    [("PAGER", "cat"), ("GIT_PAGER", "cat"), ("GH_PAGER", "cat")];

/// Size, history and colors of a screen.
#[derive(Debug, Clone)]
#[cfg_attr(not(feature = "terminal"), allow(dead_code))]
pub struct ScreenOptions {
    pub cols: u16,
    pub rows: u16,
    pub scrollback_lines: usize,
    pub colors: TerminalColors,
}

/// Rows counted from the start of the history, which a growing screen keeps stable.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ScreenPosition {
    /// Row and column of the cursor.
    pub cursor: (usize, usize),
    /// First visible row.
    pub top: usize,
}

/// Theme colors a terminal reports to programs and resolves palette indexes with.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TerminalColors {
    pub foreground: Option<Color>,
    pub background: Option<Color>,
    /// The sixteen ANSI colors. Gaps keep Ghostty's defaults.
    pub ansi: [Option<Color>; 16],
}

/// A program that runs elsewhere, such as in the agent's sandbox, seen from the screen
/// that shows it. Dropping `control` ends the program.
#[derive(Debug)]
#[cfg_attr(not(feature = "terminal"), allow(dead_code))]
pub struct RemoteProcess {
    pub output: mpsc::Receiver<Vec<u8>>,
    pub exit: std::sync::mpsc::Receiver<ExitStatus>,
    pub control: mpsc::UnboundedSender<ProcessControl>,
}

/// The end of a [`RemoteProcess`] that runs it.
#[derive(Debug, Clone)]
pub struct ProcessOutput {
    /// Bounded, so a program that prints faster than Red draws has to wait.
    pub output: mpsc::Sender<Vec<u8>>,
    pub exit: std::sync::mpsc::Sender<ExitStatus>,
}

#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(not(feature = "terminal"), allow(dead_code))]
pub enum ProcessControl {
    Input(Vec<u8>),
    Resize { cols: u16, rows: u16 },
    Stop,
}

impl std::fmt::Debug for ProcessControl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            // Typed text can be a password.
            Self::Input(bytes) => write!(f, "Input({} bytes)", bytes.len()),
            Self::Resize { cols, rows } => write!(f, "Resize({cols}x{rows})"),
            Self::Stop => f.write_str("Stop"),
        }
    }
}

impl RemoteProcess {
    /// Both ends, and the requests the running side has to follow.
    pub fn channel() -> (Self, ProcessOutput, mpsc::UnboundedReceiver<ProcessControl>) {
        let (output_tx, output) = mpsc::channel(REMOTE_CHUNKS);
        let (exit_tx, exit) = std::sync::mpsc::channel();
        let (control, requests) = mpsc::unbounded_channel();
        (
            Self {
                output,
                exit,
                control,
            },
            ProcessOutput {
                output: output_tx,
                exit: exit_tx,
            },
            requests,
        )
    }
}

/// Everything the editor must react to after feeding pending output.
#[derive(Debug, Default)]
pub struct Pumped {
    /// The visible screen may differ from the last frame.
    pub changed: bool,
    pub title_changed: bool,
    /// Text a program copied with OSC 52.
    pub clipboard: Option<String>,
    /// Set once, after the child exited and its output was read.
    pub exited: Option<ExitStatus>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExitStatus {
    pub code: u32,
}

/// Cursor of a live terminal, relative to its top-left cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalCursor {
    pub x: usize,
    pub y: usize,
    pub shape: TerminalCursorShape,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalCursorShape {
    Block,
    Bar,
    Underline,
}

/// Screen and history as text, with soft-wrapped rows joined back into lines.
#[derive(Debug, Default, PartialEq)]
pub struct Transcript {
    pub text: String,
    /// Styled byte ranges in `text`, in order and without overlaps.
    pub spans: Vec<(std::ops::Range<usize>, Style)>,
    /// Line and grapheme column under the terminal cursor.
    pub cursor: (usize, usize),
    /// Line at the top of the screen, and how many of its rows are above it.
    pub top: (usize, usize),
}

/// Mouse input a program can ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseInput {
    Press(crossterm::event::MouseButton),
    Release(crossterm::event::MouseButton),
    Drag(crossterm::event::MouseButton),
    Move,
    WheelUp,
    WheelDown,
}
