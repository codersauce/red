//! Edits that come from elsewhere while the user types, such as a new version on disk.

use super::*;

/// The text, the keys before the file changes, its new text, the keys after that, and what is
/// left in the end.
type Change = (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
);

/// An editor on a file of its own, so that another program can change it. `Ctrl-s` saves.
pub(super) async fn editor_on_disk(text: &str) -> (tempfile::TempDir, Editor) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("file.txt");
    std::fs::write(&path, text).unwrap();
    let mut editor = editor("", (0, 0));
    let file = path.to_string_lossy().into_owned();
    editor.add_test_buffer(Buffer::from_file(Some(file)).await.unwrap());
    let save = KeyAction::Single(Action::Save);
    editor.config.keys.insert.insert("Ctrl-s".into(), save);
    (directory, editor)
}

pub(super) async fn look_at_disk(editor: &mut Editor) {
    editor.open_file_watcher.force_poll();
    let mut frame = RenderBuffer::new(80, 24, &crate::theme::Style::default());
    editor
        .service_open_file_changes(&mut frame, &mut Runtime::new())
        .await
        .unwrap();
}

pub(super) async fn change_on_disk(editor: &mut Editor, text: &str) {
    look_at_disk(editor).await;
    let path = editor.current_buffer().file.clone().unwrap();
    std::fs::write(path, text).unwrap();
    look_at_disk(editor).await;
    assert_eq!(editor.current_buffer().contents(), text);
}

