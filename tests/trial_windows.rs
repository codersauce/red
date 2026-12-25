//! The trial, never to be merged: keys that are typed while Red starts on Windows.
//!
//! The test is the terminal behind ConPTY, in the way of detty's own `tests/console.rs`.
#![cfg(windows)]

use std::{
    ffi::c_void,
    fs::File,
    io::{Read as _, Write as _},
    os::windows::io::FromRawHandle as _,
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE},
    System::{
        Console::{
            ClosePseudoConsole, CreatePseudoConsole, GetStdHandle, WriteConsoleInputW, COORD,
            HPCON, INPUT_RECORD, KEY_EVENT, SHIFT_PRESSED, STD_INPUT_HANDLE,
        },
        Pipes::CreatePipe,
        Threading::{
            CreateProcessW, InitializeProcThreadAttributeList, TerminateProcess,
            UpdateProcThreadAttribute, WaitForSingleObject, EXTENDED_STARTUPINFO_PRESENT,
            PROCESS_INFORMATION, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, STARTF_USESTDHANDLES,
            STARTUPINFOEXW, STARTUPINFOW,
        },
    },
};

/// The last question that ConPTY passes on.
const LAST_QUESTION: &str = "\x1b[14t";
const ANSWERS: &str = "\x1b[?0u\x1b[6;21;11t\x1b[4;630;1210t";
const NAME: &str = "\x1bP>|WezTerm 2024\x1b\\";
const SAVE: &[&str] = &["\x1b", ":w\r"];

struct Case {
    name: &'static str,
    /// Typed one after the other as soon as the last question is there.
    during: Vec<&'static str>,
    answers: bool,
    /// Typed when the editor is drawn.
    after: Vec<&'static str>,
    /// Native key events that wait in the console before Red starts.
    before: bool,
    expected: &'static str,
}

#[test]
fn keys_typed_while_red_starts() {
    let case = |name, during: &[&'static str], answers, after: &[&'static str], expected| Case {
        name,
        during: during.to_vec(),
        answers,
        after: after.to_vec(),
        before: false,
        expected,
    };
    let keys = &["i", "hello", "\x1b[D", "X", "\x1b", ":w\r"][..];
    let cases = [
        case("keys, answered", keys, true, &[], "hellXoone"),
        case("keys, silent", keys, false, &[], "hellXoone"),
        case(
            "backspace",
            &["iabc", "\x7f", "d", "\x1b", ":w\r"],
            true,
            &[],
            "abdone",
        ),
        case(
            "letters and signs",
            &["i", "\u{e9}\u{1f600}\u{df}"],
            true,
            SAVE,
            "\u{e9}\u{1f600}\u{df}one",
        ),
        case(
            "paste, answered",
            &["i", "\x1b[200~:q!\rB\x1b[201~"],
            true,
            SAVE,
            ":q!\nBone",
        ),
        case(
            "paste, silent",
            &["i", "\x1b[200~:q!\rB\x1b[201~"],
            false,
            SAVE,
            ":q!\nBone",
        ),
        case(
            "paste cut by the start",
            &["i", "\x1b[200~:q!"],
            false,
            &["\rB\x1b[201~", "\x1b", ":w\r"],
            ":q!\nBone",
        ),
        case(
            "nothing, answered",
            &[],
            true,
            &["i", "hello", "\x1b[D", "X", "\x1b", ":w\r"],
            "hellXoone",
        ),
        case(
            "paste after the start",
            &[],
            true,
            &["i", "\x1b[200~:q!\rB\x1b[201~", "\x1b", ":w\r"],
            ":q!\nBone",
        ),
        Case {
            before: true,
            ..case("native keys before", &[], true, &[":w\r"], "aYbcdone")
        },
    ];
    // The released version asks nothing, so only keys after its start are of interest.
    let mut cases: Vec<Case> = if std::env::var_os("RED_TRIAL_PROGRAM").is_some() {
        cases
            .into_iter()
            .filter(|case| case.during.is_empty() && !case.before)
            .collect()
    } else {
        cases.into()
    };
    if let Ok(only) = std::env::var("RED_TRIAL_CASE") {
        cases.retain(|case| case.name == only);
    }
    let folder = std::env::var_os("RED_TRIAL_OUT").map_or_else(std::env::temp_dir, PathBuf::from);
    std::fs::create_dir_all(&folder).unwrap();
    let results: Vec<_> = cases.iter().map(|case| run_case(case, &folder)).collect();
    for (case, right) in cases.iter().zip(&results) {
        println!("{} {}", if *right { "ok   " } else { "WRONG" }, case.name);
    }
    assert!(results.iter().all(|right| *right));
}

