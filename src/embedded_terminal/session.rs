//! One libghostty-vt terminal connected to a child process.
//!
//! Ghostty's handles stay on the editor thread. Three helper threads do the blocking
//! work: reading the PTY, writing it, and waiting for the child.

use std::{
    ffi::OsString,
    io::Read,
    path::PathBuf,
    sync::mpsc::{self, Receiver, SyncSender, TryRecvError},
    time::{Duration, Instant},
};

use anyhow::Context;
use crossterm::event::{KeyEvent, KeyModifiers, MouseButton};
use fragile::Fragile;
use ghostty_vt::{
    fmt::{Format, Formatter, FormatterOptions},
    focus, key, mouse, paste,
    render::{CellIterator, CursorVisualStyle, RenderState, RowIterator},
    screen::{Screen, TrackedGridRef},
    selection::Selection,
    style::{PaletteIndex, RgbColor, Underline},
    terminal::{
        ClipboardLocation, ColorScheme, Event, Mode, Options, Point, PointCoordinate, PointSpace,
        ProgressState, ScrollViewport, Terminal,
    },
};
use portable_pty::{native_pty_system, ChildKiller, CommandBuilder, MasterPty, PtySize};

use super::{
    input::Input,
    keys,
    sgr::{self, Attributes},
    ExitStatus, MouseInput, ProcessControl, Pumped, RemoteProcess, ScreenOptions, ScreenPosition,
    SpawnOptions, TerminalColors, TerminalCursor, TerminalCursorShape, Transcript,
};
use crate::{color::Color, theme::Style};

/// Output parsed per editor tick. The rest waits, and the bounded channel makes a
/// program that prints faster than this block instead of growing memory.
const PUMP_BUDGET: Duration = Duration::from_millis(6);
const READ_CHUNK: usize = 64 * 1024;
const QUEUED_CHUNKS: usize = 16;
/// Answers and input that may wait for a program that does not read. Far more than one
/// needs, and little enough for one that asks forever.
const MAX_ANSWERS: usize = 64 * 1024;
const MAX_INPUT: usize = 16 * 1024 * 1024;
/// Answers a second to a program elsewhere, because Red cannot tell whether it reads.
const MAX_REMOTE_ANSWERS: usize = 16 * 1024;
/// A program that starts a synchronized frame and stalls must not freeze the window.
const MAX_RENDER_HOLD: Duration = Duration::from_millis(200);
/// A background job can keep the PTY open after the shell exits, and output of a program
/// that runs elsewhere can be late.
const EXIT_DRAIN: Duration = Duration::from_millis(500);
/// The same for a background job that never stops printing.
const MAX_EXIT_DRAIN: Duration = Duration::from_secs(2);
#[cfg(unix)]
const HANGUP_GRACE: Duration = Duration::from_millis(500);

/// Turns off what a program that ended, or crashed, may have left on: margins, origin and
/// insert mode, reverse video, mouse and focus reports, bracketed paste, keyboard
/// protocols, a hidden or restyled cursor, line drawing, links, colors and progress.
const LEFTOVERS: &str = concat!(
    "\x1b[!p\x1b[0m\x1b(B\x1b)B\x0f\x1b>\x1b[4l\x1b[r\x1b[?69l\x1b[?6l\x1b[?1l\x1b[?5l\x1b[?7h",
    "\x1b[?9l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1005l\x1b[?1006l\x1b[?1015l\x1b[?1016l",
    "\x1b[?1004l\x1b[?2004l\x1b[?2026l\x1b[?2048l\x1b[=0;1u\x1b[>4;0m\x1b[?25h\x1b[0 q",
    "\x1b]8;;\x1b\\\x1b]104\x1b\\\x1b]110\x1b\\\x1b]111\x1b\\\x1b]112\x1b\\\x1b]9;4;0\x1b\\",
);

const DEFAULT_FOREGROUND: Color = Color::Rgb {
    r: 0xd0,
    g: 0xd0,
    b: 0xd0,
};
const DEFAULT_BACKGROUND: Color = Color::Rgb { r: 0, g: 0, b: 0 };

/// Ghostty's handles, which only the thread that made them may use.
struct Engine {
    terminal: Terminal,
    render: RenderState,
    rows: RowIterator,
    cells: CellIterator,
    key_encoder: key::Encoder,
    key_event: key::Event,
    mouse_encoder: mouse::Encoder,
    mouse_event: mouse::Event,
    /// Where the output of the current command begins, after [`TerminalSession::begin`].
    chapter: Option<TrackedGridRef>,
}

/// The program behind a terminal.
struct Process {
    output: Output,
    exit: Receiver<ExitStatus>,
    host: Host,
}

enum Output {
    Pty(Receiver<Vec<u8>>),
    Remote(tokio::sync::mpsc::Receiver<Vec<u8>>),
}

/// Where the program runs, and so how to reach it.
enum Host {
    /// Red's own child, with threads that carry its bytes.
    Pty {
        master: Box<dyn MasterPty + Send>,
        input: Input,
        killer: Box<dyn ChildKiller + Send + Sync>,
        /// The child leads its own session, so this is also its process group.
        pid: Option<u32>,
        /// An interactive shell, which waits at a prompt between programs.
        interactive: bool,
        for_agent: bool,
    },
    Remote(tokio::sync::mpsc::UnboundedSender<ProcessControl>),
}

impl Output {
    fn try_recv(&mut self) -> Result<Vec<u8>, TryRecvError> {
        use tokio::sync::mpsc::error::TryRecvError as Remote;
        match self {
            Self::Pty(output) => output.try_recv(),
            Self::Remote(output) => output.try_recv().map_err(|error| match error {
                Remote::Empty => TryRecvError::Empty,
                Remote::Disconnected => TryRecvError::Disconnected,
            }),
        }
    }
}

impl Process {
    /// Sends input to the program, if there is one.
    fn send(process: Option<&Self>, bytes: Vec<u8>) {
        match process.map(|process| &process.host) {
            Some(Host::Pty { input, master, .. }) => {
                // The system turns Ctrl-C into a signal once it reads it, which is never
                // if the program leaves no room for more input.
                #[cfg(unix)]
                if input.is_stuck() {
                    if let Some(signal) = signal_of(&bytes, &**master) {
                        input.clear();
                        interrupt(signal, &**master);
                        return;
                    }
                }
                #[cfg(not(unix))]
                let _ = master;
                input.push(bytes, MAX_INPUT);
            }
            Some(Host::Remote(control)) => {
                let _ = control.send(ProcessControl::Input(bytes));
            }
            None => {}
        }
    }

    /// Answers a question of the program about the terminal.
    fn answer(process: Option<&Self>, bytes: Vec<u8>, sent: &mut (Instant, usize)) {
        match process.map(|process| &process.host) {
            Some(Host::Pty { input, .. }) => input.push(bytes, MAX_ANSWERS),
            Some(Host::Remote(control)) => {
                if sent.0.elapsed() >= Duration::from_secs(1) {
                    *sent = (Instant::now(), 0);
                }
                sent.1 += bytes.len();
                if sent.1 <= MAX_REMOTE_ANSWERS {
                    let _ = control.send(ProcessControl::Input(bytes));
                }
            }
            None => {}
        }
    }