async fn check(changes: &[Change]) {
    let mut wrong = Vec::new();
    for (text, before, changed, after, expected) in changes {
        let (_directory, mut editor) = editor_on_disk(text).await;
        type_keys(&mut editor, before).await;
        change_on_disk(&mut editor, changed).await;
        type_keys(&mut editor, after).await;
        let (left, cursor) = outcome(&editor);
        if left != *expected {
            wrong.push(format!(
                "{before} / {after}: {left} {cursor:?}, not {expected}"
            ));
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[tokio::test]
async fn an_insertion_goes_on_at_its_text() {
    #[rustfmt::skip]
    check(&[
        ("file one two\n", "A", "above\nfile one two\n", " x", "above|file one two x"),
        ("one\ntwo\n", "jI", "above\none\ntwo\n", "x", "above|one|xtwo"),
        ("one\ntwo\n", "jA", "two\n", "x", "twox"),
        ("one\ntwo\n", "jA", "one\ntwo\nbelow\n", "x", "one|twox|below"),
        ("one\ntwo\n", "jA", "above\none\ntwo\n", "x<Esc>u", "above|one|two"),
        ("one\ntwo\n", "jA", "above\none\ntwo\n", "x<Esc>uu", "one|two"),
        ("one\ntwo\n", "jA", "above\none\ntwo\n", "x<Esc>gg.", "abovex|one|twox"),
        ("one\ntwo\n", "jA", "above\none\ntwo\n", "x<C-u>", "above|one|two"),
        ("one\ntwo\n", "jo<C-s>", "above\none\ntwo\n\n", "x", "above|one|two|x"),
        ("one\ntwo\n", "jAxy<C-s>", "above\none\ntwoxy\n", "z<C-u>", "above|one|two"),
        ("one\ntwo\n", "jAxy<C-s>", "above\none\ntwoxy\n", "<C-u>", "above|one|two"),
        ("one\ntwo\n", "jAxy<C-s>", "above\none\ntwoxy\n", "z<Esc>u", "above|one|twoxy"),
        ("one\ntwo\n", "jAxy<C-s>", "above\none\ntwoxy\n", "z<Esc>gg.", "abovexyz|one|twoxyz"),
        // Lines above the insertion can go, change and come at once.
        ("one\ntwo\nsix\n", "jjA", "ONE\nnew\nnew\nsix\n", "x<C-u>", "ONE|new|new|six"),
        // So can lines right above it that are rewritten together with it.
        ("one 1\ntwo 2\n", "jA", "new\npub one 1\npub two 2\n", "x", "new|pub one 1|pub two 2x"),
        ("one 1\ntwo 2\n", "jA", "pub two 2\n", "x", "pub two 2x"),
        ("one 1\ntwo 2\nsix 6\n", "jA", "pub two 2\npub six 6\nnew\n", "x", "pub two 2x|pub six 6|new"),
    ])
    .await;
}

#[tokio::test]
async fn an_insertion_on_several_rows_stays_on_them() {
    #[rustfmt::skip]
    check(&[
        ("aa\nbb\ncc\n", "VjI", "above\naa\nbb\ncc\n", "X<Esc>", "above|Xaa|Xbb|cc"),
        ("aa\nbb\ncc\n", "VjI", "aa\nnew\nbb\ncc\n", "X<Esc>", "Xaa|new|Xbb|cc"),
        ("aa\nbb\ncc\n", "VjjI", "aa\ncc\ndd\n", "X<Esc>", "Xaa|Xcc|dd"),
        // Every line is rewritten, and one is added or removed.
        ("aa\nbb\ncc\n", "VjI", "head\n  aa\n  bb\n  cc\n", "X<Esc>", "head|  Xaa|  Xbb|  cc"),
        ("aa\nbb\ncc\n", "VjjI", "  aa\n  cc\n", "X<Esc>", "  Xaa|  Xcc"),
        // Vimlet keeps the further rows of a block and the count to itself, and gives them up
        // when the file changes. What is typed still goes to the right line.
        ("aa\nbb\ncc\n", "<C-v>jI", "above\naa\nbb\ncc\n", "X<Esc>", "above|Xaa|bb|cc"),
        ("aa\nbb\ncc\n", "<C-v>jlA", "above\naa\nbb\ncc\n", "X<Esc>", "above|aaX|bb|cc"),
        ("one\ntwo\n", "j3A", "above\none\ntwo\n", "x<Esc>", "above|one|twox"),
    ])
    .await;
}

#[tokio::test]
async fn the_cursor_marks_and_selections_stay_at_their_text() {
    #[rustfmt::skip]
    check(&[
        ("one\ntwo\n", "j", "above\none\ntwo\n", "x", "above|one|wo"),
        ("a\nb c\nd\ne\nf\n", "jma", "above\na\nb c\nd\ne\nf\n", "'adl", "above|a| c|d|e|f"),
        (
            "first apple\nsecond pear\nthird plum\nfourth fig\n",
            "jma",
            "intro\nfirst red apple\nsecond red pear\nthird red plum\nfourth red fig\n",
            "gg'ax",
            "intro|first red apple|econd red pear|third red plum|fourth red fig",
        ),
        ("a\nb c\nd\ne\nf\n", "jV<Esc>", "a\nb c\nd\nE\nf\n", "gvd", "a|d|E|f"),
        ("a\nb c\nd\ne\nf\n", "jV<Esc>", "a\nb c\nd\nE\nf\n", ":'<lt>,'>s/^/>/<CR>", "a|>b c|d|E|f"),
        ("a\nb\nc\nd\n", "jVj", "above\na\nb\nc\nd\n", "d", "above|a|d"),
        ("a\nb\nc\nd\n", "jVj", "head\n  a\n  b\n  c\n  d\n", "d", "head|  a|  d"),
        ("a\nb\nc\nd\n", "jj", "head\n  a\n  b\n  c\n  d\n", "dd", "head|  a|  b|  d"),
        ("a\nb\nc\nd\n", "jV", "above\na\nb\nc\nd\n", "jd", "above|a|d"),
        ("abc\nabc\nabc\n", "jvl", "above\nabc\nabc\nabc\n", "d", "above|abc|c|abc"),
        ("abc\nabc\nabc\n", "l<C-v>j", "above\nabc\nabc\nabc\n", "d", "above|ac|ac|abc"),
    ])
    .await;
}

#[tokio::test]
async fn a_file_that_is_not_in_front_leaves_the_front_one_alone() {
    for (keys, after, expected) in [("jVj", "d", "a|d"), ("jA", "xy<C-u>z", "a|bz|c|d")] {
        let (_directory, mut editor) = editor_on_disk("one\ntwo\n").await;
        look_at_disk(&mut editor).await;
        let path = editor.current_buffer().file.clone().unwrap();
        editor.add_test_buffer(Buffer::new(None, "a\nb\nc\nd\n".into()));
        type_keys(&mut editor, keys).await;
        std::fs::write(path, "above\none\ntwo\n").unwrap();
        look_at_disk(&mut editor).await;
        assert!(editor
            .buffer_manager
            .iter()
            .any(|buffer| buffer.contents() == "above\none\ntwo\n"));
        type_keys(&mut editor, after).await;
        assert_eq!(outcome(&editor).0, expected, "{keys}");
    }
}

#[tokio::test]
async fn every_cursor_stays_at_its_text() {
    let mut wrong = Vec::new();
    for (before, above, after, expected) in [
        ("iXY<C-s>", true, "<C-u>", "new|aa|bb|cc"),
        ("iXY<C-s>", true, "Z<C-u>", "new|aa|bb|cc"),
        ("i", true, "X<Esc>", "new|aXa|bXb|cc"),
        ("i", true, "XY<C-u>", "new|aa|bb|cc"),
        ("i", false, "XY<BS>", "aXa|new|bXb|cc"),
    ] {
        let (_directory, mut editor) = editor_on_disk("aa\nbb\ncc\n").await;
        editor.move_to_text_position(TextPosition::new(0, 1));
        let mut frame = RenderBuffer::new(80, 24, &crate::theme::Style::default());
        editor
            .execute(&Action::AddCursorDown, &mut frame, &mut Runtime::new())
            .await
            .unwrap();
        type_keys(&mut editor, before).await;
        let contents = editor.current_buffer().contents();
        let first = if above {
            0
        } else {
            contents.find('\n').unwrap() + 1
        };
        let changed = format!("{}new\n{}", &contents[..first], &contents[first..]);
        change_on_disk(&mut editor, &changed).await;
        type_keys(&mut editor, after).await;
        let (left, cursor) = outcome(&editor);
        if left != expected {
            wrong.push(format!(
                "{before} / {after}: {left} {cursor:?}, not {expected}"
            ));
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[cfg(unix)]
#[tokio::test]
async fn an_insertion_goes_on_after_a_formatter_on_save() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("file.testfmt");
    std::fs::write(&path, "a\nb  \nc\n").unwrap();
    let file = path.to_string_lossy().into_owned();
    let buffer = Buffer::from_file(Some(file)).await.unwrap();
    let formatter = directory.path().join("add-a-line");
    crate::test_program::write_program(&formatter, "#!/bin/sh\necho above\ncat\n");
    let language = crate::config::LanguageConfig {
        extensions: vec!["testfmt".into()],
        formatter: Some(crate::config::LanguageFormatterConfig {
            name: "Lines".into(),
            command: formatter.to_string_lossy().into_owned(),
            ..Default::default()
        }),
        ..Default::default()
    };
    let mut config = Config::from_toml_with_overrides(crate::assets::DEFAULT_CONFIG, &[]).unwrap();
    config.lsp.enabled = false;
    config.languages.insert("testfmt".into(), language);
    let save = KeyAction::Single(Action::Save);
    config.keys.insert.insert("Ctrl-s".into(), save);
    let lsp = Box::new(crate::LspManager::new(config.lsp.clone()));
    let mut editor =
        Editor::with_size(lsp, 80, 24, config, Theme::default(), vec![buffer]).unwrap();
    editor.test_disable_terminal_output();

    type_keys(&mut editor, "jjma0Axy<C-s>").await;
    assert_eq!(outcome(&editor), ("above|a|b|cxy".into(), (3, 3)));
    type_keys(&mut editor, "z<C-u>").await;
    assert_eq!(outcome(&editor), ("above|a|b|c".into(), (3, 1)));
    // Spaces at the end go before the formatter runs.
    type_keys(&mut editor, "xy  <C-s>").await;
    assert_eq!(outcome(&editor), ("above|above|a|b|cxy".into(), (4, 3)));
    type_keys(&mut editor, "<C-u>").await;
    assert_eq!(outcome(&editor), ("above|above|a|b|c".into(), (4, 1)));
    type_keys(&mut editor, "<Esc>gg'ax").await;
    assert_eq!(outcome(&editor).0, "above|above|a|b|");
}

/// Applies edits of a language server, each with its first and last character.
pub(super) fn apply_from_server(editor: &mut Editor, edits: &[(usize, usize, &str)]) {
    let before = editor.current_buffer().contents();
    let mut after = before.clone();
    for (start, end, text) in edits.iter().rev() {
        after.replace_range(start..end, text);
    }
    let edits = edits.iter().map(|(start, end, text)| {
        crate::lsp::workspace_edit::PreparedWorkspaceTextEdit {
            start: *start,
            end: *end,
            new_text: (*text).into(),
        }
    });
    let document = crate::lsp::PreparedWorkspaceDocument {
        index: Some(0),
        original_uri: None,
        uri: String::new(),
        original_contents: before,
        contents: after,
        text_changed: true,
        edit_batches: vec![edits.collect()],
    };
    let mut view = editor.active_buffer_view();
    let origin = crate::undo::EditOrigin::Lsp {
        server: "test".into(),
    };
    editor.apply_prepared_document(&mut view, 0, &document, "test", origin);
    editor.restore_active_view(view);
}

#[tokio::test]
async fn an_insertion_goes_on_after_edits_of_a_language_server() {
    let mut editor = editor("one\ntwo = three\n", (1, 5));
    type_keys(&mut editor, "ixy").await;
    // A new line above, and a longer name on the line of the cursor.
    apply_from_server(&mut editor, &[(0, 0, "use\n"), (4, 7, "longer")]);
    assert_eq!(
        outcome(&editor),
        ("use|one|longer =xy three".into(), (2, 10))
    );
    type_keys(&mut editor, "z<C-u>").await;
    assert_eq!(outcome(&editor), ("use|one|longer = three".into(), (2, 8)));
    type_keys(&mut editor, "<Esc>u").await;
    assert_eq!(outcome(&editor).0, "use|one|longer =xyz three");
}

#[tokio::test]
async fn every_cursor_goes_on_after_edits_of_a_language_server() {
    for (keys, edits, after, expected) in [
        (
            "i",
            [(0, 0, "long"), (3, 3, "long")],
            "X",
            "longaXa|longbXb",
        ),
        (
            "i",
            [(0, 0, "long"), (3, 3, "new\n")],
            "XY<C-u>Z",
            "longaZa|new|bZb",
        ),
        // The name goes, and what was typed stays.
        ("iXY", [(0, 1, "long"), (5, 6, "")], "Z", "longXYZa|XYZb"),
        ("iXY", [(0, 1, "long"), (5, 6, "")], "Z<C-u>", "longa|b"),
        // After the cursors.
        ("iXY", [(4, 4, "long"), (8, 9, "")], "Z<C-u>", "aalong|b"),
    ] {
        let mut editor = editor("aa\nbb\n", (0, 1));
        let mut frame = RenderBuffer::new(80, 24, &crate::theme::Style::default());
        editor
            .execute(&Action::AddCursorDown, &mut frame, &mut Runtime::new())
            .await
            .unwrap();
        type_keys(&mut editor, keys).await;
        apply_from_server(&mut editor, &edits);
        type_keys(&mut editor, after).await;
        assert_eq!(outcome(&editor).0, expected, "{keys} {edits:?} {after}");
    }
}

#[tokio::test]
async fn an_insertion_on_several_rows_goes_on_after_edits_of_a_language_server() {
    for (edits, expected) in [
        (
            vec![(0, 9, "head\n  aa\n  bb\n  cc\n")],
            "head|  Xaa|  Xbb|  cc",
        ),
        (vec![(0, 0, "  "), (3, 6, ""), (6, 6, "  ")], "  Xaa|  Xcc"),
    ] {
        let mut editor = editor("aa\nbb\ncc\n", (0, 0));
        let keys = if edits.len() == 1 { "VjI" } else { "VjjI" };
        type_keys(&mut editor, keys).await;
        apply_from_server(&mut editor, &edits);
        type_keys(&mut editor, "X<Esc>").await;
        assert_eq!(outcome(&editor).0, expected, "{edits:?}");
    }
}

/// Every line, and the lines after a formatter split the first and changed the others.
pub(super) const SPLIT: (&str, &str) = (
    "head\nlet a = first(1)\nlet b = second(2)\nlet c = third(3)\ntail\n",
    "head\nlet a = first(\n    1\n);\nlet b = second(2);\nlet c = third(3);\ntail\n",
);

#[tokio::test]
async fn the_cursor_stays_on_its_line_when_the_one_above_is_split() {
    let (before, after) = SPLIT;
    let block = (5, before.len() - 5, &after[5..after.len() - 5]);
    let whole = (0, before.len(), after);
    for edit in [block, whole] {
        for (keys, then, expected) in [
            ("jj", "x", "et b = second(2);"),
            ("jjj", "x", "et c = third(3);"),
            ("jjA", "xy<C-u>z", "let b = second(2);z"),
            ("jjjA", "z", "let c = third(3);z"),
            ("jjjA", "z<Esc>u", "let c = third(3);"),
        ] {
            let mut editor = editor(before, (0, 0));
            type_keys(&mut editor, keys).await;
            apply_from_server(&mut editor, &[edit]);
            type_keys(&mut editor, then).await;
            let row = editor.cursor_text_position().line;
            let line = editor.current_buffer().get(row).unwrap();
            assert_eq!(line.trim_end(), expected, "{keys} {then}");
        }
    }
}

#[tokio::test]
async fn a_selection_stays_at_its_text_after_edits_of_a_language_server() {
    let whole = (0, 8, "above\na\nb\nc\nd\n");
    for edit in [(0, 0, "above\n"), whole] {
        for (keys, then, expected) in [
            ("jVj", "d", "above|a|d"),
            ("jjVk", "d", "above|a|d"),
            ("jV", "jd", "above|a|d"),
            ("jvj", "d", "above|a||d"),
            ("j<C-v>j", "d", "above|a|||d"),
            ("jVj", "<Esc>gvd", "above|a|d"),
        ] {
            let mut editor = editor("a\nb\nc\nd\n", (0, 0));
            type_keys(&mut editor, keys).await;
            apply_from_server(&mut editor, &[edit]);
            type_keys(&mut editor, then).await;
            assert_eq!(outcome(&editor).0, expected, "{keys} {then}");
        }
    }
    // On one line, both ends move by what comes before them.
    let mut editor = editor("ab cd ef\n", (0, 3));
    type_keys(&mut editor, "vl").await;
    apply_from_server(&mut editor, &[(0, 0, "new ")]);
    type_keys(&mut editor, "d").await;
    assert_eq!(outcome(&editor).0, "new ab  ef");
}
