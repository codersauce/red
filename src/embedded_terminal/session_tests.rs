use crossterm::event::{KeyCode, KeyEventKind};

use super::*;

fn spawn(command: &str, cols: u16, rows: u16) -> TerminalSession {
    TerminalSession::spawn(SpawnOptions {
        shell: "/bin/sh".into(),
        command: Some(command.into()),
        cwd: std::env::temp_dir(),
        for_agent: false,
        screen: ScreenOptions {
            cols,
            rows,
            scrollback_lines: 2_000,
            colors: TerminalColors::default(),
        },
    })
    .unwrap()
}

fn screen(session: &mut TerminalSession) -> Vec<String> {
    let mut rows = vec![String::new(); usize::from(session.size.1)];
    session.draw(|x, y, text, _| {
        let row = &mut rows[y];
        let width = crate::unicode_utils::display_width(row);
        row.push_str(&" ".repeat(x.saturating_sub(width)));
        row.push_str(text);
    });
    rows.iter().map(|row| row.trim_end().to_string()).collect()
}

fn wait(session: &mut TerminalSession, mut done: impl FnMut(&mut TerminalSession) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        session.pump();
        if done(session) {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("timed out; screen: {:#?}", screen(session));
}

fn wait_exit(session: &mut TerminalSession) -> ExitStatus {
    let mut status = None;
    wait(session, |session| {
        status = status.or(session.exited.map(|(status, _)| status));
        session.exit_reported
    });
    status.unwrap()
}

/// Keeps what would be written to the program.
fn intercept_input(session: &mut TerminalSession) -> super::super::input::Writer {
    let (to, written) = Input::new();
    match &mut session.process.as_mut().unwrap().host {
        Host::Pty { input, .. } => *input = to,
        Host::Remote(_) => unreachable!("tests spawn their own programs"),
    }
    written
}

/// Bytes the program receives for `key`, read back through a raw PTY.
fn encoded(setup: &str, key: KeyEvent) -> Vec<u8> {
    let mut session = spawn("sleep 5", 20, 4);
    session.engine.get_mut().terminal.vt_write(setup.as_bytes());
    let received = intercept_input(&mut session);
    session.send_key(&key);
    received.take()
}

fn press(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
    KeyEvent::new(code, modifiers)
}

#[test]
fn legacy_keys_match_what_terminals_send() {
    const CTRL: KeyModifiers = KeyModifiers::CONTROL;
    const ALT: KeyModifiers = KeyModifiers::ALT;
    const SHIFT: KeyModifiers = KeyModifiers::SHIFT;
    const NONE: KeyModifiers = KeyModifiers::NONE;
    let cases: &[(KeyCode, KeyModifiers, &[u8])] = &[
        (KeyCode::Char('a'), NONE, b"a"),
        (KeyCode::Char('A'), SHIFT, b"A"),
        (KeyCode::Char('A'), NONE, b"A"),
        (KeyCode::Char('?'), SHIFT, b"?"),
        (KeyCode::Char('é'), NONE, "é".as_bytes()),
        (KeyCode::Char('日'), NONE, "日".as_bytes()),
        (KeyCode::Char(' '), NONE, b" "),
        (KeyCode::Char('w'), CTRL, b"\x17"),
        (KeyCode::Char('c'), CTRL, b"\x03"),
        (KeyCode::Char('['), CTRL, b"\x1b"),
        (KeyCode::Char(']'), CTRL, b"\x1d"),
        (KeyCode::Char('i'), CTRL, b"\t"),
        (KeyCode::Char('m'), CTRL, b"\r"),
        (KeyCode::Char('h'), CTRL, b"\x08"),
        (KeyCode::Char('j'), CTRL, b"\n"),
        (KeyCode::Char('\\'), CTRL, b"\x1c"),
        (KeyCode::Char('_'), CTRL | SHIFT, b"\x1f"),
        (KeyCode::Char('/'), CTRL, b"\x1f"),
        (KeyCode::Char(' '), CTRL, b"\0"),
        (KeyCode::Char('b'), ALT, b"\x1bb"),
        (KeyCode::Char('.'), ALT, b"\x1b."),
        (KeyCode::Enter, NONE, b"\r"),
        (KeyCode::Tab, NONE, b"\t"),
        (KeyCode::BackTab, SHIFT, b"\x1b[Z"),
        (KeyCode::Esc, NONE, b"\x1b"),
        (KeyCode::Backspace, NONE, b"\x7f"),
        (KeyCode::Backspace, ALT, b"\x1b\x7f"),
        (KeyCode::Up, NONE, b"\x1b[A"),
        (KeyCode::Right, CTRL, b"\x1b[1;5C"),
        (KeyCode::Delete, NONE, b"\x1b[3~"),
        (KeyCode::F(1), NONE, b"\x1bOP"),
        (KeyCode::F(5), NONE, b"\x1b[15~"),
    ];
    let wrong: Vec<_> = cases
        .iter()
        .map(|(code, modifiers, expected)| {
            let bytes = encoded("", press(*code, *modifiers));
            (code, modifiers, bytes, *expected)
        })
        .filter(|(_, _, bytes, expected)| bytes != expected)
        .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn key_encoding_follows_the_modes_a_program_sets() {
    let up = press(KeyCode::Up, KeyModifiers::NONE);
    assert_eq!(encoded("\x1b[?1h", up), b"\x1bOA");
    let kitty = press(KeyCode::Char('w'), KeyModifiers::CONTROL);
    assert_eq!(encoded("\x1b[>1u", kitty), b"\x1b[119;5u");
    let escape = press(KeyCode::Esc, KeyModifiers::NONE);
    assert_eq!(encoded("\x1b[>1u", escape), b"\x1b[27u");
    let mut release = press(KeyCode::Char('a'), KeyModifiers::NONE);
    release.kind = KeyEventKind::Release;
    assert_eq!(encoded("", release), b"");
}

#[test]
fn a_command_runs_in_a_terminal_and_reports_its_exit() {
    let mut session = spawn("test -t 0 && stty size; exit 3", 33, 7);
    assert_eq!(wait_exit(&mut session), ExitStatus { code: 3 });
    assert_eq!(screen(&mut session)[0], "7 33");
    assert!(!session.is_busy());
}

#[test]
fn queries_are_answered_so_programs_do_not_wait() {
    // Raw mode, ask for the cursor position, then print the reply without its ESC.
    let mut session = spawn(
        "stty raw -echo; printf '\\033[6n'; r=$(dd bs=1 count=6 2>/dev/null); \
         stty sane; printf '%s' \"$r\" | tr -d '\\033'",
        40,
        5,
    );
    wait(&mut session, |session| {
        screen(session).iter().any(|row| row.contains("[1;1R"))
    });
}

#[test]
fn drawing_keeps_columns_and_styles() {
    let mut session = spawn("sleep 5", 20, 3);
    session
        .engine
        .get_mut()
        .terminal
        .vt_write("a\x1b[31mb日c\x1b[0md\x1b[7m \x1b[0m".as_bytes());
    let mut painted = Vec::new();
    let cursor = session.draw(|x, y, text, style| {
        if y == 0 && !text.trim().is_empty() || style.bg.is_some() {
            painted.push((x, text.trim_end().to_string(), style.clone()));
        }
    });
    let columns: Vec<_> = painted.iter().map(|(x, t, _)| (*x, t.as_str())).collect();
    assert_eq!(
        columns,
        [(0, "a"), (1, "b"), (2, "日"), (4, "c"), (5, "d"), (6, "")]
    );
    assert!(painted[0].2.fg.is_none() && painted[1].2.fg.is_some());
    assert_eq!(painted[1].2, painted[3].2);
    assert_eq!(cursor.map(|at| (at.x, at.y)), Some((7, 0)));
}

#[test]
fn transcript_joins_wrapped_lines_and_finds_the_cursor() {
    let mut session = spawn("sleep 5", 10, 4);
    for line in 0..20 {
        session
            .engine
            .get_mut()
            .terminal
            .vt_write(format!("line {line} is longer than ten\r\n").as_bytes());
    }
    session
        .engine
        .get_mut()
        .terminal
        .vt_write(b"\x1b[32mprompt\x1b[0m$ ab");
    let transcript = session.transcript().unwrap();
    let lines: Vec<_> = transcript.text.lines().collect();
    assert_eq!(lines.len(), 21);
    assert_eq!(lines[19], "line 19 is longer than ten");
    assert_eq!(lines[20], "prompt$ ab");
    assert_eq!(transcript.cursor.0, 20);
    assert_eq!(&transcript.text[transcript.spans[0].0.clone()], "prompt");
    // Three rows of line 19 and the prompt's first row fill the four-row screen.
    assert_eq!(transcript.top, (19, 0));

    session.engine.get_mut().terminal.vt_write(b"\r\n\n\n");
    let blank = session.transcript().unwrap();
    assert_eq!(blank.cursor, (23, 0));
    assert!(blank.text.matches('\n').count() >= 23);
}

#[test]
fn typing_returns_a_scrolled_view_to_the_prompt() {
    let mut session = spawn("seq 1 100; cat", 20, 5);
    wait(&mut session, |session| {
        screen(session).iter().any(|row| row == "100")
    });
    session.wheel(-40);
    assert!(!screen(&mut session).iter().any(|row| row == "100"));
    session.send_key(&press(KeyCode::Char('x'), KeyModifiers::NONE));
    assert!(screen(&mut session).iter().any(|row| row == "100"));
}

#[test]
fn paste_is_bracketed_only_on_request() {
    let mut session = spawn("sleep 5", 20, 4);
    let received = intercept_input(&mut session);
    session.paste("a\nb");
    assert_eq!(received.take(), b"a\rb");
    session.engine.get_mut().terminal.vt_write(b"\x1b[?2004h");
    session.paste("a\nb\x1b[201~c");
    let bytes = received.take();
    assert!(bytes.starts_with(b"\x1b[200~a\nb") && bytes.ends_with(b"\x1b[201~"));
    // Pasted text cannot close the bracket early.
    let text = String::from_utf8(bytes).unwrap();
    assert_eq!(text.matches("\x1b[201~").count(), 1);
}

#[test]
fn mouse_goes_to_the_program_only_when_tracked() {
    let mut session = spawn("sleep 5", 20, 4);
    let received = intercept_input(&mut session);
    let left = MouseInput::Press(MouseButton::Left);
    assert!(!session.mouse(left, KeyModifiers::NONE, 2, 1));
    session
        .engine
        .get_mut()
        .terminal
        .vt_write(b"\x1b[?1000h\x1b[?1006h");
    assert!(session.mouse(left, KeyModifiers::NONE, 2, 1));
    assert_eq!(received.take(), b"\x1b[<0;3;2M");
    assert!(session.mouse(MouseInput::WheelUp, KeyModifiers::NONE, 0, 0));
    assert_eq!(received.take(), b"\x1b[<64;1;1M");
}

#[test]
fn a_stalled_synchronized_frame_is_released() {
    let mut session = spawn("sleep 5", 20, 4);
    session.pump();
    session
        .engine
        .get_mut()
        .terminal
        .vt_write(b"\x1b[?2026hpartial");
    session.dirty = true;
    session.apply_events(&mut Pumped::default());
    assert!(!session.pump().changed);
    std::thread::sleep(MAX_RENDER_HOLD);
    assert!(session.pump().changed);
}

#[test]
fn an_idle_shell_is_not_busy_and_dropping_it_ends_the_child() {
    let mut session = TerminalSession::spawn(SpawnOptions {
        shell: "/bin/sh".into(),
        command: None,
        cwd: std::env::temp_dir(),
        for_agent: false,
        screen: ScreenOptions {
            cols: 40,
            rows: 5,
            scrollback_lines: 100,
            colors: TerminalColors::default(),
        },
    })
    .unwrap();
    wait(&mut session, |session| {
        !session.is_busy() && screen(session).iter().any(|row| !row.is_empty())
    });
    for c in "sleep 60".chars() {
        session.send_key(&press(KeyCode::Char(c), KeyModifiers::NONE));
    }
    session.send_key(&press(KeyCode::Enter, KeyModifiers::NONE));
    wait(&mut session, |session| session.is_busy());

    let Host::Pty { master, .. } = &session.process.as_ref().unwrap().host else {
        unreachable!("tests spawn their own programs");
    };
    let group = master.process_group_leader().unwrap();
    drop(session);
    let deadline = Instant::now() + Duration::from_secs(5);
    // SAFETY: signal 0 only checks that the group still exists.
    while unsafe { libc::killpg(group, 0) } == 0 {
        assert!(Instant::now() < deadline, "sleep outlived its terminal");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn output_only(cols: u16, rows: u16) -> TerminalSession {
    TerminalSession::screen(&ScreenOptions {
        cols,
        rows,
        scrollback_lines: 2_000,
        colors: TerminalColors::default(),
    })
    .unwrap()
}

#[test]
fn a_screen_without_a_program_draws_piped_output_and_reports_its_end_once() {
    let mut session = output_only(20, 4);
    session.feed("one\n\u{1b}[31mtw");
    session.feed("o\u{1b}[0m\nthree");
    assert_eq!(screen(&mut session)[..3], ["one", "two", "three"]);
    assert!(session.is_read_only() && !session.is_busy());
    assert!(session.pump().exited.is_none());

    session.finish(ExitStatus { code: 3 });
    session.finish(ExitStatus { code: 0 });
    assert_eq!(session.pump().exited, Some(ExitStatus { code: 3 }));
    assert!(session.pump().exited.is_none());
}

#[test]
fn a_screen_without_a_program_ignores_input_and_clipboard_requests() {
    let mut session = output_only(20, 4);
    // Asks for the mouse, the cursor position and the clipboard.
    session.feed("\u{1b}[?1000h\u{1b}[6n\u{1b}]52;c;aGk=\u{7}ok");
    session.paste("typed");
    session.send_key(&KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
    assert!(!session.mouse(MouseInput::WheelUp, KeyModifiers::NONE, 1, 1));
    assert!(session.pump().clipboard.is_none());
    assert_eq!(screen(&mut session)[0], "ok");
}

#[test]
fn progress_reports_are_kept_until_the_program_removes_them() {
    let mut session = output_only(20, 4);
    assert_eq!(session.progress(), None);
    session.feed("\u{1b}]9;4;1;42\u{7}");
    assert_eq!(session.progress(), Some(42));
    session.feed("\u{1b}]9;4;0\u{7}");
    assert_eq!(session.progress(), None);
}

#[test]
fn lines_are_found_by_screen_row_across_wraps_and_history() {
    let mut session = output_only(10, 4);
    session.feed("0123456789wrapped\nerror: a\nx\ny\nz\nerror: b\nend");
    let rows = session
        .rows_where(|line| line.starts_with("error:"))
        .unwrap();
    // The first line takes two rows.
    assert_eq!(rows, [2, 6]);
    assert_eq!(session.position().cursor, (7, 3));
    assert_eq!(session.position().top, 4);
    session.scroll_to_row(rows[0]);
    assert_eq!(session.position().top, 2);
    assert_eq!(screen(&mut session)[0], "error: a");
}

#[test]
fn a_program_that_runs_elsewhere_is_read_only_until_the_user_takes_over() {
    let (remote, program, mut requests) = RemoteProcess::channel();
    let mut session = output_only(20, 4);
    session.attach(remote);
    // It asks where the cursor is, and for the mouse.
    let output = b"name? \x1b[6n\x1b[?1000h".to_vec();
    program.output.try_send(output).unwrap();
    assert!(session.pump().changed);
    assert!(session.is_busy());
    assert_eq!(session.prompt().as_deref(), Some("name? "));
    assert_eq!(
        requests.try_recv(),
        Ok(ProcessControl::Input(b"\x1b[1;7R".to_vec()))
    );

    let key = KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE);
    session.send_key(&key);
    session.paste("typed");
    assert!(!session.mouse(MouseInput::WheelUp, KeyModifiers::NONE, 1, 1));
    assert!(requests.try_recv().is_err());

    session.take_control().unwrap();
    session.send_key(&key);
    assert_eq!(
        requests.try_recv(),
        Ok(ProcessControl::Input(b"x".to_vec()))
    );
    session.resize(30, 5);
    assert_eq!(
        requests.try_recv(),
        Ok(ProcessControl::Resize { cols: 30, rows: 5 })
    );
}

#[test]
fn a_program_that_runs_elsewhere_reports_its_exit_after_its_output() {
    let (remote, program, mut requests) = RemoteProcess::channel();
    let mut session = output_only(20, 4);
    session.attach(remote);
    session.stop();
    assert_eq!(requests.try_recv(), Ok(ProcessControl::Stop));
    program.output.try_send(b"bye".to_vec()).unwrap();
    program.exit.send(ExitStatus { code: 7 }).unwrap();
    drop(program);
    assert_eq!(session.pump().exited, Some(ExitStatus { code: 7 }));
    assert_eq!(screen(&mut session)[0], "bye");
    // It is gone, so there is nothing left to stop.
    drop(session);
    assert!(requests.try_recv().is_err());

    // Dropping a running one ends it, and losing the other side ends the session.
    let (remote, program, mut requests) = RemoteProcess::channel();
    let mut session = output_only(20, 4);
    session.attach(remote);
    drop(program);
    assert!(session.pump().exited.is_some());
    let (remote, _program, mut other) = RemoteProcess::channel();
    let mut session = output_only(20, 4);
    session.attach(remote);
    drop(session);
    assert_eq!(other.try_recv(), Ok(ProcessControl::Stop));
    assert!(requests.try_recv().is_err());
}

#[test]
fn control_cannot_be_taken_of_what_does_not_run() {
    assert!(output_only(20, 4).take_control().is_err());
    let (remote, program, _requests) = RemoteProcess::channel();
    let mut session = output_only(20, 4);
    session.attach(remote);
    session.take_control().unwrap();
    assert!(!session.is_read_only());
    session.return_control();
    assert!(session.is_read_only());
    program.exit.send(ExitStatus { code: 0 }).unwrap();
    session.pump();
    assert!(session.take_control().is_err());
}

/// Runs `command` to its end on a screen that others used before.
fn run_next(session: &mut TerminalSession, command: &str) -> String {
    session.begin().unwrap();
    session
        .run(&SpawnOptions {
            shell: "/bin/sh".into(),
            command: Some(command.into()),
            cwd: std::env::temp_dir(),
            for_agent: true,
            screen: ScreenOptions {
                cols: 1,
                rows: 1,
                scrollback_lines: 0,
                colors: TerminalColors::default(),
            },
        })
        .unwrap();
    wait_exit(session);
    let output = session.output().unwrap().trim_end().to_string();
    session.close_chapter("-- end --").unwrap();
    output
}

#[test]
fn commands_share_a_screen_and_each_has_an_output_of_its_own() {
    let mut session = output_only(30, 6);
    assert_eq!(run_next(&mut session, "echo one; pwd >/dev/null"), "one");
    assert_eq!(screen(&mut session)[..3], ["one", "-- end --", ""]);
    assert_eq!(run_next(&mut session, "echo two; exit 3"), "two");
    // It starts on a clean page, and the last one is in the history.
    assert_eq!(screen(&mut session)[..3], ["two", "-- end --", ""]);
    let all = session.transcript().unwrap().text;
    assert_eq!(all.trim_end(), "one\n-- end --\ntwo\n-- end --");

    // Long output, a clear, and a taller or narrower window keep them apart.
    let long = run_next(&mut session, "seq 1 50");
    assert!(
        long.starts_with("1\n2\n") && long.ends_with("49\n50"),
        "{long}"
    );
    let cleared = run_next(&mut session, "echo gone; printf '\\033[H\\033[2Jnew\\n'");
    assert_eq!(cleared, "new");
    session.begin().unwrap();
    session.feed("a line that wraps when it is narrow\n");
    for (cols, rows) in [(12, 20), (60, 3), (30, 12)] {
        session.resize(cols, rows);
        let text = session.output().unwrap();
        assert_eq!(text.trim_end(), "a line that wraps when it is narrow");
    }
    session.feed("\x1b[H\x1b[2J\x1b[3Jfresh");
    assert_eq!(session.output().unwrap(), "fresh");
}

#[test]
fn a_command_cleans_up_after_one_that_crashed() {
    for mess in [
        // A full-screen program, with everything it turns on.
        "\\033[?1049h\\033[?25l\\033[?1000h\\033[?1006h\\033[?2004h\\033[?1004h\\033[>1u\\033[31;44mTUI",
        "\\033[2;4r\\033[?6h\\033[4h\\033[?5h\\033[?7l\\033(0qqq",
        // The cursor is above text, and an escape sequence or a title is unfinished.
        "a\\nb\\nc\\033[H\\033]0;half a title",
        "\\033[38;5",
        "\\033P half a string",
        "\\033[?2026h\\033[5mblink",
    ] {
        let mut session = output_only(30, 6);
        run_next(&mut session, &format!("printf '{mess}'; kill -9 $$"));
        assert_eq!(run_next(&mut session, "echo clean"), "clean", "{mess}");
        assert_eq!(screen(&mut session)[..2], ["clean", "-- end --"], "{mess}");
        let terminal = &session.engine.get().terminal;
        assert!(terminal.is_cursor_visible().unwrap(), "{mess}");
        assert!(!terminal.is_mouse_tracking().unwrap(), "{mess}");
        assert!(terminal.kitty_keyboard_flags().unwrap().is_empty(), "{mess}");
        for mode in [
            Mode::BRACKETED_PASTE,
            Mode::FOCUS_EVENT,
            Mode::SYNC_OUTPUT,
            Mode::REVERSE_COLORS,
        ] {
            assert!(!session.mode(mode), "{mess}");
        }
        assert!(!session.is_full_screen(), "{mess}");
        session.draw(|_, y, text, style| {
            if y == 0 && text.contains("clean") {
                assert_eq!((style.fg, style.bg), (None, None), "{mess}");
            }
        });
        assert!(session.title().is_empty());
    }
}

#[test]
fn a_screen_can_pass_from_one_program_elsewhere_to_the_next() {
    let mut session = output_only(30, 6);
    for word in ["first", "second"] {
        let (remote, program, _requests) = RemoteProcess::channel();
        session.begin().unwrap();
        session.attach(remote);
        assert!(session.is_busy());
        program.output.try_send(word.into()).unwrap();
        program.exit.send(ExitStatus { code: 0 }).unwrap();
        drop(program);
        assert_eq!(session.pump().exited, Some(ExitStatus { code: 0 }));
        assert_eq!(session.output().unwrap(), word);
        assert!(!session.is_busy());
    }
}

#[test]
fn a_shell_says_when_a_command_ends_even_in_pieces() {
    let mut marks = ShellMarks::default();
    marks.read(b"\x1b[0m$ ", true);
    assert!(!marks.trusted);
    marks.read(b"\x1b]133;A\x07$ ", true);
    assert!(marks.trusted);
    marks.entered = true;
    marks.read(b"\x1b]133;C\x07out", false);
    assert!(marks.running);
    marks.read(b"\x1b]133;D;7\x07\x1b]133;A\x07$ ", true);
    assert_eq!((marks.ended, marks.last_code), (1, Some(7)));
    assert!(!marks.running);
    for piece in [
        &b"x\x1b[0m\x1b]13"[..],
        b"3;D;1",
        b"30;aid=4\x1b",
        b"\\more",
    ] {
        marks.read(piece, true);
    }
    assert_eq!((marks.ended, marks.last_code), (2, Some(130)));
    marks.read(b"\x1b]133;D\x1b\\", true);
    assert_eq!((marks.ended, marks.last_code), (3, None));
    marks.read(&[&b"\x1b]133;D"[..], &[b'x'; 100]].concat(), true);
    marks.read(b"plain", true);
    assert_eq!(marks.ended, 3);
    assert!(marks.rest.is_empty());
}

#[test]
fn marks_count_only_from_a_shell_that_wrote_them_first() {
    // A program printed them, in a shell that has none.
    let mut marks = ShellMarks {
        entered: true,
        ..Default::default()
    };
    marks.read(b"\x1b]133;A\x07\x1b]133;C\x07\x1b]133;D;0\x07", true);
    assert!(!marks.trusted && !marks.running);
    assert_eq!(marks.ended, 0);

    let mut marks = ShellMarks {
        trusted: true,
        entered: true,
        ..Default::default()
    };
    // `sleep 1; read x`: the prompt of `read` is not the end, nor is what a program prints.
    marks.read(b"\x1b]133;C\x07\x1b]133;D;0\x07\x1b]133;A\x07", false);
    assert!(marks.running && marks.ended == 0);
    marks.unsure = None;
    marks.read(b"\x1b]133;A\x07x: ", true);
    assert!(marks.running && marks.ended == 0);
    marks.read(b"\x1b]133;D;1\x07", true);
    assert_eq!((marks.ended, marks.last_code), (1, Some(1)));

    // The shell's own end, while a program that builds its prompt is in front.
    marks.read(b"\x1b]133;C\x07", true);
    marks.read(b"\x1b]133;D;2\x07", false);
    assert_eq!(marks.ended, 1);
    marks.read(b"\x1b]133;A\x07", true);
    assert_eq!((marks.ended, marks.last_code), (2, Some(2)));
    assert!(!marks.running);
}

/// Every shell on this computer takes a command as written and runs only that.
#[test]
fn a_command_typed_for_the_user_runs_in_their_shell() {
    let folder = std::fs::canonicalize(std::env::temp_dir()).unwrap();
    // Away from the user's own configuration and history.
    let home = tempfile::tempdir().unwrap();
    let run = home.path().join("run");
    for shell in ["sh", "bash", "zsh", "fish"] {
        let places = ["/bin", "/usr/bin", "/opt/homebrew/bin", "/usr/local/bin"];
        let found = places.map(|place| std::path::Path::new(place).join(shell));
        let Some(program) = found.iter().find(|program| program.exists()) else {
            continue;
        };
        std::fs::write(home.path().join(".zshrc"), "").unwrap();
        let script = format!(
            "#!/bin/sh\nexport HOME='{0}' ZDOTDIR='{0}'\nunset XDG_CONFIG_HOME XDG_DATA_HOME HISTFILE\nexec '{1}'\n",
            home.path().display(),
            program.display()
        );
        std::fs::write(&run, script).unwrap();
        std::fs::set_permissions(&run, std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .unwrap();
        let mut session = TerminalSession::spawn(SpawnOptions {
            shell: run.to_string_lossy().into_owned(),
            command: None,
            cwd: folder.clone(),
            for_agent: false,
            screen: ScreenOptions {
                cols: 60,
                rows: 12,
                scrollback_lines: 100,
                colors: TerminalColors::default(),
            },
        })
        .unwrap();
        let at_prompt =
            |session: &mut TerminalSession| !session.is_busy() && session.position().cursor.1 > 0;
        wait(&mut session, at_prompt);
        std::thread::sleep(Duration::from_millis(300));
        session.pump();
        assert_eq!(session.directory().as_deref(), Some(&*folder), "{shell}");
        session.set_read_only(true);
        session.send_key(&press(KeyCode::Char('x'), KeyModifiers::NONE));

        let line = r#"echo "it's $((40 + 2))" && printf '%s\n' "a  b""#;
        let line = if shell.ends_with("fish") {
            r#"echo "it's "(math 40 + 2) && printf '%s\n' "a  b""#
        } else {
            line
        };
        let from = session.position().cursor;
        session.enter_command(line);
        wait(&mut session, |session| {
            session.text_since(from).unwrap() == line
        });
        session.submit_command().unwrap();
        wait(&mut session, |session| {
            session.output().unwrap().contains("\na  b")
        });
        let output = session.output().unwrap();
        assert!(output.contains("it's 42\na  b"), "{shell}: {output}");
    }
}

/// The exit and the last output come from different threads.
#[test]
fn the_exit_waits_for_output_that_is_late() {
    let (output, output_rx) = tokio::sync::mpsc::channel(4);
    let (exit, exit_rx) = mpsc::channel();
    let (control, _control_rx) = tokio::sync::mpsc::unbounded_channel();
    let mut session = TerminalSession::screen(&ScreenOptions {
        cols: 20,
        rows: 4,
        scrollback_lines: 10,
        colors: TerminalColors::default(),
    })
    .unwrap();
    session.attach(RemoteProcess {
        output: output_rx,
        exit: exit_rx,
        control,
    });
    exit.send(ExitStatus { code: 2 }).unwrap();
    let end = Instant::now();
    assert_eq!(session.pump_at(end).exited, None);
    let late = end + EXIT_DRAIN - Duration::from_millis(1);
    assert_eq!(session.pump_at(late).exited, None);
    output.try_send(b"built".to_vec()).unwrap();
    drop(output);
    assert_eq!(pump_to_exit(&mut session, late), ExitStatus { code: 2 });
    assert!(session.output().unwrap().contains("built"));
}

/// One round can end early on a slow computer, so it may take a few.
fn pump_to_exit(session: &mut TerminalSession, now: Instant) -> ExitStatus {
    let mut rounds = std::iter::repeat_with(|| session.pump_at(now).exited);
    rounds.by_ref().take(100).flatten().next().unwrap()
}

/// On a busy computer the reading thread can get no time for longer than any limit.
#[test]
fn the_exit_waits_until_the_reading_thread_has_taken_all_output() {
    let mut session = spawn("sleep 5", 20, 4);
    let (output, output_rx) = mpsc::sync_channel(4);
    let (exit, exit_rx) = mpsc::channel();
    // Nobody reads this terminal. What is typed into it comes back as output.
    let silent = native_pty_system().openpty(PtySize::default()).unwrap();
    let mut typed = silent.master.take_writer().unwrap();
    typed.write_all(b"built").unwrap();
    let process = session.process.as_mut().unwrap();
    process.output = Output::Pty(output_rx);
    process.exit = exit_rx;
    let Host::Pty { master, .. } = &mut process.host else {
        panic!("it runs here");
    };
    *master = silent.master;
    let deadline = Instant::now() + Duration::from_secs(10);
    while !process.has_unread_output() {
        assert!(Instant::now() < deadline, "nothing to read");
        std::thread::sleep(Duration::from_millis(5));
    }

    exit.send(ExitStatus { code: 2 }).unwrap();
    let end = Instant::now();
    assert_eq!(session.pump_at(end).exited, None);
    let late = end + MAX_EXIT_DRAIN * 10;
    assert_eq!(session.pump_at(late).exited, None);
    output.try_send(b"built".to_vec()).unwrap();
    drop(output);
    assert_eq!(pump_to_exit(&mut session, late), ExitStatus { code: 2 });
    assert!(session.output().unwrap().contains("built"));
}

/// A job left in the background keeps the output open.
#[test]
fn a_silent_background_job_does_not_hide_the_exit() {
    let mut session = TerminalSession::spawn(SpawnOptions {
        shell: "/bin/sh".into(),
        command: Some("sleep 5 & exit 3".into()),
        cwd: std::env::temp_dir(),
        for_agent: false,
        screen: ScreenOptions {
            cols: 20,
            rows: 4,
            scrollback_lines: 10,
            colors: TerminalColors::default(),
        },
    })
    .unwrap();
    let started = Instant::now();
    let status = loop {
        if let Some(status) = session.pump().exited {
            break status;
        }
        assert!(started.elapsed() < Duration::from_secs(4), "still waits");
        std::thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(status.code, 3);
}

#[test]
fn ctrl_c_reaches_a_program_that_never_reads() {
    // It asks where the cursor is, again and again, and its answers pile up.
    let mut session = spawn(
        "stty -icanon -echo; while :; do printf '\\033[6n'; done",
        20,
        4,
    );
    let started = Instant::now();
    wait(&mut session, |_| started.elapsed() > Duration::from_secs(1));
    session.send_key(&press(KeyCode::Char('c'), KeyModifiers::CONTROL));
    wait_exit(&mut session);
}

#[test]
fn answers_to_a_program_elsewhere_are_limited() {
    let (remote, program, mut requests) = RemoteProcess::channel();
    let mut session = output_only(20, 4);
    session.attach(remote);
    program.output.try_send(b"\x1b[6n".repeat(10_000)).unwrap();
    session.pump();
    let mut answered = 0;
    while let Ok(ProcessControl::Input(bytes)) = requests.try_recv() {
        answered += bytes.len();
    }
    assert!((1..=MAX_REMOTE_ANSWERS).contains(&answered), "{answered}");
    session.take_control().unwrap();
    session.send_key(&press(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert_eq!(requests.try_recv(), Ok(ProcessControl::Input(vec![3])));
}

#[test]
fn programs_that_ignore_the_hangup_do_not_outlive_red() {
    let mut session = spawn("trap '' HUP; echo $$; while :; do sleep 1; done", 20, 4);
    wait(&mut session, |session| !screen(session)[0].is_empty());
    let pid: i32 = screen(&mut session)[0].parse().unwrap();
    // SAFETY: signal 0 only asks whether the process exists.
    let is_there = || unsafe { libc::kill(pid, 0) == 0 };
    drop(session);
    std::thread::sleep(Duration::from_millis(50));
    assert!(is_there(), "it ignored the hangup");
    end_programs();
    let deadline = Instant::now() + Duration::from_secs(5);
    while is_there() {
        assert!(Instant::now() < deadline, "still running");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn typing_before_the_prompt_does_not_hide_the_shell() {
    // On macOS, sh becomes bash a moment after it starts. On Linux it is often dash.
    for shell in ["/bin/sh", "/bin/dash"] {
        if !std::path::Path::new(shell).exists() {
            continue;
        }
        let mut session = TerminalSession::spawn(SpawnOptions {
            shell: shell.into(),
            command: None,
            cwd: std::env::temp_dir(),
            for_agent: false,
            screen: ScreenOptions {
                cols: 40,
                rows: 6,
                scrollback_lines: 100,
                colors: TerminalColors::default(),
            },
        })
        .unwrap();
        assert_eq!(session.shell, Shell::Starting);
        session.paste("echo early\n");
        assert_eq!(session.shell, Shell::TypedAhead);
        // The prompt can come before or after the line that was typed.
        wait(&mut session, |session| {
            session.output().unwrap().matches("early").count() > 1 && !session.is_busy()
        });
        // Only a shell that edits its line can be told apart after typing ahead.
        if session.edits_line() {
            session.paste("exec cat\n");
            wait(&mut session, |session| {
                session.is_busy() && !session.edits_line()
            });
        }
    }
}

#[test]
fn what_an_agents_command_leaves_behind_ends_with_its_terminal() {
    // SAFETY: signal 0 only asks whether the process exists.
    let is_there = |pid: i32| unsafe { libc::kill(pid, 0) == 0 };
    for for_agent in [true, false] {
        let mut session = TerminalSession::spawn(SpawnOptions {
            shell: "/bin/sh".into(),
            command: Some("trap '' HUP; sleep 600 & echo $!".into()),
            cwd: std::env::temp_dir(),
            for_agent,
            screen: ScreenOptions {
                cols: 20,
                rows: 4,
                scrollback_lines: 100,
                colors: TerminalColors::default(),
            },
        })
        .unwrap();
        wait_exit(&mut session);
        let pid: i32 = screen(&mut session)[0].parse().unwrap();
        // The next command in the same terminal leaves it alone.
        session.begin().unwrap();
        assert!(is_there(pid));
        drop(session);
        end_programs();
        let deadline = Instant::now() + Duration::from_secs(5);
        while for_agent && is_there(pid) {
            assert!(Instant::now() < deadline, "still running");
            std::thread::sleep(Duration::from_millis(5));
        }
        if !for_agent {
            assert!(is_there(pid), "the user's own may go on");
            // SAFETY: the process was started above and still runs.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
    }
}