    /// Whether the system still holds output that the reading thread has not taken yet. On
    /// a busy computer that thread can lag behind the end of the program.
    fn has_unread_output(&self) -> bool {
        #[cfg(unix)]
        if let Host::Pty { master, .. } = &self.host {
            return master.as_raw_fd().is_some_and(|fd| {
                let mut poll = libc::pollfd {
                    fd,
                    events: libc::POLLIN,
                    revents: 0,
                };
                // SAFETY: `poll` is one valid entry, and `master` keeps its file open.
                let ready = unsafe {
                    libc::poll(&mut poll, 1, /*timeout*/ 0)
                };
                ready == 1 && poll.revents & libc::POLLIN != 0
            });
        }
        false
    }

    fn stop(&mut self) {
        match &mut self.host {
            Host::Pty {
                master,
                killer,
                pid,
                ..
            } => hang_up(*pid, &**master, killer.as_mut()),
            Host::Remote(control) => {
                let _ = control.send(ProcessControl::Stop);
            }
        }
    }
}

pub struct TerminalSession {
    /// Editor futures must be `Send`, although the editor never changes threads.
    /// `Fragile` upholds that by panicking if the engine is used from another one.
    engine: Fragile<Engine>,
    default_colors: (Color, Color),
    /// `None` when only the output of a program is known.
    process: Option<Process>,
    /// Keys, pastes and the mouse do not reach the program. It still gets answers to
    /// its own questions about the terminal, which many programs wait for.
    read_only: bool,

    title: String,
    /// Percentage from the program's own progress reports.
    progress: Option<u8>,
    size: (u16, u16),
    focused: bool,
    hold_started: Option<Instant>,
    /// Drawing is owed, either for new output or for a scroll or resize.
    dirty: bool,
    exited: Option<(ExitStatus, Instant)>,
    exit_reported: bool,
    marks: ShellMarks,
    shell: Shell,
    /// Process groups of the agent's commands that ended and left something running.
    #[cfg(unix)]
    leftovers: Vec<i32>,
    /// Bytes of answers since a moment.
    answers: (Instant, usize),
    /// The user typed since the prompt was last known to be clear.
    was_typed_in: bool,
}

/// What a shell says about its commands with OSC 133. Programs can print the same marks,
/// so these count only from a shell that wrote them before anyone gave it a command.
#[derive(Default)]
struct ShellMarks {
    /// The shell marks its prompts, and so the ends of its commands too.
    trusted: bool,
    /// Someone typed something that may have started a program.
    entered: bool,
    /// A command started and has not ended.
    running: bool,
    ended: u64,
    last_code: Option<u32>,
    last_end: Option<Instant>,
    /// An end that came while a program was in front. The next prompt confirms it.
    unsure: Option<Option<u32>>,
    /// The end of the output so far, where a mark can be cut in two.
    rest: Vec<u8>,
}

/// The program that waits at the prompt, which `exec` can replace with another one.
#[derive(Debug, Default, PartialEq, Eq)]
enum Shell {
    /// Nobody has typed yet. It can still be a script that becomes the shell, and even
    /// `/bin/sh` is one on macOS.
    #[default]
    Starting,
    /// Someone typed before there was a prompt.
    TypedAhead,
    /// Its name, where the system tells.
    Known(Option<OsString>),
}

impl ShellMarks {
    /// Reads output that arrived while the shell itself was in front, or a program.
    fn read(&mut self, bytes: &[u8], is_shell_in_front: bool) {
        const END: &[u8] = b"\x1b]133;D";
        self.rest.extend_from_slice(bytes);
        let mut from = 0;
        while let Some(at) = self.rest[from..].iter().position(|byte| *byte == 0x1b) {
            let mark = &self.rest[from + at..];
            let is_prompt = mark.starts_with(b"\x1b]133;A");
            self.trusted |= is_prompt && !self.entered;
            self.running |= self.trusted && mark.starts_with(b"\x1b]133;C");
            // A prompt alone does not end a command: `read` in fish marks one too.
            if let Some(code) = self.unsure.filter(|_| is_prompt && is_shell_in_front) {
                self.end(code);
            }
            let mark = &self.rest[from + at..];
            let Some(code) = mark.strip_prefix(END) else {
                if END.starts_with(mark) {
                    from += at;
                    break;
                }
                from += at + 1;
                continue;
            };
            let end = code.iter().position(|byte| matches!(byte, 0x07 | 0x1b));
            let Some(end) = end.filter(|end| *end <= 64) else {
                // An unfinished mark waits for more, unless it is no mark at all.
                from += at + if code.len() > 64 { 1 } else { 0 };
                if code.len() > 64 {
                    continue;
                }
                break;
            };
            let code = std::str::from_utf8(&code[..end])
                .ok()
                .and_then(|code| code.strip_prefix(';')?.split(';').next()?.parse().ok());
            if is_shell_in_front {
                self.end(code);
            } else {
                self.unsure = Some(code);
            }
            from += at + END.len() + end;
        }
        let keeps = self.rest[from..].first() == Some(&0x1b);
        self.rest
            .drain(..if keeps { from } else { self.rest.len() });
    }

    fn end(&mut self, code: Option<u32>) {
        self.unsure = None;
        if self.trusted {
            self.ended += 1;
            self.running = false;
            self.last_code = code;
            self.last_end = Some(Instant::now());
        }
    }
}

impl std::fmt::Debug for TerminalSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never print the screen: it can hold secrets.
        f.debug_struct("TerminalSession")
            .field("has_process", &self.process.is_some())
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

impl TerminalSession {
    /// A screen without a program: it shows what [`Self::feed`] gives it.
    pub fn screen(options: &ScreenOptions) -> anyhow::Result<Self> {
        let size = (options.cols.max(1), options.rows.max(1));
        let mut terminal = Terminal::new(Options {
            cols: size.0,
            rows: size.1,
            ..Options::default()
        })?;
        // Lines are what the setting promises, so drop the default byte limit.
        terminal
            .set_scrollback_max_bytes((options.scrollback_lines == 0).then_some(0))?
            .set_scrollback_max_lines(Some(options.scrollback_lines))?;
        terminal.set_xtversion(Some(format!("red {}", env!("CARGO_PKG_VERSION"))));
        // Pixel sizes are unknown here, so give each cell a nominal 1x1.
        terminal.resize(size.0, size.1, 1, 1)?;
        let mut session = Self {
            engine: Fragile::new(Engine {
                terminal,
                render: RenderState::new()?,
                rows: RowIterator::new()?,
                cells: CellIterator::new()?,
                key_encoder: key::Encoder::new()?,
                key_event: key::Event::new()?,
                mouse_encoder: mouse::Encoder::new()?,
                mouse_event: mouse::Event::new()?,
                chapter: None,
            }),
            default_colors: (DEFAULT_FOREGROUND, DEFAULT_BACKGROUND),
            process: None,
            read_only: true,
            title: String::new(),
            progress: None,
            size,
            focused: false,
            hold_started: None,
            dirty: true,
            exited: None,
            exit_reported: false,
            marks: ShellMarks::default(),
            shell: Shell::Starting,
            #[cfg(unix)]
            leftovers: Vec::new(),
            answers: (Instant::now(), 0),
            was_typed_in: false,
        };
        session.set_colors(&options.colors);
        Ok(session)
    }

