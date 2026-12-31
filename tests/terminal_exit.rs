//! Runs the real editor in a terminal of its own, to check how it starts and ends.
#![cfg(unix)]

use std::{
    fs::File,
    io::{Read as _, Write as _},
    os::{
        fd::{FromRawFd as _, OwnedFd},
        unix::process::ExitStatusExt as _,
    },
    path::Path,
    process::{Child, Command, ExitStatus, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use nix::{
    sys::signal::{kill, Signal},
    unistd::Pid,
};

const PATIENCE: Duration = Duration::from_secs(30);

struct Terminal {
    red: Child,
    input: File,
    screen: File,
    output: Arc<Mutex<Vec<u8>>>,
    closing: Arc<AtomicBool>,
    reader: Option<JoinHandle<()>>,
}

impl Terminal {
    /// Starts the editor and waits until it is drawn. This terminal never answers a question.
    fn start(home: &Path, folder: &Path, arguments: &[&str]) -> Self {
        let terminal = Self::launch(home, folder, arguments);
        terminal.wait_for("the first screen", |terminal| {
            terminal.is_raw() && terminal.wrote("\x1b[?2026l")
        });
        terminal
    }

    fn launch(home: &Path, folder: &Path, arguments: &[&str]) -> Self {
        let config = home.join(".config/red");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(config.join("config.toml"), "").unwrap();
        // A version that has not been seen yet would open its release notes over the file.
        let seen = concat!(
            r#"{"last_seen_version":""#,
            env!("CARGO_PKG_VERSION"),
            r#"","welcome_completed":true}"#
        );
        std::fs::write(config.join("preferences.json"), seen).unwrap();

        let (mut master, mut slave) = (0, 0);
        let mut size = libc::winsize {
            ws_row: 30,
            ws_col: 100,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: the pointers are valid for the call and the unused ones may be null.
        let opened = unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &raw mut size,
            )
        };
        assert_eq!(opened, 0, "{}", std::io::Error::last_os_error());
        // An editor that has the other end of its own terminal would keep it open.
        // SAFETY: openpty returned this descriptor, which is open.
        let kept = unsafe { libc::fcntl(master, libc::F_SETFD, libc::FD_CLOEXEC) };
        assert_eq!(kept, 0, "{}", std::io::Error::last_os_error());
        // SAFETY: openpty returned two new descriptors that nothing else owns.
        let (master, slave) = unsafe {
            (
                File::from(OwnedFd::from_raw_fd(master)),
                File::from(OwnedFd::from_raw_fd(slave)),
            )
        };

        let stdio = || Stdio::from(slave.try_clone().unwrap());
        let red = Command::new(env!("CARGO_BIN_EXE_red"))
            .args(arguments)
            .current_dir(folder)
            .env("HOME", home)
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env("XDG_DATA_HOME", home.join(".local/share"))
            .env("XDG_STATE_HOME", home.join(".local/state"))
            .env("XDG_CACHE_HOME", home.join(".cache"))
            .env("TERM", "xterm-256color")
            .stdin(stdio())
            .stdout(stdio())
            .stderr(stdio())
            .spawn()
            .unwrap();

        let output = Arc::new(Mutex::new(Vec::new()));
        let mut reader = master.try_clone().unwrap();
        let sink = output.clone();
        let closing = Arc::new(AtomicBool::new(false));
        let closes = closing.clone();
        let reader = std::thread::spawn(move || {
            let mut chunk = [0; 4096];
            while let Ok(read @ 1..) = reader.read(&mut chunk) {
                sink.lock().unwrap().extend_from_slice(&chunk[..read]);
                if closes.load(Ordering::Relaxed) {
                    break;
                }
            }
        });
        Self {
            red,
            input: master,
            screen: slave,
            output,
            closing,
            reader: Some(reader),
        }
    }

    /// Closes the terminal. The editor gets no signal, because it isn't the editor's
    /// controlling terminal.
    fn close(&mut self) {
        self.closing.store(true, Ordering::Relaxed);
        self.screen.write_all(b" ").unwrap();
        self.reader.take().unwrap().join().unwrap();
        self.input = File::open("/dev/null").unwrap();
    }

    fn wait_for(&self, what: &str, done: impl Fn(&Self) -> bool) {
        let start = Instant::now();
        while !done(self) {
            assert!(
                start.elapsed() < PATIENCE,
                "no {what}: {}",
                String::from_utf8_lossy(&self.output.lock().unwrap()).escape_debug()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn wrote(&self, text: &str) -> bool {
        let output = self.output.lock().unwrap();
        output
            .windows(text.len())
            .any(|window| window == text.as_bytes())
    }

    fn is_raw(&self) -> bool {
        use std::os::fd::AsRawFd as _;
        // SAFETY: termios is plain data and the descriptor is open.
        let modes = unsafe {
            let mut modes = std::mem::zeroed::<libc::termios>();
            assert_eq!(libc::tcgetattr(self.screen.as_raw_fd(), &mut modes), 0);
            modes
        };
        modes.c_lflag & libc::ICANON == 0
    }

    fn keys(&mut self, keys: &str) {
        self.input.write_all(keys.as_bytes()).unwrap();
        std::thread::sleep(Duration::from_millis(300));
    }

    /// Presses Esc and waits for Normal mode. A key that is read together with Esc would
    /// count as that key with Alt.
    fn leave_insert_mode(&mut self) {
        let before = self.output.lock().unwrap().len();
        self.input.write_all(b"\x1b").unwrap();
        self.wait_for("Normal mode", |terminal| {
            let output = terminal.output.lock().unwrap();
            String::from_utf8_lossy(&output[before..]).contains("NORMAL")
        });
    }

    /// Writes to the terminal until it takes no more. How much it takes depends on the system.
    fn fill(&self) {
        use std::os::{fd::AsRawFd as _, unix::fs::OpenOptionsExt as _};
        let mut name = [0; 256];
        // SAFETY: the descriptor is open and the length is that of the buffer.
        let result =
            unsafe { libc::ttyname_r(self.screen.as_raw_fd(), name.as_mut_ptr(), name.len()) };
        assert_eq!(result, 0);
        // SAFETY: ttyname_r has ended the name with a zero.
        let name = unsafe { std::ffi::CStr::from_ptr(name.as_ptr()) };
        // The editor's own descriptors must keep waiting, so this needs one of its own.
        let mut screen = File::options()
            .write(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
            .open(name.to_str().unwrap())
            .unwrap();
        // The system may still move what it has taken, which makes room again.
        let mut full = 0;
        let start = Instant::now();
        while full < 5 {
            assert!(start.elapsed() < PATIENCE, "the terminal doesn't fill up");
            match screen.write(b" ") {
                Ok(_) => full = 0,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    full += 1;
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(error) => panic!("{error}"),
            }
        }
    }

    fn end(&mut self) -> ExitStatus {
        let start = Instant::now();
        loop {
            if let Some(status) = self.red.try_wait().unwrap() {
                return status;
            }
            assert!(start.elapsed() < PATIENCE, "the editor doesn't end");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.red.kill();
        let _ = self.red.wait();
    }
}

fn holds_text(folder: &Path, text: &str) -> bool {
    std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .any(|entry| {
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                holds_text(&entry.path(), text)
            } else {
                std::fs::read(entry.path()).is_ok_and(|contents| {
                    contents
                        .windows(text.len())
                        .any(|window| window == text.as_bytes())
                })
            }
        })
}

#[test]
fn attached_write_quit_saves_the_edit_and_exits_successfully() {
    let home = tempfile::tempdir_in("/tmp").unwrap();
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("sample.txt");
    std::fs::write(&path, "untouched\n").unwrap();
    let mut terminal =
        Terminal::start(home.path(), folder.path(), &["--detach=tour", "sample.txt"]);
    terminal.keys("iEdited ");
    terminal.leave_insert_mode();
    terminal.keys(":wq\r");

    let status = terminal.end();
    assert_eq!(std::fs::read_to_string(path).unwrap(), "Edited untouched\n");
    assert!(status.success(), "attached client exited with {status}");
}

#[test]
fn a_signal_gives_the_terminal_back_and_keeps_unsaved_text() {
    use Signal::{SIGHUP, SIGINT, SIGTERM};
    // More than one at once is still one request. When a window closes, the system and the
    // shell send a hangup each.
    for signals in [
        &[SIGTERM][..],
        &[SIGHUP],
        &[SIGINT],
        &[SIGHUP; 4],
        &[SIGTERM; 4],
        &[SIGHUP, SIGTERM],
    ] {
        let signal = signals[0];
        let home = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("a.txt"), "one\n").unwrap();
        let mut terminal = Terminal::start(home.path(), folder.path(), &["a.txt"]);
        terminal.keys("iunsaved ");
        terminal.leave_insert_mode();
        // Once this second file exists, the editor has also handled the typed text.
        let ready = folder.path().join("ready.txt");
        terminal.keys(":new\r");
        terminal.keys(":w ready.txt\r");
        terminal.wait_for("handled keys", |_| ready.exists());

        for signal in signals {
            kill(Pid::from_raw(terminal.red.id() as i32), *signal).unwrap();
            // The system merges those that the editor has not seen yet.
            std::thread::sleep(Duration::from_millis(5));
        }

        assert_eq!(terminal.end().signal(), Some(signal as i32));
        assert!(!terminal.is_raw(), "{signals:?}: raw mode is still on");
        for sequence in ["\x1b[?1049l", "\x1b[?25h", "\x1b[?1000l", "\x1b[?2004l"] {
            terminal.wait_for(&format!("{sequence:?} after {signals:?}"), |terminal| {
                terminal.wrote(sequence)
            });
        }
        assert!(holds_text(home.path(), "unsaved one"), "{signals:?}");
    }
}

#[test]
fn a_terminal_that_closes_without_a_signal_ends_the_editor_and_keeps_unsaved_text() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(folder.path().join("a.txt"), "one\n").unwrap();
    let mut terminal = Terminal::start(home.path(), folder.path(), &["a.txt"]);
    terminal.keys("iunsaved ");
    terminal.leave_insert_mode();

    terminal.close();

    assert_eq!(terminal.end().signal(), Some(Signal::SIGHUP as i32));
    assert!(holds_text(home.path(), "unsaved one"));
}

#[test]
fn a_signal_while_the_terminal_is_asked_gives_it_back() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(folder.path().join("a.txt"), "one\n").unwrap();
    let mut terminal = Terminal::launch(home.path(), folder.path(), &["a.txt"]);
    // The last question. Red now waits for answers that don't come.
    terminal.wait_for("questions", |terminal| terminal.wrote("\x1b[c"));
    assert!(terminal.is_raw());

    kill(Pid::from_raw(terminal.red.id() as i32), Signal::SIGTERM).unwrap();

    assert_eq!(terminal.end().signal(), Some(Signal::SIGTERM as i32));
    assert!(!terminal.is_raw(), "raw mode is still on");
    terminal.wait_for("the shell's screen", |terminal| {
        terminal.wrote("\x1b[?1049l")
    });
}

#[test]
fn keys_and_a_paste_during_the_questions_arrive() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("a.txt");
    std::fs::write(&file, "one\n").unwrap();
    let mut terminal = Terminal::launch(home.path(), folder.path(), &["a.txt"]);
    terminal.wait_for("questions", |terminal| terminal.wrote("\x1b[c"));
    // Normal mode ignores a paste. The second one goes on after Red has stopped waiting
    // for answers.
    let typed = b"\x1b[200~dd\x1b[201~i\x1b[200~:q";
    terminal.input.write_all(typed).unwrap();
    terminal.wait_for("the editor's screen", |terminal| {
        terminal.wrote("\x1b[?1049h")
    });
    terminal.input.write_all(b"!\r\x1b[201~").unwrap();
    terminal.wait_for("the first screen", |terminal| terminal.wrote("\x1b[?2026l"));

    terminal.leave_insert_mode();
    terminal.keys(":w\r");
    terminal.wait_for("saved text", |_| {
        std::fs::read_to_string(&file).is_ok_and(|text| text != "one\n")
    });
    assert_eq!(std::fs::read_to_string(&file).unwrap(), ":q!\none\n");
}

#[test]
fn a_signal_ends_the_editor_when_the_terminal_takes_no_output() {
    // The editor may take five seconds to end by itself, and one to give the terminal back.
    // A second signal ends the first wait, unless it is a hangup.
    use Signal::{SIGHUP, SIGTERM};
    for (signals, end, seconds) in [
        (&[SIGTERM][..], SIGTERM, 5..12),
        (&[SIGTERM, SIGTERM], SIGTERM, 0..5),
        (&[SIGHUP, SIGTERM], SIGTERM, 0..5),
        (&[SIGHUP, SIGHUP], SIGHUP, 5..12),
    ] {
        let home = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("a.txt"), "some text\n".repeat(300)).unwrap();
        let mut terminal = Terminal::start(home.path(), folder.path(), &["a.txt"]);

        // The thread that reads the screen stops when it can't store what it has read.
        let output = terminal.output.clone();
        let stopped = output.lock().unwrap();
        terminal.fill();
        terminal.keys("\x06");
        let start = Instant::now();
        for signal in signals {
            assert!(
                terminal.red.try_wait().unwrap().is_none(),
                "the terminal still takes output"
            );
            kill(Pid::from_raw(terminal.red.id() as i32), *signal).unwrap();
            // Long enough to be a request of its own.
            std::thread::sleep(Duration::from_secs(1));
        }

        assert_eq!(terminal.end().signal(), Some(end as i32));
        let time = start.elapsed();
        assert!(seconds.contains(&time.as_secs()), "{signals:?}: {time:?}");
        assert!(!terminal.is_raw(), "raw mode is still on");
        drop(stopped);
    }
}

