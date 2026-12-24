//! Keys typed right after a picker command belong to the picker, even before it has results.

mod common;

use std::path::PathBuf;

use common::RecordingLsp;
use red::{
    buffer::Buffer,
    config::Config,
    editor::{DetachedEditorCore, Editor},
    headless::{InputEvent, KeyCode, KeyKind, KeyModifier},
    theme::Theme,
};
use serde_json::{json, Value};

const SOURCE: &str = "fn add() {}\nfn outer() {\n    inner();\n}\nfn inner() {}\n// goodbye\n";

struct Session {
    core: DetachedEditorCore,
    lsp: RecordingLsp,
    path: PathBuf,
    _directory: tempfile::TempDir,
}

impl Session {
    async fn new(plugins: &[&str]) -> Self {
        let mut config: Config = toml::from_str(include_str!("../default_config.toml")).unwrap();
        let (enabled, disabled) = std::mem::take(&mut config.plugins)
            .into_iter()
            .partition(|(name, _)| plugins.contains(&name.as_str()));
        config.plugins = enabled;
        config.disabled_plugin_paths = disabled;
        config.splash = Some(false);
        config.formatting.on_save = false;

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("sample.rs");
        std::fs::write(&path, SOURCE).unwrap();
        let lsp = RecordingLsp::with_workspace_root(directory.path())
            .with_capabilities(json!({ "documentSymbolProvider": true }));
        let buffer = Buffer::new(
            Some(path.to_string_lossy().into_owned()),
            SOURCE.to_string(),
        );
        let editor = Editor::test_with_size(
            Box::new(lsp.clone()),
            100,
            24,
            config,
            Theme::default(),
            vec![buffer],
        )
        .unwrap();
        Self {
            core: DetachedEditorCore::new(editor).await.unwrap(),
            lsp,
            path,
            _directory: directory,
        }
    }

    async fn key(&mut self, code: KeyCode, modifiers: Vec<KeyModifier>) {
        let event = InputEvent::Key {
            code,
            modifiers,
            key_kind: KeyKind::Press,
        };
        self.core.input(event).await.unwrap();
    }

    async fn keys(&mut self, keys: &str) {
        for key in keys.chars() {
            let code = match key {
                '\r' => KeyCode::Enter,
                '\u{1b}' => KeyCode::Escape,
                key => KeyCode::Character(key),
            };
            self.key(code, Vec::new()).await;
        }
    }

    async fn reply(&mut self, result: Value) {
        self.lsp.reply_to_last(result);
        self.settle().await;
    }

    async fn settle(&mut self) {
        for _ in 0..5 {
            self.core.tick().await.unwrap();
        }
    }

    async fn saved(&mut self) -> String {
        self.keys(":w\r").await;
        self.settle().await;
        std::fs::read_to_string(&self.path).unwrap()
    }

    fn screen(&self) -> String {
        let rows = self.core.snapshot(None).lines;
        let rows: Vec<_> = rows.into_iter().map(|row| row.text).collect();
        rows.join("\n")
    }

    /// Checks that nothing was edited: not now, and not in the undo history either.
    async fn assert_untouched(&mut self) {
        assert_eq!(self.saved().await, SOURCE);
        self.keys("u").await;
        assert_eq!(self.saved().await, SOURCE);
    }
}

fn symbols() -> Value {
    let symbol = |name: &str, line: u32| {
        let range = json!({
            "start": { "line": line, "character": 3 },
            "end": { "line": line, "character": 3 + name.len() }
        });
        json!({ "name": name, "kind": 12, "range": range, "selectionRange": range })
    };
    json!([symbol("add", 0), symbol("outer", 1), symbol("inner", 4)])
}

#[tokio::test]
async fn keys_typed_before_document_symbols_arrive_filter_the_picker() {
    let mut session = Session::new(&["lsp_symbols"]).await;

    session
        .key(KeyCode::Character('t'), vec![KeyModifier::Control])
        .await;
    session.keys("dd").await;
    let screen = session.screen();
    assert!(screen.contains("Document Symbols"), "{screen}");
    assert!(screen.contains("Loading document symbols"), "{screen}");
    assert!(screen.contains("fn add() {}"), "{screen}");

    session.reply(symbols()).await;
    let screen = session.screen();
    assert!(screen.contains("3 symbols"), "{screen}");
    // Only `add` matches the filter typed before the reply.
    assert!(screen.contains("1:4"), "{screen}");
    assert!(!screen.contains("5:4"), "{screen}");

    session.keys("\u{1b}").await;
    session.assert_untouched().await;
}

#[tokio::test]
async fn document_symbols_from_the_command_line_take_the_next_keys() {
    let mut session = Session::new(&["lsp_symbols"]).await;

    session.keys(":LspDocumentSymbols\rinner").await;
    session.reply(symbols()).await;
    session.keys("\r").await;
    session.settle().await;

    // The filter selected `inner`, so Enter jumps to its definition.
    let screen = session.screen();
    assert!(!screen.contains("Document Symbols"), "{screen}");
    assert!(screen.contains("5:4"), "{screen}");
    session.assert_untouched().await;
}

#[tokio::test]
async fn unanswered_document_symbols_leave_the_document_alone() {
    for (reply, message) in [
        (Some(json!([])), "No document symbols found"),
        (None, "Document symbols unavailable"),
    ] {
        let mut session = Session::new(&["lsp_symbols"]).await;
        session.keys(":LspDocumentSymbols\rdd").await;
        match reply {
            Some(result) => session.lsp.reply_to_last(result),
            None => session.lsp.fail_last("server failed"),
        }
        session.settle().await;
        let screen = session.screen();
        assert!(!screen.contains("Loading document symbols"), "{screen}");
        assert!(screen.contains(message), "{screen}");
        session.assert_untouched().await;
    }
}

#[tokio::test]
async fn document_symbols_that_arrive_after_escape_are_ignored() {
    let mut session = Session::new(&["lsp_symbols"]).await;

    session.keys(":LspDocumentSymbols\rdd\u{1b}").await;
    assert!(!session.screen().contains("Document Symbols"));
    session.reply(symbols()).await;

    let screen = session.screen();
    assert!(!screen.contains("Document Symbols"), "{screen}");
    session.assert_untouched().await;
}