    pub fn spawn(options: SpawnOptions) -> anyhow::Result<Self> {
        let mut session = Self::screen(&options.screen)?;
        session.run(&options)?;
        Ok(session)
    }

    /// Runs a program on this screen, at its current size. After another one, call
    /// [`Self::begin`] first.
    pub fn run(&mut self, options: &SpawnOptions) -> anyhow::Result<()> {
        let size = self.size;
        let pair = native_pty_system()
            .openpty(pty_size(size))
            .context("Could not open a terminal")?;
        let mut command = CommandBuilder::new(&options.shell);
        if let Some(line) = &options.command {
            command.arg(if cfg!(windows) { "/C" } else { "-c" });
            command.arg(line);
        }
        command.cwd(&options.cwd);
        for (name, value) in [
            ("TERM", "xterm-256color"),
            ("COLORTERM", "truecolor"),
            ("TERM_PROGRAM", "red"),
            ("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION")),
        ] {
            command.env(name, value);
        }
        if options.for_agent {
            for (name, value) in super::PAGERS {
                command.env(name, value);
            }
        }
        // These describe the terminal Red runs in, not this one.
        for name in ["LINES", "COLUMNS", "TERMCAP"] {
            command.env_remove(name);
        }
        // First, because macOS drops the output of a program that ends before anyone reads
        // it, while this side of the terminal is still open here.
        let reader = pair.master.try_clone_reader()?;
        let (output_tx, output) = mpsc::sync_channel(QUEUED_CHUNKS);
        spawn_thread("terminal-read", move || read_output(reader, &output_tx))?;
        let mut child = pair
            .slave
            .spawn_command(command)
            .with_context(|| format!("Could not start {}", options.shell))?;
        drop(pair.slave);

        let pid = child.process_id();
        let killer = child.clone_killer();
        let writer = pair.master.take_writer()?;
        let (input, input_writer) = Input::new();
        let (exit_tx, exit) = mpsc::channel();
        spawn_thread("terminal-write", move || input_writer.run(writer))?;
        spawn_thread("terminal-wait", move || {
            let code = child.wait().map_or(1, |status| status.exit_code());
            let _ = exit_tx.send(ExitStatus { code });
        })?;

