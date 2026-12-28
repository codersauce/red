#![cfg(unix)]

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use red::{
    buffer::Buffer,
    config::Config,
    editor::{DetachedEditorCore, Editor, PluginRequest, ACTION_DISPATCHER},
    headless::{
        bind_session, connect_session, serve_editor_session, stop_session, HeadlessClient,
        InputEvent, KeyCode,
    },
    lsp::LspManager,
    theme::Theme,
};
use tokio::net::UnixStream;

#[path = "../src/test_program.rs"]
mod test_program;

fn mock_codex(directory: &Path) -> PathBuf {
    let path = directory.join("codex");
    test_program::write_program(
        &path,
        r#"#!/usr/bin/env python3
import json, os, sys

with open(os.environ["RED_CODEX_FIXTURE_PID_FILE"], "w") as pid:
    pid.write(str(os.getpid()))

def send(value):
    print(json.dumps(value), flush=True)

for line in sys.stdin:
    message = json.loads(line)
    method = message.get("method")
    ident = message.get("id")
    if method == "initialize":
        send({"id": ident, "result": {"userAgent": "detach-mock"}})
    elif method == "account/read":
        send({"id": ident, "result": {
            "account": {"type": "chatgpt"}, "requiresOpenaiAuth": True
        }})
    elif method == "config/read":
        send({"id": ident, "result": {
            "config": {"mcp_servers": {}}, "origins": {}
        }})
    elif method == "configRequirements/read":
        send({"id": ident, "result": {"requirements": None}})
    elif method == "thread/start":
        send({"id": ident, "result": {"thread": {"id": "detach-thread"}}})
"#,
    );
    path
}

#[tokio::test(flavor = "current_thread")]
async fn clipboard_delivery_is_transient_and_paste_uses_the_current_client() {
    struct CountingClipboard {
        reads: usize,
        text: Option<String>,
    }
    impl red::clipboard::ClipboardProvider for CountingClipboard {
        fn get_text(&mut self) -> anyhow::Result<Option<String>> {
            self.reads += 1;
            Ok(self.text.take())
        }
        fn set_text(&mut self, _text: &str) -> anyhow::Result<()> {
            Ok(())
        }
    }
    let directory = tempfile::tempdir().unwrap();
    let config = Config::from_user_toml_with_overrides("", &[]).unwrap();
    let editor = Editor::test_with_size(
        Box::new(LspManager::new(config.lsp.clone())),
        80,
        24,
        config,
        Theme::default(),
        vec![Buffer::new(None, "alpha 👻\nbeta\n".into())],
    )
    .unwrap();
    let core = DetachedEditorCore::new(editor).await.unwrap();
    let session = bind_session(directory.path(), "clipboard").unwrap();
    let key = |character| InputEvent::Key {
        code: KeyCode::Character(character),
        modifiers: Vec::new(),
        key_kind: red::headless::KeyKind::Press,
    };
    let client = async {
        let mut clipboard = CountingClipboard {
            reads: 0,
            text: None,
        };
        let mut first = connect_session(directory.path(), "clipboard", None, (80, 24))
            .await
            .unwrap();
        assert!(first.take_clipboard_write().is_none());
        first
            .input_with_provider(key('y'), &mut clipboard)
            .await
            .unwrap();
        first
            .input_with_provider(key('y'), &mut clipboard)
            .await
            .unwrap();
        assert_eq!(
            clipboard.reads, 0,
            "yanking must not read the user's clipboard"
        );
        assert_eq!(first.take_clipboard_write().as_deref(), Some("alpha 👻\n"));
        first.heartbeat().await.unwrap();
        assert!(first.take_clipboard_write().is_none());
        let feedback = first
            .clipboard_result("clipboard permission denied; text kept in Red's register".into())
            .await
            .unwrap();
        assert!(feedback
            .lines
            .iter()
            .any(|line| line.text.contains("permission denied")));
        first.detach().await.unwrap();
        drop(first);
        let mut second = connect_session(directory.path(), "clipboard", None, (80, 24))
            .await
            .unwrap();
        assert!(second.take_clipboard_write().is_none());
        clipboard.text = Some("\0".repeat(red::clipboard::MAX_CLIPBOARD_BYTES));
        let paste = second
            .input_with_provider(key('p'), &mut clipboard)
            .await
            .unwrap();
        assert!(paste
            .lines
            .iter()
            .any(|line| line.text.contains("clipboard read failed")));
        assert_eq!(
            clipboard.reads, 1,
            "read only in response to the actual paste action"
        );
        second
            .input_with_clipboard(key('P'), Some("from this client ".into()))
            .await
            .unwrap();
        second.detach().await.unwrap();
        drop(second);
        let mut third = connect_session(directory.path(), "clipboard", None, (80, 24))
            .await
            .unwrap();
        assert!(third
            .initial_render
            .lines
            .iter()
            .any(|line| line.text.contains("from this client")));
        assert!(third.take_clipboard_write().is_none());
        third.stop().await.unwrap();
    };
    let (server, ()) = tokio::join!(serve_editor_session(&session, core), client);
    server.unwrap();
}

