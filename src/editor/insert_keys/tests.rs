use super::*;
use crate::{
    buffer::Buffer,
    config::Config,
    editor::{Content, DEFAULT_REGISTER},
    theme::Theme,
};

/// The text that most cases start from.
const TEXT: &str = "above word\nfoo bar baz\nbelow text qq\n";

fn editor(text: &str, cursor: (usize, usize)) -> Editor {
    let mut config = Config::from_toml_with_overrides(crate::assets::DEFAULT_CONFIG, &[]).unwrap();
    config.lsp.enabled = false;
    let lsp = Box::new(crate::LspManager::new(config.lsp.clone()));
    let buffer = Buffer::new(None, text.into());
    let mut editor =
        Editor::with_size(lsp, 80, 24, config, Theme::default(), vec![buffer]).unwrap();
    editor.test_disable_terminal_output();
    editor.test_set_clipboard(Box::new(crate::clipboard::DisabledClipboardProvider));
    for (name, content) in [
        (DEFAULT_REGISTER, Content::charwise("REG".into())),
        ('0', Content::charwise("REG".into())),
        ('a', Content::charwise("AAA".into())),
        ('c', Content::charwise("c1\n  c2\nc3".into())),
        ('l', Content::linewise("l1\n  l2\nl3\n".into())),
        ('b', Content::blockwise("b1\nb22\n".into())),
        ('t', Content::charwise("x\ty".into())),
        ('e', Content::charwise("p\u{1b}q\u{17}r".into())),
    ] {
        editor.registers.insert(name, content);
    }
    editor.move_to_text_position(TextPosition::new(cursor.0, cursor.1));
    editor.refresh_cursor_goal();
    editor
}

/// Types keys in Vim's notation, such as `iab<C-w>X<Esc>`.
async fn type_keys(editor: &mut Editor, keys: &str) {
    let mut rest = keys;
    while let Some(first) = rest.chars().next() {
        let named = rest.strip_prefix('<').and_then(|tail| tail.split_once('>'));
        let (code, modifiers, tail) = match named {
            Some((name, tail)) => {
                let mut modifiers = KeyModifiers::NONE;
                let mut name = name;
                for (prefix, modifier) in [("C-", KeyModifiers::CONTROL), ("M-", KeyModifiers::ALT)]
                {
                    if let Some(rest) = name.strip_prefix(prefix) {
                        modifiers |= modifier;
                        name = rest;
                    }
                }
                let code = match name {
                    "Esc" => KeyCode::Esc,
                    "CR" => KeyCode::Enter,
                    "BS" => KeyCode::Backspace,
                    "Tab" => KeyCode::Tab,
                    "Del" => KeyCode::Delete,
                    "Left" => KeyCode::Left,
                    "Up" => KeyCode::Up,
                    "Down" => KeyCode::Down,
                    "Home" => KeyCode::Home,
                    "End" => KeyCode::End,
                    "Right" => KeyCode::Right,
                    name => KeyCode::Char(name.chars().next().unwrap()),
                };
                (code, modifiers, tail)
            }
            None => (
                KeyCode::Char(first),
                KeyModifiers::NONE,
                &rest[first.len_utf8()..],
            ),
        };
        editor
            .test_execute_event(Event::Key(KeyEvent::new(code, modifiers)))
            .await
            .unwrap();
        rest = tail;
    }
}

fn outcome(editor: &Editor) -> (String, (usize, usize)) {
    let contents = editor.current_buffer().contents();
    let cursor = editor.cursor_text_position();
    (
        contents
            .strip_suffix('\n')
            .unwrap_or(&contents)
            .replace('\n', "|"),
        (cursor.line, cursor.character),
    )
}

/// The keys, the text, the cursor, and the text and the cursor that Neovim 0.12 leaves.
type Case = (
    &'static str,
    &'static str,
    (usize, usize),
    &'static str,
    (usize, usize),
);