fn run_case(case: &Case, folder: &Path) -> bool {
    let home = tempfile::tempdir().unwrap();
    let config = home.path().join("red");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("config.toml"), "").unwrap();
    std::fs::write(
        config.join("preferences.json"),
        r#"{"last_seen_version":"0.17.0","welcome_completed":true}"#,
    )
    .unwrap();
    let file = home.path().join("a.txt");
    std::fs::write(&file, "one\n").unwrap();
    let report = folder.join(format!("{}.txt", case.name.replace([' ', ','], "-")));

    let red = std::env::var("RED_TRIAL_PROGRAM").unwrap_or(env!("CARGO_BIN_EXE_red").into());
    let old = std::env::var_os("RED_TRIAL_PROGRAM").is_some();
    let program = if case.before {
        let test = std::env::current_exe().unwrap();
        format!(
            "\"{}\" --exact typed_ahead --ignored --nocapture",
            test.display()
        )
    } else {
        format!("\"{red}\" \"{}\"", file.display())
    };
    let set = |name: &str, value: &Path| format!("set {name}={}&& ", value.display());
    let command = [
        set("XDG_CONFIG_HOME", home.path()),
        set("XDG_DATA_HOME", home.path()),
        set("XDG_STATE_HOME", home.path()),
        set("XDG_CACHE_HOME", home.path()),
        set("RED_TRIAL_REPORT", &report),
        set("RED_TRIAL_FILE", &file),
    ]
    .concat();
    let command = format!("cmd /D /S /C \"{command}{program}\"");

    let mut terminal = Terminal::start(&command);
    let start = Instant::now();
    let asked = !old && terminal.wait_for(LAST_QUESTION);
    let asked_at = start.elapsed();
    if case.answers {
        terminal.write(NAME);
    }
    for keys in &case.during {
        terminal.write(keys);
        thread::sleep(Duration::from_millis(40));
    }
    if case.answers {
        terminal.write(ANSWERS);
    }
    let drawn = terminal.wait_for_any(&["NORMAL", "INSERT"]);
    let drawn_at = start.elapsed();
    thread::sleep(Duration::from_millis(500));
    for keys in &case.after {
        terminal.write(keys);
        thread::sleep(Duration::from_millis(300));
    }
    let wait = Instant::now();
    let saved = || std::fs::read_to_string(&file).unwrap_or_default();
    while saved() == "one\n" && wait.elapsed() < Duration::from_secs(4) {
        thread::sleep(Duration::from_millis(50));
    }
    let text = saved();
    let right = text.replace("\r\n", "\n") == format!("{}\n", case.expected);
    println!(
        "\n=== {}: {}\n    questions seen {asked} after {asked_at:?}, drawn {drawn} after {drawn_at:?}, ended {:?}\n    saved {text:?}, expected {:?}",
        case.name,
        if right { "ok" } else { "WRONG" },
        terminal.ended(),
        case.expected,
    );
    if let Ok(told) = std::fs::read_to_string(&report) {
        let until = told.find("\n{").unwrap_or(told.len());
        println!("{}", &told[..until]);
    }
    if !right {
        let seen = terminal.seen.lock().unwrap();
        let screen = String::from_utf8_lossy(&seen);
        let tail: String = screen
            .chars()
            .rev()
            .take(900)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        println!("    screen {}", tail.escape_debug());
    }
    right
}