#[test]
fn a_deleted_start_folder_is_only_an_error() {
    let home = tempfile::tempdir().unwrap();
    let parent = tempfile::tempdir().unwrap();
    let folder = parent.path().join("folder");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("a.txt"), "one\n").unwrap();
    let mut terminal = Terminal::start(home.path(), &folder, &["a.txt"]);
    std::fs::remove_dir_all(&folder).unwrap();

    terminal.keys("\x10");
    terminal.keys(":w new.txt\r");
    terminal.keys(":saveas other.txt\r");
    let kept = parent.path().join("kept.txt");
    terminal.keys("istill ");
    terminal.leave_insert_mode();
    terminal.keys(&format!(":w {}\r", kept.display()));
    terminal.wait_for("saved text", |_| {
        std::fs::read_to_string(&kept).is_ok_and(|text| text == "still one\n")
    });
    terminal.keys(":q!\r");
    assert!(terminal.end().success());
}

/// Of the message that text can be brought back. Red may move the cursor over a space
/// instead of writing it.
const HINT: &str = "--resume`";

#[test]
fn a_start_after_a_lost_session_says_how_to_get_its_text_back() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("a.txt");
    std::fs::write(&file, "one\n").unwrap();
    let edit = |terminal: &mut Terminal| {
        terminal.keys("iunsaved ");
        terminal.leave_insert_mode();
    };

    let mut quit = Terminal::start(home.path(), folder.path(), &["a.txt"]);
    edit(&mut quit);
    quit.keys(":q!\r");
    assert!(quit.end().success());

    // Something ends this one from outside, so its text is not discarded.
    let mut lost = Terminal::start(home.path(), folder.path(), &["a.txt"]);
    edit(&mut lost);
    kill(Pid::from_raw(lost.red.id() as i32), Signal::SIGTERM).unwrap();
    lost.end();
    assert!(!lost.wrote(HINT), "the user has discarded that text");

    let mut next = Terminal::start(home.path(), folder.path(), &["a.txt"]);
    next.wait_for("the hint", |terminal| terminal.wrote(HINT));
    next.keys(":q\r");
    assert!(next.end().success());

    let mut resumed = Terminal::start(home.path(), folder.path(), &["--resume"]);
    resumed.keys(":wq\r");
    assert!(resumed.end().success());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "unsaved one\n");

    let mut last = Terminal::start(home.path(), folder.path(), &["a.txt"]);
    edit(&mut last);
    last.keys(":q!\r");
    assert!(last.end().success());
    assert!(!last.wrote(HINT), "nothing is left to bring back");
}