#[tokio::test]
async fn insert_keys_leave_the_same_text_as_neovim() {
    #[rustfmt::skip]
    let cases: &[Case] = &[
        ("i<C-w>X<Esc>j$.", TEXT, (1, 8), "above word|foo Xbaz|below text Xq", (2, 11)),
        ("i<C-u>X<Esc>j$.", TEXT, (1, 8), "above word|Xbaz|Xq", (2, 0)),
        ("iab<C-w><C-w><C-w>X<Esc>j$.", TEXT, (1, 8), "above word|Xbaz|below Xq", (2, 6)),
        ("3i<C-w>X<Esc>", TEXT, (1, 8), "above word|foo Xbaz|below text qq", (1, 4)),
        ("2A<C-w>X<Esc>", TEXT, (1, 8), "above word|foo bar X|below text qq", (1, 8)),
        ("I<C-w>X<Esc>jI<Esc>", TEXT, (1, 8), "above wordXfoo bar baz|below text qq", (1, 0)),
        ("k7l<C-v>jjI<C-w>X<Esc>", "aa bb cc\naa bb cc\naa bb cc\n", (1, 0), "aa bb Xc|aa bb cc|aa bb cc", (0, 6)),
        ("ggw<C-v>jjIab<C-w><C-w>X<Esc>", "aa bb cc\naa bb cc\naa bb cc\n", (1, 0), "Xbb cc|aa bb cc|aa bb cc", (0, 0)),
        ("ggw<C-v>jjAab cd<C-w>X<Esc>", "aa bb cc\naa bb cc\naa bb cc\n", (1, 0), "aa bab Xb cc|aa bab Xb cc|aa bab Xb cc", (0, 3)),
        ("ggw<C-v>jjc<C-w>X<Esc>", "aa bb cc\naa bb cc\naa bb cc\n", (1, 0), "Xb cc|aa b cc|aa b cc", (0, 0)),
        ("ggw<C-v>jI<C-w>X<Esc>jj.", "aa bb cc\naa bb cc\naa bb cc\naa bb cc\n", (1, 0), "Xbb cc|aa bb ccXaa bb cc|aa bb cc", (1, 8)),
        ("i<C-w>X<Esc>u", TEXT, (1, 8), "above word|foo bar baz|below text qq", (1, 8)),
        ("iab cd<C-w>X<Esc>j$.u", TEXT, (1, 8), "above word|foo bar ab Xbaz|below text qq", (2, 12)),
        ("I<C-w>X<Esc>u", TEXT, (1, 8), "above word|foo bar baz|below text qq", (1, 0)),
        ("iab cd ef<C-w><C-w>X<Esc>u", TEXT, (1, 8), "above word|foo bar ab cd baz|below text qq", (1, 14)),
        ("iab cd ef<C-w><C-w>X<Esc>uuu", TEXT, (1, 8), "above word|foo bar baz|below text qq", (1, 8)),
        ("cwab<C-w>X<Esc>u", TEXT, (1, 8), "above word|foo bar ab|below text qq", (1, 9)),
        ("oab<C-w><C-w>X<Esc>", TEXT, (1, 8), "above word|foo bar bazX|below text qq", (1, 11)),
        ("oab<C-w><C-w>X<Esc>u", TEXT, (1, 8), "above word|foo bar baz||below text qq", (2, 0)),
        ("$a<C-u><C-u>X<Esc>", "    foo bar\n", (0, 0), "X", (0, 0)),
        ("$a<C-u><C-u><C-u>X<Esc>", "    foo bar\n    foo bar\n", (1, 0), "    foo barX", (0, 11)),
        ("Iab<C-u><C-u>X<Esc>", "    foo bar\n", (0, 0), "Xfoo bar", (0, 0)),
        ("oab cd<C-u>X<Esc>", "    foo bar\n", (0, 0), "    foo bar|    X", (1, 4)),
        ("oab cd<C-u><C-u>X<Esc>", "    foo bar\n", (0, 0), "    foo bar|X", (1, 0)),
        ("oab<C-w><C-w>X<Esc>", "    foo bar\n", (0, 0), "    foo bar|X", (1, 0)),
        ("o<C-w>X<Esc>", "    foo bar\n", (0, 0), "    foo bar|X", (1, 0)),
        ("o<C-u>X<Esc>", "    foo bar\n", (0, 0), "    foo bar|X", (1, 0)),
        ("A<CR><C-w>X<Esc>", "    foo bar\n", (0, 0), "    foo bar|X", (1, 0)),
        ("A<CR>ab<C-u>X<Esc>", "    foo bar\n", (0, 0), "    foo bar|    X", (1, 4)),
        ("iab<CR>cd<C-w><C-w><C-w>X<Esc>", TEXT, (1, 8), "above word|foo bar Xbaz|below text qq", (1, 8)),
        ("iab<CR>cd<C-w><C-w><C-w><C-w>X<Esc>", TEXT, (1, 8), "above word|foo Xbaz|below text qq", (1, 4)),
        ("iab<CR>cd<C-w><C-w>X<Esc>j$.", TEXT, (1, 8), "above word|foo bar abXbaz|below text qabXq", (2, 14)),
        ("iab<Left><C-w>X<Esc>", TEXT, (1, 8), "above word|foo bar Xbbaz|below text qq", (1, 8)),
        ("iab<Left><C-w><C-w>X<Esc>", TEXT, (1, 8), "above word|foo Xbbaz|below text qq", (1, 4)),
        ("iab<BS><BS><BS><BS>cd<C-w>X<Esc>", TEXT, (1, 8), "above word|foo Xbaz|below text qq", (1, 4)),
        ("$a\ta<C-w><C-w>X<Esc>", TEXT, (1, 8), "above word|foo bar bazX|below text qq", (1, 11)),
        ("$a<Tab><Tab><C-w>X<Esc>", TEXT, (1, 8), "above word|foo bar bazX|below text qq", (1, 11)),
        ("$a<C-w>X<Esc>", "foo bar   \n", (0, 0), "foo X", (0, 4)),
        ("$a<C-w>X<Esc>", "foo日本語かな\n", (0, 0), "foo日本語X", (0, 6)),
        ("$a<C-w><C-w>X<Esc>", "foo日本語かな\n", (0, 0), "fooX", (0, 3)),
        ("$a<C-w>X<Esc>", "foo héé\n", (0, 0), "foo X", (0, 4)),
        ("$a<C-w>X<Esc>", "foo.hé\n", (0, 0), "foo.X", (0, 4)),
        ("$a<C-w>X<Esc>", "foo 👍🏽👩‍👩‍👧\n", (0, 0), "foo X", (0, 4)),
        ("$a<C-w>X<Esc>", "foo👍\n", (0, 0), "fooX", (0, 3)),
        ("$a<C-w>X<Esc>", "foo a b\n", (0, 0), "foo a X", (0, 6)),
        ("$a<C-w>X<Esc>", "foo “a”\n", (0, 0), "foo “aX", (0, 6)),
        ("$a<C-w>X<Esc>", "foo…..\n", (0, 0), "fooX", (0, 3)),
        ("i<C-w>X<Esc>", "ab\n", (0, 0), "Xab", (0, 0)),
        ("i<C-w>X<Esc>", "ab\n\ncd\n", (1, 0), "abX|cd", (0, 2)),
        ("i<C-r>lZ<Esc>", TEXT, (1, 8), "above word|l1|  l2|l3|Zfoo bar baz|below text qq", (4, 0)),
        ("i<C-r>cZ<Esc>", TEXT, (1, 8), "above word|foo bar c1|  c2|c3Zbaz|below text qq", (3, 2)),
        ("i<C-r>bZ<Esc>", TEXT, (1, 8), "above word|foo bar b1 baz|below teb22Zxt qq", (2, 11)),
        ("i<C-r>eZ<Esc>", TEXT, (1, 8), "above word|foo bar pqrZbaz|below text qq", (1, 13)),
        ("$a<C-r>cZ<Esc>", "    foo bar\n", (0, 0), "    foo barc1|  c2|c3Z", (2, 2)),
        ("i<C-r>\"Z<Esc>", TEXT, (1, 8), "above word|foo bar REGZbaz|below text qq", (1, 11)),
        ("i<C-r>AZ<Esc>", TEXT, (1, 8), "above word|foo bar AAAZbaz|below text qq", (1, 11)),
        ("i<C-r>_Z<Esc>", TEXT, (1, 8), "above word|foo bar Zbaz|below text qq", (1, 8)),
        ("i<C-r>-Z<Esc>", TEXT, (1, 8), "above word|foo bar Zbaz|below text qq", (1, 8)),
        ("i<C-r>0Z<Esc>", TEXT, (1, 8), "above word|foo bar REGZbaz|below text qq", (1, 11)),
        ("i<C-r>!Z<Esc>", TEXT, (1, 8), "above word|foo bar Zbaz|below text qq", (1, 8)),
        ("i<C-r>a<Esc>j$.", TEXT, (1, 8), "above word|foo bar AAAbaz|below text qAAAq", (2, 14)),
        ("3i<C-r>a <Esc>", TEXT, (1, 8), "above word|foo bar AAA AAA AAA baz|below text qq", (1, 19)),
        ("iab<C-r>acd<Esc>u", TEXT, (1, 8), "above word|foo bar baz|below text qq", (1, 8)),
        ("k<C-v>jjI<C-r>cQ<Esc>", TEXT, (1, 8), "above woc1|  c2|c3Qrd|foo bar baz|below text qq", (2, 2)),
        ("k<C-v>jjI<C-r>lQ<Esc>", TEXT, (1, 8), "l1|  l2|l3|Qabove word|foo bar baz|below text qq", (3, 0)),
        ("iab<C-r>a<C-u>X<Esc>", TEXT, (1, 8), "above word|foo bar Xbaz|below text qq", (1, 8)),
        ("i<C-r>c<C-w><C-w>X<Esc>", TEXT, (1, 8), "above word|foo bar c1|  c2Xbaz|below text qq", (2, 4)),
        ("2oab<C-c>", TEXT, (1, 8), "above word|foo bar baz|ab|ab|below text qq", (3, 1)),
        ("iab<C-c>u", TEXT, (1, 8), "above word|foo bar baz|below text qq", (1, 8)),
        ("iab<C-c>", TEXT, (1, 8), "above word|foo bar abbaz|below text qq", (1, 9)),
        ("o<C-c>", "    foo bar\n", (0, 0), "    foo bar|", (1, 0)),
        ("qqi<C-w>X<Esc>qj$@q", TEXT, (1, 8), "above word|foo Xbaz|below text Xq", (2, 11)),
        ("iab<C-r>lZ<Esc>j$.", TEXT, (1, 8), "above word|l1|  l2|l3|Zfoo bar abbaz|l1|  l2|l3|Zbelow text qabq", (8, 0)),
        ("iab<C-r>lZ<Esc>u", TEXT, (1, 8), "above word|foo bar baz|below text qq", (1, 8)),
        ("i<C-r>lab<C-w>X<Esc>", TEXT, (1, 8), "above word|l1|  l2|l3|Xfoo bar baz|below text qq", (4, 0)),
        ("i<C-r>lab<C-w><C-w>X<Esc>", TEXT, (1, 8), "above word|l1|  l2|l3Xfoo bar baz|below text qq", (3, 2)),
        ("iab<C-r>l<C-u>X<Esc>", TEXT, (1, 8), "above word|l1|  l2|l3Xfoo bar abbaz|below text qq", (3, 2)),
        ("iab<C-r>l<C-w>X<Esc>", TEXT, (1, 8), "above word|l1|  l2|l3Xfoo bar abbaz|below text qq", (3, 2)),
        ("$a<C-r>lZ<Esc>", "    foo bar\n", (0, 0), "l1|  l2|l3|Z    foo bar", (3, 0)),
        ("i<C-r>bZ<Esc>j$.", TEXT, (1, 8), "above word|foo bar b1 baz|below teb22Zxt qb1 q|                b22Z", (3, 19)),
        ("iab<C-r>bZ<Esc>u", TEXT, (1, 8), "above word|foo bar baz|below text qq", (1, 8)),
        ("i<C-r>b<C-w>X<Esc>", TEXT, (1, 8), "above word|foo bar b1 baz|below Xxt qq", (2, 6)),
        ("i<BS><BS>ab<C-u>X<Esc>", TEXT, (1, 8), "above word|Xbaz|below text qq", (1, 0)),
        ("3i<C-w>X<Esc>j$.", TEXT, (1, 8), "above word|foo Xbaz|below text Xq", (2, 11)),
        ("iab<C-w><C-w>X<Esc>uu", TEXT, (1, 8), "above word|foo bar abbaz|below text qq", (1, 10)),
        ("i<C-w>X<Esc>", "foobar baz\n", (0, 3), "Xbar baz", (0, 0)),
        ("i<BS>ab<C-u>X<Esc>", "one two\nthree four\n", (1, 0), "one twoXthree four", (0, 7)),
        ("i<BS>ab<C-w>X<Esc>", "one two\nthree four\n", (1, 0), "one twoXthree four", (0, 7)),
        ("o<BS>ab<C-w>X<Esc>", "one two\nthree four\n", (1, 0), "one two|three fourX", (1, 10)),
        ("i<BS>ab<C-u><C-u>X<Esc>", "one two\nthree four\n", (1, 0), "Xthree four", (0, 0)),
        ("i<BS><BS>ab<C-u>X<Esc>", "one two\nthree four\n", (1, 0), "one twaXthree four", (0, 7)),
        ("i<C-w>ab<C-u>X<Esc>j0.", "one two\nthree four\nfive\n", (1, 0), "Xthree fourXfive", (0, 11)),
        ("A foo<Left><C-u>X<Esc>", "keep this\n", (0, 0), "keep thisXo", (0, 9)),
        ("A foo<Left><Right><C-u>X<Esc>", "keep this\n", (0, 0), "keep thisX", (0, 9)),
        ("A foo<Left>x<C-u>X<Esc>", "keep this\n", (0, 0), "keep thisXo", (0, 9)),
        ("A foo<Left><Right><C-u><C-u>X<Esc>", "keep this\n", (0, 0), "X", (0, 0)),
        ("A<Left><Right><C-u>X<Esc>", "keep this\n", (0, 0), "X", (0, 0)),
        ("A foo<Left><C-u>X<Esc>j$.", "keep this\nand that\n", (0, 0), "keep thisXo|Xt", (1, 0)),
        ("I<C-w>ab<C-u>X<Esc>", TEXT, (1, 8), "Xfoo bar baz|below text qq", (0, 0)),
        ("i<C-w>ab<C-u>X<Esc>", TEXT, (1, 8), "above word|foo Xbaz|below text qq", (1, 4)),
        ("A<BS>ab<C-u>X<Esc>", "keep this\n", (0, 0), "keep thiaX", (0, 9)),
        ("i<BS>ab<C-u>X<Esc>u", "one two\nthree four\n", (1, 0), "one twoabthree four", (0, 9)),
        ("3i<C-r>b<Esc>", TEXT, (1, 8), "above word|foo bar b1 baz|below teb22b1 xt qq|           b22b1|              b22", (4, 16)),
        ("o <C-u>X<Esc>", "    foo bar\n", (0, 0), "    foo bar|X", (1, 0)),
        ("O <C-w>abx<C-w>X<Esc>", "    foo bar\n", (0, 0), "X|    foo bar", (0, 0)),
        ("oab<Right><C-u>X<Esc>", "    foo bar\n", (0, 0), "    foo bar|    X", (1, 4)),
        ("i<C-r>b<Right>x<C-u>Z<Esc>", TEXT, (1, 8), "above word|foo bar b1 baz|below teb22xZt qq", (2, 12)),
        ("iab<C-r>b<Right>x<C-u>Z<Esc>", TEXT, (1, 8), "above word|foo bar abb1 baz|Zqq", (2, 0)),
        ("i<C-r>b<C-r>a<Right>x<C-u>Z<Esc>", TEXT, (1, 8), "above word|foo bar b1 baz|Zt qq", (2, 0)),
        ("i<C-r>l<Right>x<C-u>Z<Esc>", TEXT, (1, 8), "above word|l1|  l2|l3|fZoo bar baz|below text qq", (4, 1)),
        ("iab<C-r>l<Right>x<C-u>Z<Esc>", TEXT, (1, 8), "above word|l1|  l2|l3|fZoo bar abbaz|below text qq", (4, 1)),
        ("i<C-r>a<Right>x<C-u>Z<Esc>", TEXT, (1, 8), "above word|foo bar Zaz|below text qq", (1, 8)),
        ("i<C-r>b<Left>x<C-u>Z<Esc>", TEXT, (1, 8), "above word|foo bar b1 baz|below teb2Z2xt qq", (2, 10)),
        ("i<C-r>bx<C-u>Z<Esc>", TEXT, (1, 8), "above word|foo bar b1 baz|Zxt qq", (2, 0)),
        ("ia<Left><C-r>b<Right>x<C-u>Z<Esc>", TEXT, (1, 8), "above word|foo bar b1 abaz|Zt qq", (2, 0)),
        ("iab<Del><C-w>X<Esc>", TEXT, (1, 8), "above word|foo bar Xaz|below text qq", (1, 8)),
    ];
    for (keys, text, cursor, expected, at) in cases {
        let mut editor = editor(text, *cursor);
        type_keys(&mut editor, keys).await;
        assert_eq!(outcome(&editor), (expected.to_string(), *at), "{keys}");
    }
}