/// Runs inside of ConPTY. Puts native key events in front of Red's start.
#[test]
#[ignore = "only runs inside of ConPTY, started by another test"]
fn typed_ahead() {
    const VK_BACK: u16 = 0x08;
    const VK_ESCAPE: u16 = 0x1b;
    const VK_LEFT: u16 = 0x25;
    const VK_RIGHT: u16 = 0x27;
    // i a b Left X Backspace Y Right c d Esc: "aYbcd".
    let mut records = Vec::new();
    let mut press = |key: u16, character: char, state: u32| {
        for down in [1, 0] {
            let mut record = INPUT_RECORD {
                EventType: KEY_EVENT as u16,
                ..Default::default()
            };
            // SAFETY: the type says that this is a key.
            unsafe {
                record.Event.KeyEvent.bKeyDown = down;
                record.Event.KeyEvent.wRepeatCount = 1;
                record.Event.KeyEvent.wVirtualKeyCode = key;
                record.Event.KeyEvent.uChar.UnicodeChar = character as u16;
                record.Event.KeyEvent.dwControlKeyState = state;
            }
            records.push(record);
        }
    };
    for letter in ['i', 'a', 'b'] {
        press(letter.to_ascii_uppercase() as u16, letter, 0);
    }
    press(VK_LEFT, '\0', 0);
    press(u16::from(b'X'), 'X', SHIFT_PRESSED);
    press(VK_BACK, '\u{8}', 0);
    press(u16::from(b'Y'), 'Y', SHIFT_PRESSED);
    press(VK_RIGHT, '\0', 0);
    press(u16::from(b'C'), 'c', 0);
    press(u16::from(b'D'), 'd', 0);
    press(VK_ESCAPE, '\u{1b}', 0);
    // SAFETY: the pointer and length describe `records`.
    unsafe {
        let mut written = 0;
        let input = GetStdHandle(STD_INPUT_HANDLE);
        let result = WriteConsoleInputW(
            input,
            records.as_ptr(),
            records.len() as u32,
            &raw mut written,
        );
        assert_ne!(result, 0, "{}", std::io::Error::last_os_error());
    }
    let file = std::env::var_os("RED_TRIAL_FILE").unwrap();
    let status = std::process::Command::new(env!("CARGO_BIN_EXE_red"))
        .arg(file)
        .status();
    assert!(status.unwrap().success());
}

/// What crossterm reads when somebody pastes after the start.
#[test]
fn events_of_a_paste() {
    let report = std::env::temp_dir().join("red-trial-events.txt");
    let test = std::env::current_exe().unwrap();
    let command = format!(
        "cmd /D /S /C \"set RED_TRIAL_FILE={}&& \"{}\" --exact print_events --ignored --nocapture\"",
        report.display(),
        test.display()
    );
    let mut terminal = Terminal::start(&command);
    assert!(terminal.wait_for("READY"));
    for keys in ["a", "\x1b[200~x\ry\x1b[201~", "\x1b[D", "\x1b"] {
        terminal.write(keys);
        thread::sleep(Duration::from_millis(200));
    }
    thread::sleep(Duration::from_secs(3));
    println!("{}", std::fs::read_to_string(&report).unwrap());
    let seen = terminal.seen.lock().unwrap();
    println!(
        "the terminal saw ?2004h: {}",
        String::from_utf8_lossy(&seen).contains("?2004h")
    );
}

#[test]
#[ignore = "only runs inside of ConPTY, started by another test"]
fn print_events() {
    use crossterm::{event, execute, terminal};
    terminal::enable_raw_mode().unwrap();
    execute!(std::io::stdout(), event::EnableBracketedPaste).unwrap();
    println!("READY");
    let mut told = String::new();
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(2) {
        if event::poll(Duration::from_millis(100)).unwrap() {
            told.push_str(&format!("{:?}\n", event::read().unwrap()));
        }
    }
    std::fs::write(std::env::var_os("RED_TRIAL_FILE").unwrap(), told).unwrap();
}

struct Terminal {
    console: HPCON,
    process: PROCESS_INFORMATION,
    keyboard: File,
    seen: Arc<Mutex<Vec<u8>>>,
}