#[cfg(feature = "helix")]
#[tokio::test(flavor = "current_thread")]
async fn helix_primary_clipboard_uses_the_attached_client_and_requires_delivery() {
    use red::clipboard::{ClipboardProvider, MemoryClipboardProvider, PrimarySelection};
    struct Terminal {
        deny_copy: bool,
    }
    impl ClipboardProvider for Terminal {
        fn primary_selection(&self) -> PrimarySelection {
            PrimarySelection::WriteOnly
        }
        fn uses_saved_yank(&self) -> bool {
            true
        }
        fn get_text(&mut self) -> anyhow::Result<Option<String>> {
            panic!("a write-only client must not be asked to read")
        }
        fn set_text(&mut self, _: &str) -> anyhow::Result<()> {
            anyhow::ensure!(!self.deny_copy, "terminal denied copy");
            Ok(())
        }
    }

    let directory = tempfile::tempdir().unwrap();
    let config = Config::from_user_toml_with_overrides("editing_model = 'helix'", &[]).unwrap();
    let editor = Editor::test_with_size(
        Box::new(LspManager::new(config.lsp.clone())),
        80,
        24,
        config,
        Theme::default(),
        vec![Buffer::new(None, "abc\n".into())],
    )
    .unwrap();
    let core = DetachedEditorCore::new(editor).await.unwrap();
    let session = bind_session(directory.path(), "primary").unwrap();
    let key = |character| InputEvent::Key {
        code: KeyCode::Character(character),
        modifiers: vec![],
        key_kind: red::headless::KeyKind::Press,
    };
    let client = async {
        let mut first = connect_session(directory.path(), "primary", None, (80, 24))
            .await
            .unwrap();
        let mut provider = MemoryClipboardProvider::with_text("system");
        for ch in "\"*y".chars() {
            first
                .input_with_provider(key(ch), &mut provider)
                .await
                .unwrap();
        }
        assert_eq!(provider.read_primary().await.unwrap().as_deref(), Some("a"));
        assert_eq!(provider.get_text().unwrap().as_deref(), Some("system"));
        assert!(first.take_clipboard_write().is_none());

        let mut terminal = Terminal { deny_copy: false };
        for ch in "\"+y\"+".chars() {
            first
                .input_with_provider(key(ch), &mut terminal)
                .await
                .unwrap();
        }
        let pasted = first
            .input_with_provider(key('P'), &mut terminal)
            .await
            .unwrap();
        assert!(pasted.lines.iter().any(|line| line.text.contains("aabc")));
        first.input(key('u')).await.unwrap();
        let mut denied = Terminal { deny_copy: true };
        for ch in "\"+".chars() {
            first
                .input_with_provider(key(ch), &mut denied)
                .await
                .unwrap();
        }
        let failed = first
            .input_with_provider(key('d'), &mut denied)
            .await
            .unwrap();
        assert!(failed
            .lines
            .iter()
            .any(|line| line.text.contains("terminal denied copy")));
        for ch in "\"*".chars() {
            first
                .input_with_provider(key(ch), &mut denied)
                .await
                .unwrap();
        }
        let failed = first
            .input_with_provider(key('d'), &mut denied)
            .await
            .unwrap();
        assert!(failed
            .lines
            .iter()
            .any(|line| line.text.contains("Primary clipboard write failed")));
        first.detach().await.unwrap();
        drop(first);

        let mut second = connect_session(directory.path(), "primary", None, (80, 24))
            .await
            .unwrap();
        assert!(second
            .initial_render
            .lines
            .iter()
            .any(|line| line.text.contains("abc")));
        // The compatibility input method has no primary provider.
        for ch in "\"*".chars() {
            second.input(key(ch)).await.unwrap();
        }
        let failed = second.input(key('d')).await.unwrap();
        assert!(failed
            .lines
            .iter()
            .any(|line| line.text.contains("Primary clipboard write failed")));
        // The new attachment cannot reuse the first terminal's write-only cache.
        for ch in "\"+P".chars() {
            second
                .input_with_provider(key(ch), &mut terminal)
                .await
                .unwrap();
        }
        let mut external = MemoryClipboardProvider::default();
        external
            .copy_primary("aXYZ", &mut std::io::sink())
            .await
            .unwrap();
        for ch in "\"*".chars() {
            second
                .input_with_provider(key(ch), &mut external)
                .await
                .unwrap();
        }
        let pasted = second
            .input_with_provider(key('P'), &mut external)
            .await
            .unwrap();
        assert!(pasted
            .lines
            .iter()
            .any(|line| line.text.contains("aXYZabc")));
        second.stop().await.unwrap();
    };
    let (server, ()) = tokio::join!(serve_editor_session(&session, core), client);
    server.unwrap();
}