/// Types `keys` into [`TEXT`] before `baz` and returns the second line.
async fn second_line(keys: &str) -> String {
    let mut editor = editor(TEXT, (1, 8));
    type_keys(&mut editor, keys).await;
    outcome(&editor).0.split('|').nth(1).unwrap().into()
}

#[tokio::test]
async fn ctrl_and_alt_keys_without_a_meaning_type_nothing() {
    let mut editor = editor(TEXT, (1, 8));
    type_keys(&mut editor, "i").await;
    let mapped = editor.config.keys.insert.clone();
    for letter in ('a'..='z').chain(['5', '-', '.', '(']) {
        for modifiers in [
            KeyModifiers::CONTROL,
            KeyModifiers::ALT,
            KeyModifiers::ALT | KeyModifiers::SHIFT,
            KeyModifiers::SUPER,
        ] {
            let event = Event::Key(KeyEvent::new(KeyCode::Char(letter), modifiers));
            let name = Editor::key_string_for_event(&event).unwrap();
            if mapped.contains_key(&name) || "hijm".contains(letter) {
                continue;
            }
            editor.test_execute_event(event).await.unwrap();
            assert_eq!(editor.current_buffer().contents(), TEXT, "{name}");
            assert!(editor.is_insert(), "{name}");
        }
    }
}