fn pipe() -> (HANDLE, HANDLE) {
    let (mut read, mut write) = (null_mut(), null_mut());
    // SAFETY: both handles are written on success.
    let result = unsafe { CreatePipe(&raw mut read, &raw mut write, null(), 0) };
    assert_ne!(result, 0, "a pipe");
    (read, write)
}

impl Terminal {
    fn start(command: &str) -> Self {
        let ((console_input, keyboard), (screen, console_output)) = (pipe(), pipe());
        let mut console: HPCON = 0;
        // SAFETY: the handles are open, and the console makes its own copies.
        let (mut screen, keyboard) = unsafe {
            let size = COORD { X: 110, Y: 30 };
            let result =
                CreatePseudoConsole(size, console_input, console_output, 0, &raw mut console);
            assert_eq!(result, 0, "a pseudoconsole");
            CloseHandle(console_input);
            CloseHandle(console_output);
            (
                File::from_raw_handle(screen),
                File::from_raw_handle(keyboard),
            )
        };
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = seen.clone();
        thread::spawn(move || {
            let mut part = [0; 4096];
            while let Ok(length @ 1..) = screen.read(&mut part) {
                sink.lock().unwrap().extend_from_slice(&part[..length]);
            }
        });
        Self {
            console,
            process: run(console, command),
            keyboard,
            seen,
        }
    }

    fn write(&mut self, keys: &str) {
        // The program can have ended, which the result shows.
        let _ = self.keyboard.write_all(keys.as_bytes());
    }

    fn wait_for(&self, text: &str) -> bool {
        self.wait_for_any(&[text])
    }

    fn wait_for_any(&self, texts: &[&str]) -> bool {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(12) {
            let seen = self.seen.lock().unwrap();
            if texts
                .iter()
                .any(|text| seen.windows(text.len()).any(|part| part == text.as_bytes()))
            {
                return true;
            }
            drop(seen);
            thread::sleep(Duration::from_millis(5));
        }
        false
    }

    fn ended(&self) -> bool {
        // SAFETY: the handle is open until this is dropped.
        unsafe { WaitForSingleObject(self.process.hProcess, 0) == 0 }
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        // SAFETY: each is closed once. Closing the console ends what still runs in it.
        unsafe {
            ClosePseudoConsole(self.console);
            if WaitForSingleObject(self.process.hProcess, 5_000) != 0 {
                TerminateProcess(self.process.hProcess, 1);
            }
            CloseHandle(self.process.hThread);
            CloseHandle(self.process.hProcess);
        }
    }
}

fn run(console: HPCON, command: &str) -> PROCESS_INFORMATION {
    let mut command: Vec<u16> = command.encode_utf16().chain([0]).collect();
    let mut process = PROCESS_INFORMATION::default();
    let mut size = 0;
    // SAFETY: the list has the size that the first call gives, and it, the command and
    // both structures outlive the calls.
    unsafe {
        InitializeProcThreadAttributeList(null_mut(), 1, 0, &raw mut size);
        let mut list = vec![0usize; size.div_ceil(size_of::<usize>())];
        let list: *mut c_void = list.as_mut_ptr().cast();
        assert_ne!(
            InitializeProcThreadAttributeList(list, 1, 0, &raw mut size),
            0
        );
        let updated = UpdateProcThreadAttribute(
            list,
            0,
            PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
            console as *const c_void,
            size_of::<HPCON>(),
            null_mut(),
            null(),
        );
        assert_ne!(updated, 0, "the attribute");
        let startup = STARTUPINFOEXW {
            StartupInfo: STARTUPINFOW {
                cb: size_of::<STARTUPINFOEXW>() as u32,
                dwFlags: STARTF_USESTDHANDLES,
                ..Default::default()
            },
            lpAttributeList: list,
        };
        let created = CreateProcessW(
            null(),
            command.as_mut_ptr(),
            null(),
            null(),
            0,
            EXTENDED_STARTUPINFO_PRESENT,
            null(),
            null(),
            &raw const startup.StartupInfo,
            &raw mut process,
        );
        assert_ne!(created, 0, "{}", std::io::Error::last_os_error());
    }
    process
}
