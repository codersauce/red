use std::{sync::Arc, time::Duration};

use super::{Action, Buffer, Config, Editor, SyntaxSelection};
use crate::{lsp::LspManager, test_utils::EditorTestExt as _, theme::parse_vscode_theme};

fn editor(name: &str, source: &str) -> Editor {
    let config = Config::default();
    let lsp = Box::new(LspManager::new(config.lsp.clone()));
    let theme = parse_vscode_theme("themes/red-light.json").unwrap();
    let mut editor = Editor::with_size(
        lsp,
        100,
        20,
        config,
        theme,
        vec![Buffer::new(Some(name.to_owned()), source.to_string())],
    )
    .unwrap();
    editor.test_disable_terminal_output();
    editor
}

#[test]
fn cached_decision_follows_document_changes_not_visible_rows() {
    let text = format!("\n\n\n\n# title\n{}", "font = \"Maple Mono\"\n".repeat(200));
    let mut e = editor("ghostty/config", &text);
    let answer = e.automatic_filetype(e.current_buffer());
    assert!(answer.fallback);
    assert_eq!(e.filetype_label(0).as_deref(), Some("conf"));
    assert!(e.configured_comment_syntax().is_some());
    assert!(e.syntax_picker_status().contains("conf (fallback)"));
    for top in [0, 20, 75, 180] {
        assert!(!e.viewport_highlight_spans(0, top, 10).unwrap().is_empty());
        assert!(Arc::ptr_eq(
            &answer,
            &e.automatic_filetype(e.current_buffer())
        ));
    }
    e.current_buffer_mut().insert_str(0, 0, "\n");
    assert_eq!(e.filetype_label(0), None);
    assert!(e.viewport_highlight_spans(0, 100, 10).unwrap().is_empty());
    e.current_buffer_mut().file = Some("new.conf".into());
    assert_eq!(e.filetype_label(0).as_deref(), Some("conf"));
    e.current_buffer_mut().file = Some("new.pl".into());
    assert_eq!(e.filetype_label(0).as_deref(), Some("perl"));
    assert!(e.syntax_picker_status().contains("Highlighter none"));
    assert_eq!(e.highlight_language_id_for_buffer_index(0), None);
}

#[tokio::test]
async fn explicit_choices_override_modelines_without_touching_the_document() {
    let source = "# vim: set syn=toml:\nlet x = 1;\n";
    let mut e = editor("config.rs", source);
    let revision = e.current_buffer().revision();
    assert_eq!(e.current_language_id().as_deref(), Some("rust"));
    assert_eq!(
        e.highlight_language_id_for_buffer_index(0).as_deref(),
        Some("toml")
    );
    e.test_execute_action(Action::SetSyntax("conf".into()))
        .await
        .unwrap();
    assert_eq!(e.current_language_id().as_deref(), Some("conf"));
    assert_eq!(
        e.highlight_language_id_for_buffer_index(0).as_deref(),
        Some("conf")
    );
    e.test_execute_action(Action::SetSyntax("off".into()))
        .await
        .unwrap();
    assert_eq!(e.current_language_id().as_deref(), Some("rust"));
    assert_eq!(e.highlight_language_id_for_buffer_index(0), None);
    e.test_execute_action(Action::SetSyntax("auto".into()))
        .await
        .unwrap();
    assert_eq!(
        e.highlight_language_id_for_buffer_index(0).as_deref(),
        Some("toml")
    );
    assert_eq!(e.current_buffer().revision(), revision);
    assert!(!e.current_buffer().is_dirty());
    assert_eq!(e.current_buffer().contents(), source);
}

#[tokio::test]
async fn rules_reload_atomically_and_content_never_selects_a_formatter() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("config.toml");
    std::fs::write(
        &path,
        r##"
[[filetypes.rules]]
pattern = '.*'
contents = '^# marker'
filetype = 'demo'
fallback_only = true

[languages.demo]
comment = "# %s"
indent_width = 7

[languages.demo.grammar]
builtin = 'conf'

[languages.demo.formatter]
name = "test"
command = "must-never-run"
"##,
    )
    .unwrap();
    let mut e = editor("config", "# marker\nfont = 'font'");
    e.set_language_reload_source(path.clone(), Vec::new());
    assert_eq!(e.filetype_label(0).as_deref(), Some("conf"));
    e.reload_languages().await.unwrap();
    assert_eq!(e.filetype_label(0).as_deref(), Some("demo"));
    assert_eq!(e.indentation().shift_width, 7);
    assert!(!e.viewport_highlight_spans(0, 0, 2).unwrap().is_empty());
    assert!(e.formatter_definition_for_file("config").is_none());
    assert!(!e.config.lsp.servers.contains_key("demo"));
    e.current_buffer_mut()
        .set_syntax_selection(SyntaxSelection::Off);
    assert_eq!(e.indentation().shift_width, 7);
    std::fs::write(
        &path,
        "[[filetypes.rules]]\nfiletype = 'demo'\npattern = '['\n",
    )
    .unwrap();
    assert!(e.reload_languages().await.is_err());
    assert_eq!(e.current_language_id().as_deref(), Some("demo"));
    assert_eq!(e.indentation().shift_width, 7);
}

#[tokio::test]
async fn a_late_result_cannot_reclassify_a_renamed_or_edited_buffer() {
    let mut e = editor(
        "demo.tf",
        &format!("{}provider \"test\" {{}}", "\n".repeat(2048)),
    );
    assert!(e.automatic_filetype(e.current_buffer()).pending);
    e.current_buffer_mut().file = Some("demo.ts".into());
    assert_eq!(e.filetype_label(0).as_deref(), Some("typescript"));
    e.current_buffer_mut()
        .insert_str(0, 0, "<?xml version=\"1.0\"?>");
    assert_eq!(e.filetype_label(0).as_deref(), Some("xml"));
    e.current_buffer_mut().file = Some("other.tf".into());
    e.current_buffer_mut().set(0, "".into());
    tokio::time::timeout(Duration::from_secs(5), async {
        while e.automatic_filetype(e.current_buffer()).pending {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(e.filetype_label(0).as_deref(), Some("terraform"));
    e.current_buffer_mut().file = Some("demo.ts".into());
    assert_eq!(e.filetype_label(0).as_deref(), Some("typescript"));
}

#[test]
fn tmux_viewport_keeps_continued_strings_and_refreshes_after_edits() {
    let text = format!(
        "set -g status-left \"\\\n{}end\"\n",
        "set-option \\\n".repeat(50)
    );
    let mut e = editor(".tmux.conf", &text);
    assert_eq!(
        e.highlight_language_id_for_buffer_index(0).as_deref(),
        Some("tmux")
    );
    let before = e.viewport_highlight_spans(0, 40, 1).unwrap();
    assert_eq!(before[0].style, e.theme.get_style("string").unwrap());
    e.current_buffer_mut().insert_str(0, 39, "\"");
    let after = e.viewport_highlight_spans(0, 40, 1).unwrap();
    assert_eq!(after[0].style, e.theme.get_style("keyword").unwrap());
}