#[tokio::test]
async fn characters_typed_with_alt_gr_are_still_text() {
    assert_eq!(
        second_line("i<C-M-@><C-M-{><C-M-€><C-M-w>").await,
        "foo bar @{€wbaz"
    );
    // The name of a register can need AltGr too.
    assert_eq!(second_line("i<C-r><C-M-\">").await, "foo bar REGbaz");
}

#[tokio::test]
async fn ctrl_letters_stand_for_backspace_enter_and_tab() {
    assert_eq!(second_line("iab<C-h><C-h><C-h>").await, "foo barbaz");
    for key in ["<C-j>", "<C-m>"] {
        assert_eq!(second_line(&format!("iab{key}")).await, "foo bar ab");
    }
    assert_eq!(second_line("i<C-i>").await, second_line("i<Tab>").await);
}

#[tokio::test]
async fn ctrl_bracket_is_escape() {
    // Terminals with Kitty's keyboard protocol send it as a key of its own.
    let mut editor = editor(TEXT, (1, 8));
    type_keys(&mut editor, "iab<C-[>").await;
    assert!(!editor.is_insert());
    assert_eq!(
        outcome(&editor),
        ("above word|foo bar abbaz|below text qq".into(), (1, 9))
    );
    type_keys(&mut editor, "i<C-r><C-[>").await;
    assert!(editor.is_insert());
    assert_eq!(editor.waiting_command, None);
}

#[tokio::test]
async fn a_dialog_that_opens_after_ctrl_r_gets_the_next_key() {
    let mut editor = editor(TEXT, (1, 8));
    type_keys(&mut editor, "i<C-r>").await;
    editor.current_dialog = Some(Box::new(crate::ui::Picker::new(
        Some("Files".into()),
        &editor,
        &["one".into(), "two".into()],
        None,
    )));
    type_keys(&mut editor, "a").await;
    assert_eq!(editor.current_buffer().contents(), TEXT);
    assert!(!editor.insert_register_pending);
    assert_eq!(editor.waiting_command, None);
}

#[tokio::test]
async fn keys_that_the_user_maps_win() {
    for (key, typed) in [
        ("Ctrl-w", "<C-w>"),
        ("Ctrl-u", "<C-u>"),
        ("Ctrl-r", "<C-r>"),
        ("Ctrl-c", "<C-c>"),
        ("Ctrl-h", "<C-h>"),
        ("Alt-x", "<M-x>"),
    ] {
        let mut editor = editor(TEXT, (1, 8));
        editor.config.keys.insert.insert(
            key.into(),
            KeyAction::Single(Action::InsertString("mine".into())),
        );
        type_keys(&mut editor, &format!("i{typed}")).await;
        assert_eq!(
            outcome(&editor).0.split('|').nth(1),
            Some("foo bar minebaz"),
            "{key}"
        );
        assert!(editor.is_insert());
    }
}