        self.process = Some(Process {
            output: Output::Pty(output),
            exit,
            host: Host::Pty {
                master: pair.master,
                input,
                killer,
                pid,
                interactive: options.command.is_none(),
                for_agent: options.for_agent,
            },
        });
        self.read_only = options.for_agent;
        Ok(())
    }

    /// Connects the screen to a program that runs elsewhere. It stays read-only.
    pub fn attach(&mut self, remote: RemoteProcess) {
        self.process = Some(Process {
            output: Output::Remote(remote.output),
            exit: remote.exit,
            host: Host::Remote(remote.control),
        });
    }

    /// Ends the program. Its last output and exit still arrive.
    pub fn stop(&mut self) {
        if let Some(process) = self.process.as_mut().filter(|_| self.exited.is_none()) {
            process.stop();
        }
    }

    /// What an agent's command leaves in the background may go on, but not after its
    /// terminal, because nobody would see it any more. The user's own is left alone.
    #[cfg(unix)]
    fn note_leftovers(&mut self) {
        if let Some(Host::Pty {
            pid: Some(pid),
            for_agent: true,
            ..
        }) = self.process.as_ref().map(|process| &process.host)
        {
            self.leftovers
                .extend(i32::try_from(*pid).ok().filter(|group| is_leftover(*group)));
        }
    }

    /// Makes room for another program after one that ended. It starts on a clean page,
    /// where a program that redraws the screen cannot touch what the last ones left in
    /// the history above.
    pub fn begin(&mut self) -> anyhow::Result<()> {
        self.stop();
        self.process = None;
        self.exited = None;
        self.exit_reported = false;
        self.read_only = true;
        self.title.clear();
        let used = self.tidy()?;
        let rows = self.size.1;
        let engine = self.engine.get_mut();
        // Line feeds at the bottom move the used rows, and no blank ones, up and out.
        let turn = format!("\x1b[{rows};1H{}\x1b[H", "\n".repeat(used));
        engine.terminal.vt_write(turn.as_bytes());
        // A taller window must not pull them back above the new output.
        engine.terminal.set_resize_pull_scrollback(false)?;
        let top = Point::Active(PointCoordinate { x: 0, y: 0 });
        engine.chapter = Some(engine.terminal.track_grid_ref(top)?);
        self.dirty = true;
        Ok(())
    }

    /// Ends the output of a program with a line of Red's own.
    pub fn close_chapter(&mut self, line: &str) -> anyhow::Result<()> {
        self.tidy()?;
        self.feed(&format!("\x1b[2m{line}\x1b[0m\n"));
        Ok(())
    }

    /// Undoes what a program can leave behind, and puts the cursor on the first free row
    /// below its output. Returns how many rows of the screen are used.
    fn tidy(&mut self) -> anyhow::Result<usize> {
        // It can stop in the middle of an escape sequence, which would swallow the rest.
        self.write("\x18\x1b\\");
        for leave in ["\x1b[?1049l", "\x1b[?1047l", "\x1b[?47l"] {
            if self.is_full_screen() {
                self.write(leave);
            }
        }
        self.write(LEFTOVERS);
        self.progress = None;
        self.hold_started = None;
        let terminal = &self.engine.get().terminal;
        let mut used = usize::from(terminal.cursor_y()?) + usize::from(terminal.cursor_x()? > 0);
        for y in (used..usize::from(self.size.1)).rev() {
            if self.row_has_text(y)? {
                used = y + 1;
                break;
            }
        }
        // The last row may be used too, so go below it with a line feed.
        let row = used.max(1);
        self.write(&format!(
            "\x1b[{row};1H{}",
            if used > 0 { "\n" } else { "" }
        ));
        self.engine
            .get_mut()
            .terminal
            .scroll_viewport(ScrollViewport::Bottom);
        Ok(used)
    }

    fn row_has_text(&self, y: usize) -> anyhow::Result<bool> {
        for x in 0..self.size.0 {
            let point = Point::Active(PointCoordinate { x, y: y as u32 });
            if self
                .engine
                .get()
                .terminal
                .grid_ref(point)?
                .cell()?
                .has_text()?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Writes to the screen for Red. Nothing hears the answers.
    fn write(&mut self, sequence: &str) {
        let terminal = &mut self.engine.get_mut().terminal;
        terminal.vt_write(sequence.as_bytes());
        terminal.events().for_each(drop);
        self.dirty = true;
    }

    pub fn size(&self) -> (u16, u16) {
        self.size
    }

    /// Row where the output of the current command begins, counted like
    /// [`ScreenPosition`].
    fn first_row(&self) -> usize {
        let chapter = self.engine.get().chapter.as_ref();
        let point = chapter.and_then(|start| start.point(PointSpace::Screen).ok()?);
        point.map_or(0, |point| point.y as usize)
    }

    /// Text of the current command alone, or of all there is before [`Self::begin`].
    pub fn output(&self) -> anyhow::Result<String> {
        let engine = self.engine.get();
        // The start is lost when the program clears the history or outgrows it. All that
        // is left is its own then.
        let start = match &engine.chapter {
            Some(start) if !self.is_full_screen() => start.snapshot(&engine.terminal)?,
            _ => None,
        };
        let Some(start) = start else {
            return Ok(self.transcript()?.text);
        };
        let end = engine.terminal.grid_ref(Point::Screen(PointCoordinate {
            x: self.size.0 - 1,
            y: u32::try_from(engine.terminal.total_rows()?.saturating_sub(1))?,
        }))?;
        let selection = Selection::new(start, end, false);
        let options = FormatterOptions::new()
            .with_format(Format::Plain)
            .with_unwrap(true)
            .with_trim(true)
            .with_selection(&selection);
        let bytes = Formatter::new(&engine.terminal, options)?.format_alloc()?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// Lets the user type into a program the agent started.
    pub fn take_control(&mut self) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.process.is_some() && self.exited.is_none(),
            "the program is not running"
        );
        self.read_only = false;
        Ok(())
    }

    pub fn return_control(&mut self) {
        self.read_only = true;
    }

    fn is_full_screen(&self) -> bool {
        matches!(
            self.engine.get().terminal.active_screen(),
            Ok(Screen::Alternate)
        )
    }

    /// Keeps the user's keys out while the agent has their shell.
    pub fn set_read_only(&mut self, read_only: bool) {
        self.read_only = read_only;
    }

    /// Whether the user may have left something at the prompt. Even after Enter, a shell
    /// can still wait for the end of a quote.
    pub fn was_typed_in(&self) -> bool {
        self.was_typed_in
    }

    /// Puts a command at the prompt without running it, as if pasted, so that the shell
    /// neither completes nor expands it.
    pub fn enter_command(&mut self, line: &str) {
        self.note_input();
        let bytes = if self.mode(Mode::BRACKETED_PASTE) {
            format!("\x1b[200~{line}\x1b[201~")
        } else {
            line.to_string()
        };
        Process::send(self.process.as_ref(), bytes.into_bytes());
    }

    /// Runs what [`Self::enter_command`] put at the prompt. Its output begins here.
    pub fn submit_command(&mut self) -> anyhow::Result<()> {
        let terminal = &self.engine.get().terminal;
        let at = Point::Active(PointCoordinate {
            x: 0,
            y: u32::from(terminal.cursor_y()?),
        });
        let start = terminal.track_grid_ref(at)?;
        self.engine.get_mut().chapter = Some(start);
        self.marks.entered = true;
        Process::send(self.process.as_ref(), b"\r".to_vec());
        Ok(())
    }

    /// Presses Ctrl-C, which also clears a prompt and leaves its text in sight.
    pub fn interrupt(&mut self) {
        self.was_typed_in = false;
        Process::send(self.process.as_ref(), vec![0x03]);
    }

    /// Called before the shell gets input. With a prompt in sight, and nothing typed so
    /// far, the program is the shell.
    fn note_input(&mut self) {
        if self.shell == Shell::Starting {
            self.shell = if self.edits_line() || self.prompt().is_some() {
                Shell::Known(self.program())
            } else {
                Shell::TypedAhead
            };
        }
    }

    /// Name of the program that runs in the first process of the terminal, where the
    /// system tells.
    fn program(&self) -> Option<OsString> {
        match &self.process.as_ref()?.host {
            Host::Pty { pid, .. } => program_name((*pid)?),
            Host::Remote(_) => None,
        }
    }

    /// Name of the shell, where the system tells.
    pub fn shell_name(&self) -> Option<String> {
        self.program()?.into_string().ok()
    }

    /// Whether the shell marks its prompts and commands.
    pub fn has_marks(&self) -> bool {
        self.marks.trusted
    }

    /// Whether the shell has reported a command that is not done. It can be one of its own,
    /// such as `read`, which [`Self::is_busy`] cannot see.
    pub fn is_in_command(&self) -> bool {
        self.marks.running
    }

    /// Whether the program edits its line itself, as a shell does at its prompt. While a
    /// plain `read` waits, the system does that.
    pub fn edits_line(&self) -> bool {
        #[cfg(unix)]
        if let Some(Host::Pty { master, .. }) = self.process.as_ref().map(|process| &process.host) {
            use nix::sys::termios::LocalFlags;
            let modes = master.get_termios();
            return modes.is_some_and(|modes| !modes.local_flags.contains(LocalFlags::ICANON));
        }
        false
    }

    /// Commands the shell has reported as done, and the exit code of the last one.
    pub fn commands_done(&self) -> (u64, Option<u32>) {
        (self.marks.ended, self.marks.last_code)
    }

    /// When the shell last reported a command as done.
    pub fn last_done(&self) -> Option<Instant> {
        self.marks.last_end
    }

    /// Text between a position and the cursor, without the breaks of wrapped rows.
    pub fn text_since(&self, from: (usize, usize)) -> anyhow::Result<String> {
        let terminal = &self.engine.get().terminal;
        let to = self.position().cursor;
        let mut text = String::new();
        for row in from.0..=to.0 {
            if row > from.0 && !self.continues_line(row)? {
                text.push('\n');
            }
            let start = if row == from.0 { from.1 } else { 0 };
            let end = if row == to.0 {
                to.1
            } else {
                usize::from(self.size.0)
            };
            for x in start..end {
                let point = Point::Screen(PointCoordinate {
                    x: u16::try_from(x)?,
                    y: u32::try_from(row)?,
                });
                let mut cell = ['\0'; 8];
                let cell_ref = terminal.grid_ref(point)?;
                let length = cell_ref.graphemes(&mut cell)?;
                if length > 0 {
                    text.extend(&cell[..length]);
                } else if !matches!(
                    cell_ref.cell()?.wide()?,
                    ghostty_vt::screen::CellWide::SpacerTail
                        | ghostty_vt::screen::CellWide::SpacerHead
                ) {
                    text.push(' ');
                }
            }
        }
        Ok(text)
    }

    /// Folder the program is in now, where the system tells.
    pub fn directory(&self) -> Option<PathBuf> {
        match &self.process.as_ref()?.host {
            Host::Pty { pid, .. } => working_directory((*pid)?),
            Host::Remote(_) => None,
        }
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    /// Shows output of a program that runs elsewhere. It cannot answer or copy.
    pub fn feed(&mut self, text: &str) {
        // Output read through a pipe has bare line feeds, which a PTY would translate.
        let bytes = text.replace('\n', "\r\n");
        self.engine.get_mut().terminal.vt_write(bytes.as_bytes());
        self.dirty = true;
        self.apply_events(&mut Pumped::default());
    }

    /// Reports the end of a program that runs elsewhere.
    pub fn finish(&mut self, status: ExitStatus) {
        self.exited.get_or_insert((status, Instant::now()));
    }

    pub fn progress(&self) -> Option<u8> {
        self.progress
    }

    /// Input from the user.
    fn send(&self, bytes: Vec<u8>) {
        if !self.read_only {
            Process::send(self.process.as_ref(), bytes);
        }
    }

    /// Feeds pending output to the emulator, within a time budget.
    pub fn pump(&mut self) -> Pumped {
        self.pump_at(Instant::now())
    }

    fn pump_at(&mut self, now: Instant) -> Pumped {
        let mut pumped = Pumped::default();
        // Asked first, so that what the thread takes meanwhile is read below.
        let is_unread = self.exited.is_some()
            && self
                .process
                .as_ref()
                .is_some_and(Process::has_unread_output);
        let mut is_late = is_unread;
        let started = Instant::now();
        let mut drained = self.process.is_none();
        let mut waits_for_more = false;
        while let Some(process) = &mut self.process {
            match process.output.try_recv() {
                Ok(bytes) => {
                    is_late = false;
                    let is_shell = matches!(
                        process.host,
                        Host::Pty {
                            interactive: true,
                            ..
                        }
                    );
                    if is_shell {
                        // Asked after the read, when a program that just ended is gone.
                        let is_in_front = !self.is_busy();
                        self.marks.read(&bytes, is_in_front);
                    }
                    self.engine.get_mut().terminal.vt_write(&bytes);
                    self.dirty = true;
                    self.apply_events(&mut pumped);
                }
                Err(TryRecvError::Empty) => {
                    waits_for_more = true;
                    break;
                }
                Err(TryRecvError::Disconnected) => {
                    drained = true;
                    break;
                }
            }
            if started.elapsed() >= PUMP_BUDGET {
                break;
            }
        }
        if self.shell == Shell::TypedAhead && self.edits_line() {
            self.shell = Shell::Known(self.program());
        }
        if self.exited.is_none() {
            let status = self.process.as_ref().map(|process| process.exit.try_recv());
            match status {
                Some(Ok(status)) => {
                    self.exited = Some((status, now));
                    #[cfg(unix)]
                    self.note_leftovers();
                }
                // Whoever ran it is gone, and the program with it.
                Some(Err(TryRecvError::Disconnected)) => {
                    self.exited = Some((ExitStatus { code: 1 }, now));
                }
                _ => {}
            }
        }
        if let Some((status, at)) = self.exited {
            let patience = if waits_for_more && !is_unread {
                EXIT_DRAIN
            } else {
                MAX_EXIT_DRAIN
            };
            // With output on its way, the end waits for the thread, however long it takes.
            let is_over = !is_late && now.saturating_duration_since(at) >= patience;
            if !self.exit_reported && (drained || is_over) {
                self.exit_reported = true;
                pumped.exited = Some(status);
            }
        }
        let held = self
            .hold_started
            .is_some_and(|at| at.elapsed() < MAX_RENDER_HOLD);
        if !held && self.hold_started.take().is_some() {
            let _ = self
                .engine
                .get_mut()
                .terminal
                .set_mode(Mode::SYNC_OUTPUT, false);
        }
        pumped.changed = !held && std::mem::take(&mut self.dirty);
        pumped
    }

    fn apply_events(&mut self, pumped: &mut Pumped) {
        for event in self.engine.get_mut().terminal.events() {
            match event {
                Event::PtyWrite(bytes) => {
                    Process::answer(self.process.as_ref(), bytes, &mut self.answers);
                }
                Event::ProgressReport { state, progress } => {
                    self.progress = progress.filter(|_| state == ProgressState::Set);
                }
                Event::TitleChanged(title) => {
                    self.title = title.chars().filter(|c| !c.is_control()).collect();
                    pumped.title_changed = true;
                }
                Event::ClipboardWrite(write)
                    if matches!(
                        write.location,
                        ClipboardLocation::Standard | ClipboardLocation::Selection
                    ) =>
                {
                    let text = write
                        .contents
                        .into_iter()
                        .find(|content| content.mime.starts_with("text/plain"))
                        .and_then(|content| String::from_utf8(content.data).ok());
                    pumped.clipboard = text.or(pumped.clipboard.take());
                }
                Event::RenderHold(true) => self.hold_started = Some(Instant::now()),
                Event::RenderHold(false) => self.hold_started = None,
                _ => {}
            }
        }
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    /// Whether closing would interrupt something other than an idle shell prompt.
    /// Platforms that cannot tell report true while the child runs.
    pub fn is_busy(&self) -> bool {
        let Some(process) = self.process.as_ref().filter(|_| self.exited.is_none()) else {
            return false;
        };
        // A shell can replace itself with the command it runs, in the same process.
        let Host::Pty {
            interactive: true,
            master,
            pid,
            ..
        } = &process.host
        else {
            return true;
        };
        #[cfg(unix)]
        if let (Some(foreground), Some(pid)) = (master.process_group_leader(), *pid) {
            let is_replaced = || match &self.shell {
                Shell::Known(Some(shell)) => program_name(pid).is_some_and(|name| name != *shell),
                _ => false,
            };
            return i64::from(foreground) != i64::from(pid) || is_replaced();
        }
        #[cfg(not(unix))]
        let _ = (master, pid);
        true
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        let size = (cols.max(1), rows.max(1));
        if size == self.size {
            return;
        }
        self.size = size;
        if let Err(error) = self.engine.get_mut().terminal.resize(size.0, size.1, 1, 1) {
            crate::log!("terminal resize failed: {error}");
        }
        match self.process.as_ref().map(|process| &process.host) {
            Some(Host::Pty { master, .. }) => {
                if let Err(error) = master.resize(pty_size(size)) {
                    crate::log!("PTY resize failed: {error}");
                }
            }
            Some(Host::Remote(control)) => {
                let (cols, rows) = size;
                let _ = control.send(ProcessControl::Resize { cols, rows });
            }
            None => {}
        }
        self.dirty = true;
        // An in-band size report is queued like any other reply.
        self.apply_events(&mut Pumped::default());
    }

    pub fn set_colors(&mut self, colors: &TerminalColors) {
        let engine = self.engine.get_mut();
        self.default_colors = (
            colors.foreground.unwrap_or(DEFAULT_FOREGROUND),
            colors.background.unwrap_or(DEFAULT_BACKGROUND),
        );
        let scheme = if self.default_colors.1.is_light() {
            ColorScheme::Light
        } else {
            ColorScheme::Dark
        };
        engine.terminal.set_color_scheme(Some(scheme));
        let applied = (|| -> ghostty_vt::error::Result<()> {
            // Start from Ghostty's palette so a gap does not keep an earlier theme's color.
            engine.terminal.set_default_color_palette(None)?;
            let mut palette = engine.terminal.default_color_palette()?;
            for (index, color) in (0u8..).zip(colors.ansi) {
                if let Some(color) = color {
                    palette.set(PaletteIndex(index), rgb(color));
                }
            }
            engine
                .terminal
                .set_default_fg_color(Some(rgb(self.default_colors.0)))?
                .set_default_bg_color(Some(rgb(self.default_colors.1)))?
                .set_default_color_palette(Some(palette))?;
            Ok(())
        })();
        if let Err(error) = applied {
            crate::log!("terminal colors were not applied: {error}");
        }
        self.dirty = true;
    }

    pub fn send_key(&mut self, key: &KeyEvent) {
        let engine = self.engine.get_mut();
        if !keys::fill(&mut engine.key_event, key) {
            return;
        }
        // Ghostty reports these unambiguously even to programs that never asked.
        let plain = engine
            .terminal
            .kitty_keyboard_flags()
            .is_ok_and(|flags| flags.is_empty());
        if let Some(byte) = keys::control_byte(key).filter(|_| plain) {
            self.type_bytes(vec![byte]);
            return;
        }
        let mut bytes = Vec::new();
        engine
            .key_encoder
            .set_options_from_terminal(&engine.terminal);
        // Crossterm has already told Alt apart from an Option-typed character.
        engine
            .key_encoder
            .set_macos_option_as_alt(key::OptionAsAlt::True);
        match engine
            .key_encoder
            .encode_to_vec(&engine.key_event, &mut bytes)
        {
            Ok(()) => self.type_bytes(bytes),
            Err(error) => crate::log!("terminal key encoding failed: {error}"),
        }
    }

    /// Whether the program can tell a paste from typing. A shell then runs nothing of it
    /// before Enter.
    pub fn brackets_pastes(&self) -> bool {
        self.mode(Mode::BRACKETED_PASTE)
    }

    pub fn paste(&mut self, text: &str) {
        let bracketed = self.brackets_pastes();
        let mut text = text.as_bytes().to_vec();
        // Room for the brackets around text that is encoded in place.
        let mut encoded = vec![0; text.len() + 32];
        match paste::encode(&mut text, bracketed, &mut encoded) {
            Ok(length) => {
                encoded.truncate(length);
                self.type_bytes(encoded);
            }
            Err(error) => crate::log!("terminal paste failed: {error}"),
        }
    }

    /// Input returns the view to the prompt, as it does in other terminals.
    fn type_bytes(&mut self, bytes: Vec<u8>) {
        let engine = self.engine.get_mut();
        if bytes.is_empty() || self.read_only {
            return;
        }
        if !engine.terminal.is_viewport_active().unwrap_or(true) {
            engine.terminal.scroll_viewport(ScrollViewport::Bottom);
            self.dirty = true;
        }
        self.was_typed_in = true;
        self.note_input();
        // Newer keyboard protocols write Enter and Ctrl-J as escape sequences.
        self.marks.entered |= bytes
            .iter()
            .any(|byte| matches!(byte, b'\r' | b'\n' | 0x1b));
        self.send(bytes);
    }

    /// Forwards mouse input if the program asked for it. Returns whether it did.
    pub fn mouse(
        &mut self,
        input: MouseInput,
        modifiers: KeyModifiers,
        x: usize,
        y: usize,
    ) -> bool {
        let engine = self.engine.get_mut();
        if self.read_only || !engine.terminal.is_mouse_tracking().unwrap_or(false) {
            return false;
        }
        let button = |button| match button {
            MouseButton::Left => mouse::Button::Left,
            MouseButton::Right => mouse::Button::Right,
            MouseButton::Middle => mouse::Button::Middle,
        };
        let (action, pressed) = match input {
            MouseInput::Press(which) => (mouse::Action::Press, Some(button(which))),
            MouseInput::Release(which) => (mouse::Action::Release, Some(button(which))),
            MouseInput::Drag(which) => (mouse::Action::Motion, Some(button(which))),
            MouseInput::Move => (mouse::Action::Motion, None),
            MouseInput::WheelUp => (mouse::Action::Press, Some(mouse::Button::Four)),
            MouseInput::WheelDown => (mouse::Action::Press, Some(mouse::Button::Five)),
        };
        engine
            .mouse_event
            .set_action(action)
            .set_button(pressed)
            .set_mods(keys::modifiers(modifiers))
            .set_position(mouse::Position {
                x: x as f32 + 0.5,
                y: y as f32 + 0.5,
            });
        engine
            .mouse_encoder
            .set_options_from_terminal(&engine.terminal)
            .set_size(mouse::EncoderSize {
                screen_width: u32::from(self.size.0),
                screen_height: u32::from(self.size.1),
                cell_width: 1,
                cell_height: 1,
                padding_top: 0,
                padding_bottom: 0,
                padding_right: 0,
                padding_left: 0,
            })
            .set_any_button_pressed(matches!(input, MouseInput::Drag(_)));
        let mut bytes = Vec::new();
        if engine
            .mouse_encoder
            .encode_to_vec(&engine.mouse_event, &mut bytes)
            .is_ok()
            && !bytes.is_empty()
        {
            self.send(bytes);
        }
        true
    }

    /// Scrolls history, or moves inside full-screen programs that have none.
    pub fn wheel(&mut self, lines: isize) {
        if !self.is_full_screen() {
            self.engine
                .get_mut()
                .terminal
                .scroll_viewport(ScrollViewport::Delta(lines));
            self.dirty = true;
        } else if self.mode(Mode::ALT_SCROLL) {
            let code = if lines < 0 {
                crossterm::event::KeyCode::Up
            } else {
                crossterm::event::KeyCode::Down
            };
            for _ in 0..lines.unsigned_abs() {
                self.send_key(&KeyEvent::new(code, KeyModifiers::NONE));
            }
        }
    }

    pub fn set_focused(&mut self, focused: bool) {
        if std::mem::replace(&mut self.focused, focused) == focused {
            return;
        }
        if self.mode(Mode::FOCUS_EVENT) {
            let event = if focused {
                focus::Event::Gained
            } else {
                focus::Event::Lost
            };
            let mut bytes = [0; 8];
            if let Ok(length) = event.encode(&mut bytes) {
                self.send(bytes[..length].to_vec());
            }
        }
    }

    fn mode(&self, mode: Mode) -> bool {
        let engine = self.engine.get();
        engine.terminal.mode(mode).unwrap_or(false)
    }

    /// Reports each visible run of cells as `(column, row, text, style)`.
    /// Cells without their own colors leave them unset, so the theme shows through.
    pub fn draw(
        &mut self,
        mut paint: impl FnMut(usize, usize, &str, &Style),
    ) -> Option<TerminalCursor> {
        match self.draw_frame(&mut paint) {
            Ok(cursor) => cursor,
            Err(error) => {
                crate::log!("terminal frame failed: {error}");
                None
            }
        }
    }

    fn draw_frame(
        &mut self,
        paint: &mut impl FnMut(usize, usize, &str, &Style),
    ) -> ghostty_vt::error::Result<Option<TerminalCursor>> {
        let engine = self.engine.get_mut();
        let snapshot = engine.render.update(&engine.terminal)?;
        let reverse_video = engine.terminal.mode(Mode::REVERSE_COLORS).unwrap_or(false);
        let mut rows = engine.rows.update(&snapshot)?;
        let (mut run, mut text) = (String::new(), String::new());
        let mut y = 0;
        while let Some(row) = rows.next() {
            let mut cells = engine.cells.update(row)?;
            let (mut x, mut start) = (0, 0);
            let mut style = Style::default();
            let mut run_is_ascii = true;
            run.clear();
            while let Some(cell) = cells.next() {
                let column = x;
                x += 1;
                text.clear();
                cell.graphemes_utf8(&mut text)?;
                if text.is_empty() {
                    // Painting a space under the right half of a wide character
                    // would erase it.
                    if is_wide_tail(cell)? {
                        continue;
                    }
                    text.push(' ');
                }
                let raw = cell.style()?;
                let cell_style = Attributes {
                    fg: cell.fg_color()?.map(color),
                    bg: cell.bg_color()?.map(color),
                    bold: raw.bold,
                    italic: raw.italic,
                    underline: raw.underline != Underline::None,
                    faint: raw.faint,
                    inverse: raw.inverse != reverse_video,
                    invisible: raw.invisible,
                }
                .resolve(self.default_colors);
                // Pin every non-ASCII cell to its column: Red and the program may
                // disagree about how wide it is.
                let ascii = text.len() == 1;
                if !run.is_empty() && (cell_style != style || !ascii || !run_is_ascii) {
                    paint(start, y, &run, &style);
                    run.clear();
                }
                if run.is_empty() {
                    start = column;
                    style = cell_style;
                }
                run.push_str(&text);
                run_is_ascii = ascii;
            }
            if !run.is_empty() {
                paint(start, y, &run, &style);
            }
            y += 1;
        }
        let cursor = snapshot.cursor()?;
        snapshot.clean()?;
        Ok(cursor
            .viewport
            .filter(|_| cursor.visible)
            .map(|at| TerminalCursor {
                x: usize::from(at.x) - usize::from(at.at_wide_tail && at.x > 0),
                y: usize::from(at.y),
                shape: match cursor.visual_style {
                    CursorVisualStyle::Bar => TerminalCursorShape::Bar,
                    CursorVisualStyle::Underline => TerminalCursorShape::Underline,
                    _ => TerminalCursorShape::Block,
                },
            }))
    }

    pub fn position(&self) -> ScreenPosition {
        let terminal = &self.engine.get().terminal;
        let read = || -> ghostty_vt::error::Result<ScreenPosition> {
            let above = terminal
                .total_rows()?
                .saturating_sub(usize::from(self.size.1));
            Ok(ScreenPosition {
                cursor: (
                    above + usize::from(terminal.cursor_y()?),
                    usize::from(terminal.cursor_x()?),
                ),
                top: terminal.scrollbar()?.offset as usize,
            })
        };
        read().unwrap_or_default()
    }

    /// Shows history from `row` on, counted like [`ScreenPosition`].
    pub fn scroll_to_row(&mut self, row: usize) {
        let terminal = &mut self.engine.get_mut().terminal;
        terminal.scroll_viewport(ScrollViewport::Row(row));
        self.dirty = true;
    }

    /// First rows of the lines the current command printed that satisfy `wanted`, counted
    /// like [`ScreenPosition`].
    pub fn rows_where(&self, wanted: impl Fn(&str) -> bool) -> anyhow::Result<Vec<usize>> {
        let text = self.transcript()?.text;
        let mut lines = text.lines();
        let first = self.first_row();
        let terminal = &self.engine.get().terminal;
        let mut found = Vec::new();
        for row in 0..terminal.total_rows()? {
            if self.continues_line(row)? {
                continue;
            }
            match lines.next() {
                Some(line) if row >= first && wanted(line) => found.push(row),
                Some(_) => {}
                None => break,
            }
        }
        Ok(found)
    }

    /// Whether output wrapped onto `row` from the one above.
    fn continues_line(&self, row: usize) -> anyhow::Result<bool> {
        if row == 0 {
            return Ok(false);
        }
        let point = Point::Screen(PointCoordinate {
            x: 0,
            y: row as u32,
        });
        let row = self.engine.get().terminal.grid_ref(point)?.row()?;
        Ok(row.is_wrap_continuation()?)
    }

    /// Text left of the cursor when it rests after some on its row, as after a question.
    pub fn prompt(&self) -> Option<String> {
        let (row, column) = self.position().cursor;
        let terminal = &self.engine.get().terminal;
        if column == 0 || !terminal.is_cursor_visible().unwrap_or(false) {
            return None;
        }
        let mut text = String::new();
        for x in 0..column {
            let point = Point::Screen(PointCoordinate {
                x: u16::try_from(x).ok()?,
                y: u32::try_from(row).ok()?,
            });
            let mut cell = ['\0'; 8];
            let length = terminal.grid_ref(point).ok()?.graphemes(&mut cell).ok()?;
            text.extend(if length == 0 {
                &[' '][..]
            } else {
                &cell[..length]
            });
        }
        Some(text)
    }

    /// Copies the screen and history as text.
    pub fn transcript(&self) -> anyhow::Result<Transcript> {
        let engine = self.engine.get();
        let options = FormatterOptions::new()
            .with_format(Format::Vt)
            .with_unwrap(true)
            .with_trim(true);
        let bytes = Formatter::new(&engine.terminal, options)?.format_alloc()?;
        let palette = engine.terminal.color_palette()?;
        let (mut text, spans) = sgr::parse(
            &String::from_utf8_lossy(&bytes),
            self.default_colors,
            |index| color(palette.get(PaletteIndex(index))),
        );

        let total = engine.terminal.total_rows()?;
        let rows = usize::from(engine.terminal.rows()?);
        let cursor_row = total.saturating_sub(rows) + usize::from(engine.terminal.cursor_y()?);
        let top_row = engine.terminal.scrollbar()?.offset as usize;
        // Rows and lines differ wherever output wrapped. Count both positions together.
        let (mut line, mut wrapped) = (0, 0);
        let (mut cursor_line, mut cursor_wrapped, mut top) = (0, 0, (0, 0));
        for row in 0..=cursor_row.max(top_row).min(total.saturating_sub(1)) {
            if row > 0 {
                if self.continues_line(row)? {
                    wrapped += 1;
                } else {
                    (line, wrapped) = (line + 1, 0);
                }
            }
            if row == top_row {
                top = (line, wrapped);
            }
            if row == cursor_row {
                (cursor_line, cursor_wrapped) = (line, wrapped);
            }
        }
        // The formatter drops blank rows at the end, where a cursor can still be.
        while text.matches('\n').count() < cursor_line {
            text.push('\n');
        }
        let column =
            cursor_wrapped * usize::from(self.size.0) + usize::from(engine.terminal.cursor_x()?);
        let cursor_text = text.lines().nth(cursor_line).unwrap_or_default();
        let column = crate::unicode_utils::column_to_grapheme(cursor_text, column);
        Ok(Transcript {
            text,
            spans,
            cursor: (cursor_line, column),
            top,
        })
    }
}

impl Drop for TerminalSession {
    fn drop(&mut self) {
        self.stop();
        #[cfg(unix)]
        {
            self.leftovers.retain(|group| is_leftover(*group));
            end_groups(&self.leftovers);
        }
    }
}

#[cfg(target_os = "macos")]
fn working_directory(pid: u32) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    // SAFETY: all-zero bytes are a valid value of this plain C struct.
    let mut info: libc::proc_vnodepathinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of_val(&info);
    // SAFETY: the pointer and the size describe `info`, which outlives the call.
    let read = unsafe {
        libc::proc_pidinfo(
            i32::try_from(pid).ok()?,
            libc::PROC_PIDVNODEPATHINFO,
            0,
            (&raw mut info).cast(),
            size as i32,
        )
    };
    if usize::try_from(read).ok()? != size {
        return None;
    }
    let path = info.pvi_cdir.vip_path.as_flattened();
    let bytes: Vec<u8> = path
        .iter()
        .take_while(|byte| **byte != 0)
        .map(|byte| *byte as u8)
        .collect();
    (!bytes.is_empty()).then(|| PathBuf::from(std::ffi::OsStr::from_bytes(&bytes)))
}

#[cfg(target_os = "linux")]
fn working_directory(pid: u32) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/cwd")).ok()
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn working_directory(_: u32) -> Option<PathBuf> {
    None
}

/// Name of the program a process runs. A shell can `exec` another one in its place.
#[cfg(target_os = "macos")]
fn program_name(pid: u32) -> Option<OsString> {
    use std::os::unix::ffi::OsStringExt;
    let mut path = vec![0; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the pointer and the size describe `path`, which outlives the call.
    let length = unsafe {
        libc::proc_pidpath(
            i32::try_from(pid).ok()?,
            path.as_mut_ptr().cast(),
            path.len() as u32,
        )
    };
    path.truncate(usize::try_from(length).ok().filter(|length| *length > 0)?);
    let path = PathBuf::from(OsString::from_vec(path));
    path.file_name().map(OsString::from)
}

#[cfg(target_os = "linux")]
fn program_name(pid: u32) -> Option<OsString> {
    let path = std::fs::read_link(format!("/proc/{pid}/exe")).ok()?;
    let name = path.file_name()?;
    // An upgrade can replace the file of a shell that runs.
    let name = name
        .to_str()
        .map(|name| name.trim_end_matches(" (deleted)"));
    name.map(OsString::from)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn program_name(_: u32) -> Option<OsString> {
    None
}

/// The signal the system would make of a key, such as Ctrl-C.
#[cfg(unix)]
fn signal_of(bytes: &[u8], master: &dyn MasterPty) -> Option<i32> {
    use nix::sys::termios::{LocalFlags, SpecialCharacterIndices as Key};
    let [byte] = bytes else {
        return None;
    };
    let modes = master.get_termios()?;
    if !modes.local_flags.contains(LocalFlags::ISIG) {
        return None;
    }
    [
        (Key::VINTR, libc::SIGINT),
        (Key::VQUIT, libc::SIGQUIT),
        (Key::VSUSP, libc::SIGTSTP),
    ]
    .into_iter()
    .find_map(|(key, signal)| (modes.control_chars[key as usize] == *byte).then_some(signal))
}

/// Does what the system does for such a key: signals the program in front, and drops the
/// input it has not read, which the shell would take for its own.
#[cfg(unix)]
fn interrupt(signal: i32, master: &dyn MasterPty) {
    use std::os::{fd::AsRawFd, unix::fs::OpenOptionsExt};
    if let Some(group) = master.process_group_leader().filter(|group| *group > 1) {
        // SAFETY: killpg only takes integers, and the group belongs to this PTY.
        unsafe { libc::killpg(group, signal) };
    }
    let Some(name) = master.tty_name() else {
        return;
    };
    let terminal = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOCTTY | libc::O_NONBLOCK)
        .open(name);
    if let Ok(terminal) = terminal {
        // SAFETY: the descriptor stays open for the call.
        unsafe { libc::tcflush(terminal.as_raw_fd(), libc::TCIFLUSH) };
    }
}

/// Process groups that were told to end, and when.
#[cfg(unix)]
static ENDING: std::sync::Mutex<Vec<(i32, Instant)>> = std::sync::Mutex::new(Vec::new());

/// Kills the programs that were told to end [`HANGUP_GRACE`] ago and did not. Returns
/// whether there are others left.
#[cfg(unix)]
fn kill_the_rest() -> bool {
    let mut ending = ENDING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    ending.retain(|(group, since)| {
        let is_due = since.elapsed() >= HANGUP_GRACE;
        // SAFETY: killpg only takes integers. Signal 0 only asks whether the group exists.
        let is_there = unsafe { libc::killpg(*group, if is_due { libc::SIGKILL } else { 0 }) == 0 };
        is_there && !is_due
    });
    !ending.is_empty()
}

/// Waits, no longer than programs get to end by themselves, until those of closed
/// terminals are gone. For when Red ends, and its threads with it.
pub fn end_programs() {
    #[cfg(unix)]
    while kill_the_rest() {
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Ends the child the way closing a terminal does, then insists.
#[cfg(unix)]
fn hang_up(pid: Option<u32>, master: &dyn MasterPty, _: &mut (dyn ChildKiller + Send + Sync)) {
    let foreground = master.process_group_leader();
    let mut groups: Vec<i32> = pid
        .and_then(|pid| i32::try_from(pid).ok())
        .into_iter()
        .chain(foreground)
        // 0 and 1 would address Red's own group or everything.
        .filter(|group| *group > 1)
        .collect();
    groups.dedup();
    end_groups(&groups);
}

/// Whether a group outlived its leader. The system gives the number of a group to no
/// other process while the group exists, so a leader that is there is a stranger.
#[cfg(unix)]
fn is_leftover(group: i32) -> bool {
    // SAFETY: both only take integers, and signal 0 only asks.
    group > 1 && unsafe { libc::kill(group, 0) != 0 && libc::killpg(group, 0) == 0 }
}

#[cfg(unix)]
fn end_groups(groups: &[i32]) {
    if groups.is_empty() {
        return;
    }
    for group in groups {
        // SAFETY: killpg only takes integers, and each group belongs to a terminal of Red.
        unsafe { libc::killpg(*group, libc::SIGHUP) };
    }
    let now = Instant::now();
    ENDING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .extend(groups.iter().map(|group| (*group, now)));
    let _ = spawn_thread("terminal-kill", || {
        std::thread::sleep(HANGUP_GRACE);
        kill_the_rest();
    });
}

#[cfg(not(unix))]
fn hang_up(_: Option<u32>, _: &dyn MasterPty, killer: &mut (dyn ChildKiller + Send + Sync)) {
    let _ = killer.kill();
}

fn is_wide_tail(cell: &ghostty_vt::render::CellIteration<'_>) -> ghostty_vt::error::Result<bool> {
    Ok(cell.raw_cell()?.wide()? == ghostty_vt::screen::CellWide::SpacerTail)
}

fn pty_size((cols, rows): (u16, u16)) -> PtySize {
    PtySize {
        rows,
        cols,
        pixel_width: 0,
        pixel_height: 0,
    }
}

fn color(RgbColor { r, g, b }: RgbColor) -> Color {
    Color::Rgb { r, g, b }
}

fn rgb(color: Color) -> RgbColor {
    match color {
        Color::Rgb { r, g, b } | Color::Rgba { r, g, b, .. } => RgbColor { r, g, b },
    }
}

fn spawn_thread(name: &str, body: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name(name.to_string())
        .spawn(body)
        .map(|_| ())
}

fn read_output(mut reader: Box<dyn Read + Send>, output: &SyncSender<Vec<u8>>) {
    let mut buffer = vec![0; READ_CHUNK];
    loop {
        match reader.read(&mut buffer) {
            // Linux reports EIO, not end of file, once the child side closes.
            Ok(0) => return,
            Ok(length) => {
                if output.send(buffer[..length].to_vec()).is_err() {
                    return;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return,
        }
    }
}

#[cfg(all(test, unix))]
#[path = "session_tests.rs"]
mod tests;