/// The owner of a detached session, which would outlive a test that fails.
struct DetachedOwner(Pid);

impl Drop for DetachedOwner {
    fn drop(&mut self) {
        let _ = kill(self.0, Signal::SIGKILL);
    }
}

#[test]
fn stopping_a_session_from_elsewhere_ends_its_terminal_without_an_error() {
    enum End {
        Stop,
        StopWhileFrozen,
        Crash,
    }
    for end in [End::Stop, End::StopWhileFrozen, End::Crash] {
        // Socket paths are limited to about 100 bytes.
        let home = tempfile::tempdir_in("/tmp").unwrap();
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("a.txt"), "one\n").unwrap();
        let mut terminal = Terminal::start(home.path(), folder.path(), &["--detach=work", "a.txt"]);
        let run = home.path().join(".config/red/run");
        let pid = std::fs::read_to_string(run.join("work.pid")).unwrap();
        let owner = DetachedOwner(Pid::from_raw(pid.trim().parse().unwrap()));
        let client = Pid::from_raw(terminal.red.id().try_into().unwrap());

        if matches!(end, End::Stop) {
            terminal.keys("iunsaved ");
            terminal.leave_insert_mode();
        }
        if matches!(end, End::StopWhileFrozen) {
            kill(client, Signal::SIGSTOP).unwrap();
        }
        if matches!(end, End::Crash) {
            kill(owner.0, Signal::SIGKILL).unwrap();
        } else {
            let stop = Command::new(env!("CARGO_BIN_EXE_red"))
                .arg("--stop=work")
                .env("HOME", home.path())
                .env("XDG_CONFIG_HOME", home.path().join(".config"))
                .status()
                .unwrap();
            assert!(stop.success());
        }
        if matches!(end, End::StopWhileFrozen) {
            // The session does not wait until the connection expires after 15 seconds.
            let start = Instant::now();
            terminal.wait_for("the end of the session", |_| {
                !run.join("work.sock").exists()
            });
            assert!(start.elapsed() < Duration::from_secs(10));
            continue;
        }

        let crashed = matches!(end, End::Crash);
        assert_eq!(terminal.end().code(), Some(i32::from(crashed)));
        assert!(!terminal.is_raw(), "raw mode is still on");
        if crashed {
            terminal.wait_for("the lost connection", |terminal| terminal.wrote("Error:"));
        }
        assert_eq!(terminal.wrote("Error:"), crashed);
        if matches!(end, End::Stop) {
            // Nobody has agreed to lose the text.
            let mut next = Terminal::start(home.path(), folder.path(), &["a.txt"]);
            next.wait_for("the hint", |terminal| terminal.wrote(HINT));
            next.keys(":q\r");
            assert!(next.end().success());
        }
    }
}