#[tokio::test]
async fn the_key_after_ctrl_r_names_a_register_or_cancels() {
    let mut editor = editor(TEXT, (1, 8));
    type_keys(&mut editor, "i<C-r>").await;
    assert_eq!(editor.waiting_command.as_deref(), Some("Ctrl-r"));
    type_keys(&mut editor, "<Esc>").await;
    assert_eq!(editor.waiting_command, None);
    assert!(editor.is_insert());

    for (name, message) in [
        ('%', "register % is not supported"),
        ('z', "nothing in register z"),
        (
            '!',
            "register must be a letter, a digit or one of \" - + * _",
        ),
        ('+', "the clipboard is disabled"),
    ] {
        editor.config.clipboard.enabled = false;
        type_keys(&mut editor, &format!("<C-r>{name}")).await;
        assert_eq!(editor.last_error.as_deref(), Some(message));
        assert_eq!(editor.current_buffer().contents(), TEXT);
    }

    type_keys(&mut editor, "<C-r>").await;
    editor
        .test_execute_event(Event::Paste("a".into()))
        .await
        .unwrap();
    type_keys(&mut editor, "a<Esc>").await;
    assert_eq!(outcome(&editor).0.split('|').nth(1), Some("foo bar aabaz"));
}

#[tokio::test]
async fn the_keys_work_at_every_cursor() {
    let text = "one two\none two\none two\n";
    for (keys, expected) in [
        ("<C-n><C-n>cab cd<C-w>X<Esc>", "ab X two|ab X two|one two"),
        ("<C-n><C-n>a s<C-u>X<Esc>", "oneX two|oneX two|one two"),
        // The second one goes past the text that was typed.
        ("<C-n><C-n>aB<C-w><C-w>X<Esc>", "X two|X two|one two"),
        (
            "<C-n><C-n>c<C-r>a<C-r>\"<Esc>",
            "AAAREG two|AAAREG two|one two",
        ),
        ("<C-n><C-n>cab <C-w>X<Esc>u", "ab  two|ab  two|one two"),
        ("<C-n><C-n>cab<C-c>", "ab two|ab two|one two"),
    ] {
        let mut editor = editor(text, (0, 0));
        type_keys(&mut editor, keys).await;
        assert_eq!(outcome(&editor).0, expected, "{keys}");
    }
}

#[tokio::test]
async fn each_cursor_stops_where_its_own_register_row_starts() {
    let mut editor = editor("one two\none two\n", (0, 0));
    editor
        .registers
        .insert('b', Content::blockwise("X\nYZ\n".into()));
    type_keys(&mut editor, "<C-n><C-n>a<C-r>b").await;
    assert_eq!(outcome(&editor).0, "oneX two|oneYZ two");
    type_keys(&mut editor, "<C-w>").await;
    assert_eq!(outcome(&editor).0, "one two|one two");
    type_keys(&mut editor, "<C-w>").await;
    assert_eq!(outcome(&editor).0, " two| two");
}

#[tokio::test]
async fn several_cursors_insert_what_the_clipboard_holds_now() {
    let mut editor = editor("one two\none two\n", (0, 0));
    editor.config.clipboard.enabled = true;
    editor.test_set_clipboard(Box::new(
        crate::clipboard::MemoryClipboardProvider::with_text("new"),
    ));
    editor
        .registers
        .insert('+', Content::blockwise("X\nYZ\n".into()));
    type_keys(&mut editor, "<C-n><C-n>c<C-r>+").await;
    assert_eq!(outcome(&editor).0, "new two|new two");
}

#[tokio::test]
async fn the_keys_work_when_something_else_changed_the_text() {
    let mut editor = editor(TEXT, (1, 8));
    type_keys(&mut editor, "iab").await;
    // Formatting or a suggestion ends the insertion that dot would repeat.
    editor.replace_range(TextRange::insertion(TextPosition::new(0, 0)), "- ");
    type_keys(&mut editor, " cd<C-w><C-r>a<C-w><C-r>l<C-u>X<Esc>").await;
    assert_eq!(
        outcome(&editor).0,
        "- above word|l1|  l2|l3Xfoo bar ab baz|below text qq"
    );
}

#[tokio::test]
async fn joined_and_inserted_lines_keep_crlf() {
    let mut editor = editor("one\r\ntwo\r\n", (1, 0));
    type_keys(&mut editor, "i<C-r>l<Esc>").await;
    assert_eq!(
        editor.current_buffer().contents(),
        "one\r\nl1\r\n  l2\r\nl3\r\ntwo\r\n"
    );
    type_keys(&mut editor, "I<C-w><C-r>c<C-w><Esc>").await;
    assert_eq!(
        editor.current_buffer().contents(),
        "one\r\nl1\r\n  l2\r\nl3c1\r\n  c2\r\ntwo\r\n"
    );
}

#[tokio::test]
async fn a_block_register_goes_into_the_column_of_the_cursor() {
    // A tab that the column splits becomes spaces, and short lines are filled up.
    let mut editor = editor("ab cd\n\tx\n日本語\n", (0, 3));
    editor
        .registers
        .insert('b', Content::blockwise("1\n22\n3\n4\n".into()));
    type_keys(&mut editor, "i<C-r>b<Esc>").await;
    let contents = editor.current_buffer().contents();
    let lines: Vec<&str> = contents.lines().collect();
    assert_eq!(lines[0], "ab 1 cd");
    assert!(lines[1].starts_with("   22 ") && lines[1].ends_with('x'));
    assert_eq!(lines[2], "日本3 語");
    assert_eq!(lines[3], "   4");
}

#[tokio::test]
async fn one_key_draws_and_publishes_once() {
    let mut editor = editor(TEXT, (1, 8));
    type_keys(&mut editor, "ione-long-name-without-blanks").await;
    let before = editor.edit_batch.published_changes;
    type_keys(&mut editor, "<C-u>").await;
    assert_eq!(editor.edit_batch.published_changes, before + 1);
    assert_eq!(editor.current_buffer().contents(), TEXT);
}

#[tokio::test]
async fn the_keys_close_the_list_of_suggestions() {
    for (keys, expected, insert) in [
        ("<C-w>", "foo bar baz", true),
        ("<C-u>", "foo bar baz", true),
        ("<C-c>", "foo bar bebaz", false),
        ("<C-r>a", "foo bar beAAAbaz", true),
        ("<C-h>", "foo bar bbaz", true),
    ] {
        let mut editor = editor(TEXT, (1, 8));
        type_keys(&mut editor, "ibe").await;
        editor
            .test_execute_production_action(Action::RequestCompletion)
            .await
            .unwrap();
        assert!(editor.current_dialog.is_some());
        type_keys(&mut editor, keys).await;
        assert_eq!(
            outcome(&editor).0.split('|').nth(1),
            Some(expected),
            "{keys}"
        );
        assert_eq!(editor.is_insert(), insert, "{keys}");
        if keys != "<C-h>" {
            assert!(editor.current_dialog.is_none(), "{keys}");
        }
    }
}