async fn wait_for_pid(path: &Path) -> i32 {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(pid) = std::fs::read_to_string(path)
                .ok()
                .and_then(|contents| contents.trim().parse::<i32>().ok())
            {
                return pid;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("Codex app-server fixture did not write its PID")
}

#[tokio::test(flavor = "current_thread")]
async fn pid_wait_ignores_an_empty_fixture_file() {
    let directory = tempfile::tempdir().unwrap();
    let pid_file = directory.path().join("agent.pid");
    std::fs::write(&pid_file, "").unwrap();

    let writer = async {
        tokio::time::sleep(Duration::from_millis(25)).await;
        std::fs::write(&pid_file, "42").unwrap();
    };
    let (pid, ()) = tokio::join!(wait_for_pid(&pid_file), writer);

    assert_eq!(pid, 42);
}

#[tokio::test(flavor = "current_thread")]
async fn running_codex_process_survives_disconnect_and_reattach() {
    let directory = tempfile::tempdir().unwrap();
    let pid_file = directory.path().join("agent.pid");
    let mut config = Config::from_user_toml_with_overrides("", &[]).unwrap();
    config.agent.command = Some(mock_codex(directory.path()).display().to_string());
    config.agent.env.insert(
        "RED_CODEX_FIXTURE_PID_FILE".to_string(),
        pid_file.display().to_string(),
    );
    let lsp = Box::new(LspManager::new(config.lsp.clone()));
    let editor = Editor::test_with_size(
        lsp,
        80,
        24,
        config,
        Theme::default(),
        vec![Buffer::new(None, "agent-owned buffer\n".to_string())],
    )
    .unwrap();
    let core = DetachedEditorCore::new(editor).await.unwrap();
    let session = bind_session(directory.path(), "agent-work").unwrap();

    let server = serve_editor_session(&session, core);
    let client = async {
        let mut first = connect_session(directory.path(), "agent-work", None, (80, 24))
            .await
            .unwrap();
        ACTION_DISPATCHER.send_request(PluginRequest::AgentNewSession {
            cwd: directory.path().to_path_buf(),
        });
        let key = |code| InputEvent::Key {
            code,
            modifiers: Vec::new(),
            key_kind: red::headless::KeyKind::Press,
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            let buttons = loop {
                let frame = first.heartbeat().await.unwrap();
                if let Some(row) = frame
                    .lines
                    .into_iter()
                    .find(|row| row.text.contains("Trust workspace"))
                {
                    break row;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            };
            assert!(
                !pid_file.exists(),
                "Codex started before workspace approval"
            );
            // The dialog initially ignores keys. Wait for the selection to
            // move off Cancel before sending Enter, regardless of runner speed.
            loop {
                let frame = first.input(key(KeyCode::Right)).await.unwrap();
                if frame
                    .lines
                    .iter()
                    .any(|row| row.text == buttons.text && row.spans != buttons.spans)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            first.input(key(KeyCode::Enter)).await.unwrap();
        })
        .await
        .expect("could not select Trust workspace in the attached editor");
        let original_pid = wait_for_pid(&pid_file).await;

        first.input(key(KeyCode::Character('i'))).await.unwrap();
        first
            .input(InputEvent::Paste {
                text: "kept ".to_string(),
            })
            .await
            .unwrap();
        drop(first);
        tokio::time::sleep(Duration::from_millis(100)).await;

        nix::sys::signal::kill(nix::unistd::Pid::from_raw(original_pid), None)
            .expect("the original Codex app-server process must remain alive");
        let second = connect_session(directory.path(), "agent-work", None, (80, 24))
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(&pid_file).unwrap().trim(),
            original_pid.to_string(),
            "reattach must not restart Codex app-server"
        );
        stop_session(directory.path(), "agent-work").await.unwrap();
        drop(second);
    };

    let (server_result, ()) = tokio::join!(server, client);
    server_result.unwrap();
}

async fn shell_command_client(directory: &Path, gate: &Path, marker: &Path) {
    let mut first = connect_session(directory, "shell-work", None, (100, 24))
        .await
        .unwrap();
    first
        .input(InputEvent::Key {
            code: KeyCode::Character(':'),
            modifiers: Vec::new(),
            key_kind: red::headless::KeyKind::Press,
        })
        .await
        .unwrap();
    first
        .input(InputEvent::Paste {
            text: format!(
                "!sh -c 'while test -f \"{}\"; do sleep 0.01; done; printf completed > \"{}\"'",
                gate.display(),
                marker.display()
            ),
        })
        .await
        .unwrap();

    // The command runs until its file is gone, so an answer now means nobody waited.
    tokio::time::timeout(
        Duration::from_secs(10),
        first.input(InputEvent::Key {
            code: KeyCode::Enter,
            modifiers: Vec::new(),
            key_kind: red::headless::KeyKind::Press,
        }),
    )
    .await
    .expect("launching a shell command blocked its detach IPC response")
    .unwrap();
    drop(first);
    std::fs::remove_file(gate).unwrap();

    tokio::time::timeout(Duration::from_secs(5), async {
        while !marker.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("shell command did not continue after disconnect");
    assert_eq!(std::fs::read_to_string(marker).unwrap(), "completed");

    let mut second = connect_session(directory, "shell-work", None, (100, 24))
        .await
        .unwrap();
    let mut found_completion = second
        .initial_render
        .lines
        .iter()
        .any(|line| line.text.contains("Shell finished"));
    for _ in 0..3_000 {
        if found_completion {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
        found_completion = second
            .heartbeat()
            .await
            .unwrap()
            .lines
            .iter()
            .any(|line| line.text.contains("Shell finished"));
    }
    assert!(found_completion, "reattach did not expose shell completion");
    stop_session(directory, "shell-work").await.unwrap();
    drop(second);
}

#[tokio::test(flavor = "current_thread")]
async fn shell_command_survives_disconnect_without_blocking_detach_ipc() {
    let directory = tempfile::tempdir().unwrap();
    let gate = directory.path().join("shell-gate");
    let marker = directory.path().join("shell-completed");
    std::fs::write(&gate, "waiting").unwrap();
    let config = Config::from_user_toml_with_overrides("", &[]).unwrap();
    let editor = Editor::test_with_size(
        Box::new(LspManager::new(config.lsp.clone())),
        /*width*/ 100,
        /*height*/ 24,
        config,
        Theme::default(),
        vec![Buffer::new(None, "owner remains alive\n".to_string())],
    )
    .unwrap();
    let core = DetachedEditorCore::new(editor).await.unwrap();
    let session = bind_session(directory.path(), "shell-work").unwrap();

    // The client future is large. Keeping it on this function's stack next to
    // the editor's command executor overflows the 2MB test thread.
    let server = Box::pin(serve_editor_session(&session, core));
    let client = Box::pin(shell_command_client(directory.path(), &gate, &marker));
    let (server_result, ()) = tokio::join!(server, client);
    server_result.unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn shell_filter_applies_to_its_buffer_after_client_disconnects() {
    let directory = tempfile::tempdir().unwrap();
    let gate = directory.path().join("filter-gate");
    let marker = directory.path().join("filter-completed");
    let document = directory.path().join("filter.txt");
    std::fs::write(&gate, "waiting").unwrap();
    std::fs::write(&document, "bravo\nalpha\n").unwrap();
    let config = Config::from_user_toml_with_overrides("", &[]).unwrap();
    let editor = Editor::test_with_size(
        Box::new(LspManager::new(config.lsp.clone())),
        /*width*/ 100,
        /*height*/ 24,
        config,
        Theme::default(),
        vec![Buffer::new(
            Some(document.display().to_string()),
            "bravo\nalpha\n".to_string(),
        )],
    )
    .unwrap();
    let core = DetachedEditorCore::new(editor).await.unwrap();
    let session = bind_session(directory.path(), "filter-work").unwrap();

    let server = Box::pin(serve_editor_session(&session, core));
    let client = Box::pin(async {
        let mut first = connect_session(directory.path(), "filter-work", None, (100, 24))
            .await
            .unwrap();
        first
            .input(InputEvent::Key {
                code: KeyCode::Character(':'),
                modifiers: Vec::new(),
                key_kind: red::headless::KeyKind::Press,
            })
            .await
            .unwrap();
        first
            .input(InputEvent::Paste {
                text: format!(
                    "%!sh -c 'while test -f \"{}\"; do sleep 0.01; done; sort; printf done > \"{}\"'",
                    gate.display(),
                    marker.display()
                ),
            })
            .await
            .unwrap();
        // The command runs until its file is gone, so an answer now means nobody waited.
        tokio::time::timeout(
            Duration::from_secs(10),
            first.input(InputEvent::Key {
                code: KeyCode::Enter,
                modifiers: Vec::new(),
                key_kind: red::headless::KeyKind::Press,
            }),
        )
        .await
        .expect("launching a shell filter blocked its detach IPC response")
        .unwrap();
        drop(first);
        std::fs::remove_file(&gate).unwrap();

        tokio::time::timeout(Duration::from_secs(5), async {
            while !marker.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("shell filter did not continue after disconnect");

        let mut second = connect_session(directory.path(), "filter-work", None, (100, 24))
            .await
            .unwrap();
        let mut finished = second
            .initial_render
            .lines
            .iter()
            .any(|line| line.text.contains("Shell finished"));
        for _ in 0..3_000 {
            if finished {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
            finished = second
                .heartbeat()
                .await
                .unwrap()
                .lines
                .iter()
                .any(|line| line.text.contains("Shell finished"));
        }
        assert!(finished, "reattach did not expose shell filter completion");
        second
            .input(InputEvent::Key {
                code: KeyCode::Escape,
                modifiers: Vec::new(),
                key_kind: red::headless::KeyKind::Press,
            })
            .await
            .unwrap();
        second
            .input(InputEvent::Key {
                code: KeyCode::Character(':'),
                modifiers: Vec::new(),
                key_kind: red::headless::KeyKind::Press,
            })
            .await
            .unwrap();
        second
            .input(InputEvent::Paste {
                text: "w".to_string(),
            })
            .await
            .unwrap();
        second
            .input(InputEvent::Key {
                code: KeyCode::Enter,
                modifiers: Vec::new(),
                key_kind: red::headless::KeyKind::Press,
            })
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(&document).unwrap(),
            "alpha\nbravo\n"
        );

        stop_session(directory.path(), "filter-work").await.unwrap();
        drop(second);
    });

    let (server_result, ()) = tokio::join!(server, client);
    server_result.unwrap();
}

/// Starts the real detached owner in `home`, as `red --detach=work a.txt` does.
struct DetachedOwner {
    process: std::process::Child,
    run: PathBuf,
}

impl DetachedOwner {
    async fn start(home: &Path) -> (Self, HeadlessClient<UnixStream>) {
        let process = std::process::Command::new(env!("CARGO_BIN_EXE_red"))
            .args(["--core-session", "work", "a.txt"])
            .current_dir(home)
            .env("HOME", home)
            .env("XDG_CONFIG_HOME", home)
            // The owner has no terminal, so its first size comes from the terminal type.
            .env("TERM", "xterm-256color")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let mut owner = Self {
            process,
            run: home.join("red/run"),
        };
        let client = tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                // A killed owner leaves its files, so only a connection shows the new one.
                if let Ok(client) = connect_session(&owner.run, "work", None, (100, 24)).await {
                    return client;
                }
                let ended = owner.process.try_wait().unwrap();
                assert!(ended.is_none(), "the owner ended early: {ended:?}");
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the detached owner did not start");
        (owner, client)
    }

    /// Ends the owner without a chance to clean up.
    fn crash(mut self) {
        self.process.kill().unwrap();
        self.process.wait().unwrap();
    }
}

impl Drop for DetachedOwner {
    fn drop(&mut self) {
        _ = self.process.kill();
        _ = self.process.wait();
    }
}

async fn type_text(client: &mut HeadlessClient<UnixStream>, text: &str) {
    for character in text.chars() {
        client
            .input(InputEvent::Key {
                code: KeyCode::Character(character),
                modifiers: Vec::new(),
                key_kind: red::headless::KeyKind::Press,
            })
            .await
            .unwrap();
    }
}

/// Waits until one of the newest snapshots contains `text`.
async fn wait_for_saved_text(client: &mut HeadlessClient<UnixStream>, home: &Path, text: &str) {
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        let saved = saved_texts(home);
        if saved.iter().any(|saved| saved.contains(text)) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "{text:?} was not saved for recovery: {saved:?}"
        );
        client.heartbeat().await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn saved_texts(home: &Path) -> Vec<String> {
    let Ok(sessions) = std::fs::read_dir(home.join("red/sessions")) else {
        return Vec::new();
    };
    sessions
        .filter_map(|session| {
            let store = red::session::SessionStore::new(session.unwrap().path());
            Some(store.load().ok()?.buffers[0].contents.clone())
        })
        .collect()
}

/// Creates a folder for the settings and files of a real owner.
fn detached_home() -> tempfile::TempDir {
    // Socket paths are limited to about 100 bytes.
    let directory = tempfile::tempdir_in("/tmp").unwrap();
    let home = directory.path();
    std::fs::create_dir(home.join("red")).unwrap();
    // No language server, welcome or release screen, or system clipboard.
    std::fs::write(
        home.join("red/config.toml"),
        "[clipboard]\nenabled = false\n[lsp]\nenabled = false\n",
    )
    .unwrap();
    std::fs::write(
        home.join("red/preferences.json"),
        format!(
            r#"{{"last_seen_version":"{}","welcome_completed":true}}"#,
            env!("CARGO_PKG_VERSION")
        ),
    )
    .unwrap();
    std::fs::write(home.join("a.txt"), "on disk\n").unwrap();
    directory
}

fn run_stop(home: &Path) -> std::process::Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_red"))
        .arg("--stop=work")
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home)
        .output()
        .unwrap()
}

/// Makes every recovery snapshot fail, also for root, until this value drops.
struct UnwritableSessions(PathBuf);

impl UnwritableSessions {
    fn new(home: &Path) -> Self {
        let sessions = home.join("red/sessions");
        std::fs::rename(&sessions, sessions.with_extension("away")).unwrap();
        std::fs::write(&sessions, "").unwrap();
        Self(sessions)
    }
}

impl Drop for UnwritableSessions {
    fn drop(&mut self) {
        std::fs::remove_file(&self.0).unwrap();
        std::fs::rename(self.0.with_extension("away"), &self.0).unwrap();
    }
}

#[tokio::test(flavor = "current_thread")]
async fn a_session_that_cannot_save_its_text_is_not_stopped() {
    let home = detached_home();
    let home = home.path().canonicalize().unwrap();
    let (owner, mut client) = DetachedOwner::start(&home).await;
    type_text(&mut client, "ifirst ").await;
    wait_for_saved_text(&mut client, &home, "first on disk").await;

    let unwritable = UnwritableSessions::new(&home);
    type_text(&mut client, "second ").await;
    let while_attached = run_stop(&home);
    type_text(&mut client, "third ").await;
    client.detach().await.unwrap();
    let while_detached = run_stop(&home);
    for refused in [while_attached, while_detached] {
        let message = String::from_utf8_lossy(&refused.stderr);
        assert!(!refused.status.success(), "{message}");
        assert!(message.contains("was not stopped"), "{message}");
        let kill = format!("`kill {}`", owner.process.id());
        assert!(message.contains(&kill), "{message}");
    }

    drop(unwritable);
    let stop = run_stop(&home);
    assert!(stop.status.success(), "{stop:?}");
    let saved = saved_texts(&home);
    assert!(
        saved
            .iter()
            .any(|text| text.contains("first second third on disk")),
        "{saved:?}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn a_session_without_unsaved_text_stops_even_if_it_cannot_save() {
    let home = detached_home();
    let home = home.path().canonicalize().unwrap();
    let (owner, mut client) = DetachedOwner::start(&home).await;
    wait_for_saved_text(&mut client, &home, "on disk").await;
    let _unwritable = UnwritableSessions::new(&home);

    let stop = run_stop(&home);

    assert!(stop.status.success(), "{stop:?}");
    bind_session(&owner.run, "work").expect("the old owner still holds the name");
}

#[tokio::test(flavor = "current_thread")]
async fn stopping_a_session_waits_until_its_name_is_free() {
    let home = detached_home();
    let home = home.path().canonicalize().unwrap();
    let (owner, mut client) = DetachedOwner::start(&home).await;
    type_text(&mut client, "iunsaved ").await;

    let stop = run_stop(&home);

    assert!(stop.status.success(), "{stop:?}");
    bind_session(&owner.run, "work").expect("the old owner still holds the name");
    assert!(saved_texts(&home)
        .iter()
        .any(|text| text.contains("unsaved on disk")));
}

#[tokio::test(flavor = "current_thread")]
async fn restarting_a_crashed_session_keeps_its_unsaved_text() {
    let home = detached_home();
    let home = home.path().canonicalize().unwrap();
    let (owner, mut client) = DetachedOwner::start(&home).await;
    type_text(&mut client, "ilost ").await;
    wait_for_saved_text(&mut client, &home, "lost on disk").await;
    owner.crash();

    let (_owner, mut client) = DetachedOwner::start(&home).await;
    let screen: String = client
        .initial_render
        .lines
        .iter()
        .map(|line| line.text.as_str())
        .collect();
    // The second write used to delete what the first one had moved aside.
    type_text(&mut client, "ifirst ").await;
    wait_for_saved_text(&mut client, &home, "first on disk").await;
    type_text(&mut client, "second ").await;
    wait_for_saved_text(&mut client, &home, "first second on disk").await;

    let saved = saved_texts(&home);
    assert!(
        saved.iter().any(|text| text.contains("lost on disk")),
        "{saved:?}"
    );
    assert!(screen.contains("red --resume"), "{screen}");
}