/// Types `keys`, accepts the first suggestion for them and types `more`.
async fn after_suggestion(text: &str, cursor: (usize, usize), keys: &str, more: &str) -> Editor {
    let mut editor = editor(text, cursor);
    type_keys(&mut editor, keys).await;
    editor
        .test_execute_production_action(Action::RequestCompletion)
        .await
        .unwrap();
    type_keys(&mut editor, "<Tab>").await;
    assert!(editor.current_dialog.is_none());
    type_keys(&mut editor, more).await;
    editor
}

#[tokio::test]
async fn the_stop_follows_a_joined_line_after_a_suggestion() {
    let text = "albaz word\n\n";
    let editor = after_suggestion(text, (1, 0), "ial", "").await;
    assert_eq!(outcome(&editor).0, "albaz word|albaz");
    let keys = format!("{}xy<C-u>", "<BS>".repeat(6));
    let editor = after_suggestion(text, (1, 0), "ial", &keys).await;
    assert_eq!(outcome(&editor), ("albaz word".into(), (0, 10)));
}

#[tokio::test]
async fn arrow_keys_work_after_a_suggestion_and_more_typing() {
    let text = "albaz word\n\n";
    for (keys, expected, at) in [
        ("xy<Left>Z", "albaz word|albazxZy", (1, 7)),
        ("xy<Left><Left><Right>Z", "albaz word|albazxZy", (1, 7)),
        ("xy<Home>Z", "albaz word|Zalbazxy", (1, 1)),
        ("xy<Up>Z", "albaz wZord|albazxy", (0, 8)),
        ("xy<Left><Del>Z", "albaz word|albazxZ", (1, 7)),
        ("xy<Left>Z<Esc>u", "albaz word|albazxy", (1, 6)),
        ("xy<Left>Z<Esc>k0.", "Zalbaz word|albazxZy", (0, 0)),
    ] {
        let editor = after_suggestion(text, (1, 0), "ial", keys).await;
        assert_eq!(outcome(&editor), (expected.to_string(), at), "{keys}");
    }
}

#[tokio::test]
async fn a_block_insertion_goes_on_after_a_suggestion_and_ctrl_w() {
    let mut editor = editor("alpha\n  one\n  two\n", (1, 0));
    type_keys(&mut editor, "<C-v>jIal").await;
    editor
        .test_execute_production_action(Action::RequestCompletion)
        .await
        .unwrap();
    type_keys(&mut editor, "<C-w>be<Esc>").await;
    assert_eq!(outcome(&editor).0, "alpha|be  one|be  two");
}

#[tokio::test]
async fn a_long_pasted_line_is_deleted_at_once() {
    let mut editor = editor(TEXT, (1, 8));
    type_keys(&mut editor, "i").await;
    editor
        .test_execute_event(Event::Paste("x".repeat(200_000)))
        .await
        .unwrap();
    type_keys(&mut editor, "<C-u>").await;
    assert_eq!(editor.current_buffer().contents(), TEXT);
    type_keys(&mut editor, "ab<Esc>").await;
    assert_eq!(outcome(&editor).0.split('|').nth(1), Some("foo bar abbaz"));
    // Dot repeats only what is left, also at the start of a line.
    type_keys(&mut editor, "j0.").await;
    assert_eq!(
        outcome(&editor).0,
        "above word|foo bar abbaz|abbelow text qq"
    );
}

#[tokio::test]
async fn corrected_copies_keep_what_surrounds_them_as_in_neovim() {
    // Rows of different lengths, with tabs and with characters of several bytes.
    const BLOCK: &str = "foo bar baz qux\nab\nx\ty\naé日 bar baz\nfoo\tbar\tq\n";
    const LINES: &str = "foo bar\nbelow\n";
    for (text, cursor, keys, expected, at) in [
        (
            BLOCK,
            (0, 6),
            "<C-v>4jA   x<C-w><BS><Esc>",
            "foo bar   baz qux|ab       |x\ty    |aé日 ba  r baz|foo\tbar  \tq",
            (0, 6),
        ),
        (
            BLOCK,
            (0, 6),
            "<C-v>4jA   x<C-w><BS>Z<Esc>",
            "foo bar  Z baz qux|ab       Z|x\ty    Z|aé日 ba  Zr baz|foo\tbar  Z\tq",
            (0, 6),
        ),
        (
            BLOCK,
            (0, 6),
            "<C-v>4jA    xy<C-w><BS><BS><Esc>",
            "foo bar   baz qux|ab       |x\ty    |aé日 ba  r baz|foo\tbar  \tq",
            (0, 6),
        ),
        (
            BLOCK,
            (0, 6),
            "<C-v>4jA ab<C-w><C-w><Esc>",
            "foo bar baz qux|ab|x\ty|aé日 bar baz|foo\tbar\tq",
            (0, 6),
        ),
        (
            BLOCK,
            (0, 6),
            "<C-v>4jAaa a<C-w><BS><Esc>",
            "foo baraa baz qux|ab     aa|x\ty  aa|aé日 baaar baz|foo\tbaraa\tq",
            (0, 6),
        ),
        (
            BLOCK,
            (0, 6),
            "<C-v>4jAabab x<C-w><BS><BS><Esc>",
            "foo baraba baz qux|ab     aba|x\ty  aba|aé日 baabar baz|foo\tbaraba\tq",
            (0, 6),
        ),
        (
            BLOCK,
            (0, 6),
            "<C-v>4jAaaaa.b<C-w><BS><Esc>",
            "foo baraaaa baz qux|ab     aaaa|x\ty  aaaa|aé日 baaaaar baz|foo\tbaraaaa\tq",
            (0, 6),
        ),
        (
            BLOCK,
            (0, 6),
            "<C-v>4jAé日é x<C-w><BS><BS><Esc>",
            "foo baré日 baz qux|ab     é日|x\ty  é日|aé日 baé日r baz|foo\tbaré日\tq",
            (0, 6),
        ),
        (
            BLOCK,
            (0, 6),
            "<C-v>4jA  é x<C-w><BS><Esc>",
            "foo bar  é baz qux|ab       é|x\ty    é|aé日 ba  ér baz|foo\tbar  é\tq",
            (0, 6),
        ),
        (
            BLOCK,
            (0, 6),
            "<C-v>4jA<C-r>t y<C-w><Esc>",
            "foo barx\ty  baz qux|ab     x\ty |x\ty  x\ty |aé日 bax\ty r baz|foo\tbarx\ty \tq",
            (0, 6),
        ),
        (
            BLOCK,
            (0, 6),
            "<C-v>4jA<C-r>t y<C-w><BS><BS><Esc>",
            "foo barx\t baz qux|ab     x\t|x\ty  x\t|aé日 bax\tr baz|foo\tbarx\t\tq",
            (0, 6),
        ),
        (
            BLOCK,
            (0, 4),
            "<C-v>4jI   x<C-w><BS><Esc>",
            "foo   bar baz qux|ab|x\t  y|aé日   bar baz|foo\t  bar\tq",
            (0, 4),
        ),
        (
            BLOCK,
            (0, 1),
            "<C-v>4jA   x<C-w><BS><Esc>",
            "fo  o bar baz qux|ab  |x     y|aé  日 bar baz|fo  o\tbar\tq",
            (0, 1),
        ),
        (
            BLOCK,
            (0, 1),
            "<C-v>4jA  <C-u>  x<C-w><Esc>",
            "fo  o bar baz qux|ab  |x     y|aé  日 bar baz|fo  o\tbar\tq",
            (0, 1),
        ),
        (
            BLOCK,
            (0, 1),
            "<C-v>jAaa a<C-w><BS><Esc>jj02.",
            "foaao bar baz qux|abaa|xaa\ty|aaaé日 bar baz|foo\tbar\tq",
            (2, 0),
        ),
        (
            BLOCK,
            (0, 1),
            "<C-v>jA   x<C-w><BS><Esc>jj03.",
            "fo  o bar baz qux|ab  |x  \ty|a  é日 bar baz|foo\tbar\tq",
            (2, 0),
        ),
        (
            LINES,
            (0, 3),
            "3i   x<C-w><BS><Esc>",
            "foo       bar|below",
            (0, 8),
        ),
        (
            LINES,
            (0, 3),
            "3A   x<C-w><BS><Esc>",
            "foo bar      |below",
            (0, 12),
        ),
        (
            LINES,
            (0, 3),
            "3Aaa a<C-w><BS><Esc>",
            "foo baraaaaaa|below",
            (0, 12),
        ),
        (
            LINES,
            (0, 3),
            "3Aabab x<C-w><BS><BS><Esc>",
            "foo barabaabaaba|below",
            (0, 15),
        ),
        (
            LINES,
            (0, 3),
            "3Aé日é x<C-w><BS><BS><Esc>",
            "foo baré日é日é日|below",
            (0, 12),
        ),
        (
            LINES,
            (0, 3),
            "3o<CR>x<C-w><Esc>",
            "foo bar|||||||below",
            (6, 0),
        ),
        (
            LINES,
            (0, 3),
            "2o<CR>x<C-w>y<Esc>",
            "foo bar||y||y|below",
            (4, 0),
        ),
        (
            LINES,
            (0, 3),
            "2o<CR>x<C-w>y<Esc>.",
            "foo bar||y||y||y||y|below",
            (8, 0),
        ),
        (
            LINES,
            (0, 3),
            "3o<CR>xy<C-w><BS><Esc>",
            "foo bar||||below",
            (3, 0),
        ),
        (
            LINES,
            (0, 3),
            "2Aaa a<C-w><BS><Esc>j3.",
            "foo baraaaa|belowaaaaaa",
            (1, 10),
        ),
        (
            LINES,
            (0, 3),
            "2oé日 x<C-w><BS><Esc>3.",
            "foo bar|é日|é日|é日|é日|é日|below",
            (5, 1),
        ),
        (
            LINES,
            (0, 3),
            "3i<C-r>t y<C-w><BS><Esc>",
            "foox\tyx\tyx\ty bar|below",
            (0, 11),
        ),
        (
            LINES,
            (0, 5),
            "3ia<CR><CR>x<C-w><BS>b<Esc>",
            "foo ba|ba|ba|bar|below",
            (3, 0),
        ),
        (
            LINES,
            (0, 5),
            "4i<CR><CR>x<C-w><BS><Esc>",
            "foo b||||ar|below",
            (4, 0),
        ),
        (
            LINES,
            (0, 5),
            "4i<CR><CR>x<C-w><Esc>",
            "foo b||||||||ar|below",
            (8, 0),
        ),
    ] {
        let mut editor = editor(text, cursor);
        type_keys(&mut editor, keys).await;
        assert_eq!(outcome(&editor), (expected.to_string(), at), "{keys}");
    }
}

#[tokio::test]
async fn counts_and_dot_repeat_what_is_left_as_in_neovim() {
    // `<Long>` is a paste of 101 characters.
    let cases = [
        (
            "i<Long><C-u>ab<Esc>j02.",
            (1, 8),
            "above word|foo bar abbaz|abbelow text qq",
            (2, 1),
        ),
        (
            "i<Long><C-u>ab<Esc>j0.",
            (1, 8),
            "above word|foo bar abbaz|abbelow text qq",
            (2, 1),
        ),
        (
            "3i<Long><C-u>ab<Esc>",
            (1, 8),
            "above word|foo bar abbaz|below text qq",
            (1, 9),
        ),
        (
            "3i<Long><C-u><Esc>",
            (1, 8),
            "above word|foo bar baz|below text qq",
            (1, 7),
        ),
        (
            "2o<Long><C-u>ab<Esc>",
            (1, 8),
            "above word|foo bar baz|ab|ab|below text qq",
            (3, 1),
        ),
        (
            "2o<Long><C-u><Esc>",
            (1, 8),
            "above word|foo bar baz|||below text qq",
            (3, 0),
        ),
        (
            "<C-v>jI<Long><C-u>ab<Esc>",
            (1, 4),
            "above word|foo abbar baz|beloabw text qq",
            (1, 4),
        ),
        (
            "<C-v>jI<Long><C-u><Esc>",
            (1, 4),
            "above word|foo bar baz|below text qq",
            (1, 3),
        ),
        (
            "<C-v>j$A<Long><C-u>ab<Esc>",
            (1, 4),
            "above word|foo bar bazab|below text qqab",
            (1, 4),
        ),
        (
            "3icd <Long><C-w>ab<Esc>",
            (1, 8),
            "above word|foo bar cd abcd abcd abbaz|below text qq",
            (1, 22),
        ),
        (
            "3icd <Long><C-w><BS><Esc>",
            (1, 8),
            "above word|foo bar cdcdcdbaz|below text qq",
            (1, 13),
        ),
        (
            "2A<C-w>X<Esc>j0.",
            (1, 0),
            "above word|foo bar X|below text X",
            (2, 11),
        ),
        (
            "2A<C-w>X<Esc>j0.k0.",
            (1, 0),
            "above word|foo bar X|below text X",
            (1, 8),
        ),
        (
            "2A<C-w>X<Esc>j03.",
            (1, 0),
            "above word|foo bar X|below text X",
            (2, 11),
        ),
        ("2A<C-u>X<Esc>j0.", (1, 0), "above word|X|X", (2, 0)),
        (
            "3i<C-w>X<Esc>j$.",
            (1, 8),
            "above word|foo Xbaz|below text Xq",
            (2, 11),
        ),
        (
            "3a<C-w>X<Esc>u",
            (1, 8),
            "above word|foo bar baz|below text qq",
            (1, 9),
        ),
    ];
    for (keys, cursor, expected, at) in cases {
        let mut editor = editor(TEXT, cursor);
        for (index, part) in keys.split("<Long>").enumerate() {
            if index > 0 {
                let long = Event::Paste("x".repeat(101));
                editor.test_execute_event(long).await.unwrap();
            }
            type_keys(&mut editor, part).await;
        }
        assert_eq!(outcome(&editor), (expected.to_string(), at), "{keys}");
    }
}

#[tokio::test]
async fn long_text_in_a_counted_or_block_insertion_is_deleted_at_once() {
    for start in ["3i", "<C-v>jI"] {
        let mut editor = editor(TEXT, (1, 4));
        type_keys(&mut editor, start).await;
        editor
            .test_execute_event(Event::Paste("x".repeat(200_000)))
            .await
            .unwrap();
        type_keys(&mut editor, "<C-u><Esc>").await;
        assert_eq!(editor.current_buffer().contents(), TEXT, "{start}");
    }
}

#[tokio::test]
async fn dot_repeats_a_change_whose_long_text_was_deleted() {
    let mut editor = editor(TEXT, (1, 4));
    type_keys(&mut editor, "cwone ").await;
    editor
        .test_execute_event(Event::Paste("x".repeat(5_000)))
        .await
        .unwrap();
    type_keys(&mut editor, "<C-w>two<Esc>j0.").await;
    assert_eq!(
        outcome(&editor).0,
        "above word|foo one two baz|one two text qq"
    );
}

#[tokio::test]
async fn a_picker_keeps_its_own_keys_in_insert_mode() {
    let mut editor = editor(TEXT, (1, 8));
    type_keys(&mut editor, "i").await;
    editor
        .test_execute_production_action(Action::CommandPalette)
        .await
        .unwrap();
    assert!(editor.current_dialog.is_some());
    // Ctrl-j moves down. Enter would run the selected command and close the picker.
    for keys in ["<C-j>", "<C-h>", "<C-m>", "<C-i>"] {
        let key = Event::Key(KeyEvent::new(
            KeyCode::Char(keys.chars().nth(3).unwrap()),
            KeyModifiers::CONTROL,
        ));
        assert!(editor.insert_key_alias(&key).is_none(), "{keys}");
    }
    type_keys(&mut editor, "<C-j>").await;
    assert!(editor.current_dialog.is_some());
    assert_eq!(editor.current_buffer().contents(), TEXT);
}

#[tokio::test]
async fn the_keys_replace_a_selected_snippet_placeholder() {
    for (keys, expected) in [
        ("<C-r>a", "call(AAA)"),
        ("<C-r>c", "call(c1|  c2|c3)"),
        ("<C-w>", "call()"),
        ("<C-u>X", "call(X)"),
        ("<C-h>X", "call(X)"),
        // Tab goes to the end of the snippet.
        ("<C-i>X", "call(name)X"),
        // The key after Ctrl-r names a register or cancels.
        ("<C-r><Tab><C-r>a", "call(AAA)"),
    ] {
        let mut editor = editor("", (0, 0));
        type_keys(&mut editor, "i").await;
        let snippet = crate::editor::snippet::parse_snippet("call(${1:name})$0");
        let start = TextPosition::new(0, 0);
        editor.replace_range(TextRange::insertion(start), &snippet.text);
        editor.activate_snippet_session(start, &snippet);
        editor.move_to_insert_text_position(TextPosition::new(0, 5));
        type_keys(&mut editor, keys).await;
        assert_eq!(outcome(&editor).0, expected, "{keys}");
    }
}

#[tokio::test]
async fn arrow_keys_in_a_new_indented_line_treat_the_indentation_like_neovim() {
    let text = "    foo bar\nbelow\n";
    for (keys, expected, at) in [
        ("o<Left><Esc>", "    foo bar|    |below", (1, 2)),
        ("o<Right><Esc>", "    foo bar||below", (1, 0)),
        ("o<Left><Right><Esc>", "    foo bar|    |below", (1, 3)),
        ("o<Home><Esc>", "    foo bar|    |below", (1, 0)),
        ("o<Up><Esc>", "    foo bar||below", (0, 3)),
        ("o<Down><Esc>", "    foo bar||below", (2, 3)),
        ("o<Up>x<Esc>", "    xfoo bar||below", (0, 4)),
        ("O<Left><Esc>", "    |    foo bar|below", (0, 2)),
        ("A<CR><Left><Esc>", "    foo bar|    |below", (1, 2)),
        ("A<CR><Right><Esc>", "    foo bar||below", (1, 0)),
        ("oab<Right>X<Esc>u", "    foo bar|below", (0, 5)),
        ("o<Left><Del><Esc>", "    foo bar|   |below", (1, 2)),
        ("o<Right><C-u>X<Esc>", "    foo bar|X|below", (1, 0)),
    ] {
        let mut editor = editor(text, (0, 5));
        type_keys(&mut editor, keys).await;
        assert_eq!(outcome(&editor), (expected.to_string(), at), "{keys}");
    }
}

#[tokio::test]
async fn removed_indentation_belongs_to_the_undo_step_of_its_insertion() {
    let text = "    foo bar\nbelow\n";
    for keys in [
        "o<Right><Esc>",
        "o<Up><Esc>",
        "o<Down><Esc>",
        "o<Left><Esc>",
    ] {
        let mut editor = editor(text, (0, 5));
        type_keys(&mut editor, keys).await;
        assert!(!editor.transaction_active(), "{keys}");
        type_keys(&mut editor, "u").await;
        assert_eq!(editor.current_buffer().contents(), text, "{keys}");
    }
}
