use super::*;
use crate::{
    buffer::Buffer,
    config::Config,
    editor::{Content, DEFAULT_REGISTER},
    theme::Theme,
};

mod outside;
mod outside_marks;
mod outside_windows;
mod undo_marks;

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
                    "lt" => KeyCode::Char('<'),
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

/// Types `keys`. `<Paste>` is a paste of several lines from the terminal.
async fn type_and_paste(editor: &mut Editor, keys: &str) {
    for (index, part) in keys.split("<Paste>").enumerate() {
        if index > 0 {
            let lines = Event::Paste("p1\n  p2\np3".into());
            editor.test_execute_event(lines).await.unwrap();
        }
        type_keys(editor, part).await;
    }
}

#[tokio::test]
async fn inserted_lines_get_the_line_ending_of_the_file() {
    let text = "one two\none two\nlast\n";
    for keys in [
        "i<C-r>c<Esc>",
        "i<Left><C-r>c<Esc>",
        "i<Left><C-r>c<C-r>c<Esc>",
        "i<Left><C-r>c<Esc>02.",
        "3i<Left><C-r>c<Esc>",
        "o<Left><C-r>c<Esc>",
        "<C-v>jI<C-r>c<Esc>",
        "<C-v>jA<C-r>c<Esc>",
        "<C-v>jc<C-r>c<Esc>",
        "i<Paste><Esc>",
        "ix<Up><Paste><Esc>",
        "<C-v>jI<Paste><Esc>j0.",
        "<C-n><C-n>a<C-r>c<Esc>",
        "<C-n><C-n>a<Paste><Esc>",
        "<C-n><C-n>a<C-r>c<C-w><BS><BS><Esc>",
    ] {
        let mut lf = editor(text, (0, 2));
        type_and_paste(&mut lf, keys).await;
        assert!(!lf.current_buffer().contents().contains('\r'), "{keys}");

        let crlf_text = text.replace('\n', "\r\n");
        let mut crlf = editor(&crlf_text, (0, 2));
        type_and_paste(&mut crlf, keys).await;
        let expected = lf.current_buffer().contents().replace('\n', "\r\n");
        assert_eq!(crlf.current_buffer().contents(), expected, "{keys}");
        assert_eq!(outcome(&crlf).1, outcome(&lf).1, "{keys}");
        type_keys(&mut crlf, "uuuu").await;
        assert_eq!(crlf.current_buffer().contents(), crlf_text, "{keys}");
    }
}

#[tokio::test]
async fn lines_inserted_after_a_suggestion_get_the_line_ending_of_the_file() {
    for keys in ["<C-r>c", "x<C-r>c", "x<Left><C-r>c", "<Paste>", "x<Paste>"] {
        let mut lf = after_suggestion("albaz word\n\nlast\n", (1, 0), "ial", "").await;
        type_and_paste(&mut lf, keys).await;
        let mut crlf = after_suggestion("albaz word\r\n\r\nlast\r\n", (1, 0), "ial", "").await;
        type_and_paste(&mut crlf, keys).await;
        let expected = lf.current_buffer().contents().replace('\n', "\r\n");
        assert_eq!(crlf.current_buffer().contents(), expected, "{keys}");
        assert_eq!(outcome(&crlf).1, outcome(&lf).1, "{keys}");
    }
}

#[tokio::test]
async fn inserted_lines_follow_the_nearest_line_in_a_mixed_file() {
    for (cursor, expected) in [
        ((0, 1), "onc1\r\n  c2\r\nc3e\r\ntwo\nlast"),
        ((1, 1), "one\r\ntwc1\n  c2\nc3o\nlast"),
        ((2, 1), "one\r\ntwo\nlac1\n  c2\nc3st"),
    ] {
        let mut editor = editor("one\r\ntwo\nlast", cursor);
        type_keys(&mut editor, "a<Left><Right><C-r>c<Esc>").await;
        assert_eq!(editor.current_buffer().contents(), expected);
    }
    // Each of several cursors has its own nearest line.
    for (keys, expected) in [
        (
            "<C-n><C-n>a<C-r>c",
            "onec1\n  c2\nc3 x\nonec1\r\n  c2\r\nc3 y\r\n",
        ),
        (
            "<C-n><C-n>a<Paste>",
            "onep1\n  p2\np3 x\nonep1\r\n  p2\r\np3 y\r\n",
        ),
        (
            "<C-n><C-n>a<C-r>c<C-w>Z",
            "onec1\n  c2\nZ x\nonec1\r\n  c2\r\nZ y\r\n",
        ),
    ] {
        let mut editor = editor("one x\none y\r\n", (0, 0));
        type_and_paste(&mut editor, keys).await;
        assert_eq!(editor.current_buffer().contents(), expected, "{keys}");
    }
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
async fn counts_dot_and_blocks_repeat_what_is_left_as_in_neovim() {
    let text = "above word\nfoo bar baz\nbelow text qq\nlast one\n";
    for (keys, cursor, expected, at) in [
        (
            "<C-v>jjIab<CR><C-w>cd<Esc>",
            (0, 0),
            "abcdabove word|abcdfoo bar baz|abcdbelow text qq|last one",
            (0, 0),
        ),
        (
            "2A<CR><C-u>x<Esc>",
            (0, 0),
            "above wordxx|foo bar baz|below text qq|last one",
            (0, 11),
        ),
        (
            "3ix<C-u>  <Esc>",
            (0, 0),
            "      above word|foo bar baz|below text qq|last one",
            (0, 5),
        ),
        (
            "3oab<C-w><BS><Esc>",
            (0, 0),
            "above word|foo bar baz|below text qq|last one",
            (0, 9),
        ),
        (
            "3oab<C-u><BS><Esc>",
            (0, 0),
            "above word|foo bar baz|below text qq|last one",
            (0, 9),
        ),
        (
            "2o<BS>ab<C-w><Esc>",
            (0, 0),
            "above word|foo bar baz|below text qq|last one",
            (0, 9),
        ),
        (
            "oab<C-w><BS><Esc>3.",
            (0, 0),
            "above word|foo bar baz|below text qq|last one",
            (0, 9),
        ),
        (
            "i<C-u>x<Esc>gg03.",
            (0, 0),
            "xxxxabove word|foo bar baz|below text qq|last one",
            (0, 2),
        ),
        (
            "2A<CR>ab<C-w>cd<Esc>",
            (0, 0),
            "above word|cd|cd|foo bar baz|below text qq|last one",
            (2, 1),
        ),
        (
            "3iab<CR>cd<C-u>x<Esc>",
            (0, 0),
            "ab|xab|xab|xabove word|foo bar baz|below text qq|last one",
            (3, 0),
        ),
        (
            "3a<Left><C-w><C-r>l<Esc>",
            (1, 4),
            "above word|l1|  l2|l3|bar baz|below text qq|last one",
            (4, 0),
        ),
        (
            "3a<Left><C-r>l<Esc>",
            (1, 4),
            "above word|l1|  l2|l3|foo bar baz|below text qq|last one",
            (4, 0),
        ),
        (
            "3a<Left>x<Esc>",
            (1, 4),
            "above word|foo xbar baz|below text qq|last one",
            (1, 4),
        ),
        (
            "3a<Left><C-r>a<Esc>",
            (1, 4),
            "above word|foo AAAbar baz|below text qq|last one",
            (1, 6),
        ),
        (
            "2A<Left>x<C-r>b<Esc>",
            (1, 4),
            "above word|foo bar baxb1 z|below text b22qq|last one",
            (2, 13),
        ),
        (
            "3iab<Left><C-r>lx<Esc>",
            (1, 4),
            "above word|l1|  l2|l3|xfoo abbar baz|below text qq|last one",
            (4, 0),
        ),
    ] {
        let mut editor = editor(text, cursor);
        type_keys(&mut editor, keys).await;
        assert_eq!(outcome(&editor), (expected.to_string(), at), "{keys}");
    }
    // Only the text, because the cursor ends elsewhere than in Neovim.
    for (keys, expected) in [
        ("<C-v>jj$cab<CR><C-w>cd<Esc>", "abcd|abcd|abcd|last one"),
        ("<C-v>jj$cab<CR><C-u>cd<Esc>", "abcd|abcd|abcd|last one"),
        (
            "3iab<C-u>cd<CR><Esc>",
            "cd|cd|cd|above word|foo bar baz|below text qq|last one",
        ),
        (
            "iab<C-u>cd<CR><Esc>2.",
            "cd|cd|cd|above word|foo bar baz|below text qq|last one",
        ),
    ] {
        let mut editor = editor(text, (0, 0));
        type_keys(&mut editor, keys).await;
        assert_eq!(outcome(&editor).0, expected, "{keys}");
    }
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

/// Keys that put a register into the file.
const PUTS: [&str; 24] = [
    "p",
    "P",
    "3p",
    "2Pj.",
    "p.",
    "vp",
    "v3p",
    "vjP",
    "vpj.",
    "Vp",
    "VjP",
    "V2p",
    "<C-v>jp",
    "<C-v>jP",
    "yyp",
    "ddp",
    "ddGp",
    "yjP",
    "dGp",
    "vjyGp",
    "<C-v>jyGp",
    "<C-n><C-n>p",
    "<C-n><C-n>P",
    "<C-n><C-n><Esc>p",
];

async fn put(text: &str, cursor: (usize, usize), content: Content, keys: &str) -> Editor {
    let mut editor = editor(text, cursor);
    editor.set_default_register(content);
    type_keys(&mut editor, keys).await;
    editor
}

/// Puts a register with either line ending into an LF and a CRLF file.
async fn check_put_line_endings(content: fn(&str) -> Content) {
    for (text, cursor, puts) in [
        ("one two\none foo\nlast\n", (0, 2), &PUTS[..]),
        ("one two\none foo\nlast", (2, 1), &["p", "P", "3p", "Vp"]),
    ] {
        let crlf_text = text.replace('\n', "\r\n");
        for keys in puts {
            let lf = put(text, cursor, content("\n"), keys).await;
            let expected = lf.current_buffer().contents();
            assert!(!expected.contains('\r'), "{keys}");
            let from_crlf = put(text, cursor, content("\r\n"), keys).await;
            assert_eq!(from_crlf.current_buffer().contents(), expected, "{keys}");
            assert_eq!(outcome(&from_crlf).1, outcome(&lf).1, "{keys}");

            let expected = expected.replace('\n', "\r\n");
            for ending in ["\n", "\r\n"] {
                let mut crlf = put(&crlf_text, cursor, content(ending), keys).await;
                assert_eq!(crlf.current_buffer().contents(), expected, "{keys}");
                assert_eq!(outcome(&crlf).1, outcome(&lf).1, "{keys}");
                type_keys(&mut crlf, "<Esc>uuu").await;
                assert_eq!(crlf.current_buffer().contents(), crlf_text, "{keys}");
            }
        }
    }
}

#[tokio::test]
async fn put_lines_get_the_line_ending_of_the_file() {
    check_put_line_endings(|ending| Content::linewise("l1\n  l2\n".replace('\n', ending))).await;
}

#[tokio::test]
async fn put_characters_get_the_line_ending_of_the_file() {
    check_put_line_endings(|ending| Content::charwise("c1\n  c2\nc3".replace('\n', ending))).await;
}

#[tokio::test]
async fn put_blocks_get_the_line_ending_of_the_file() {
    // The rows of a block never hold a carriage return.
    check_put_line_endings(|_| Content::blockwise("b1\nb22\nb3\nb4\n".into())).await;
}

#[tokio::test]
async fn a_line_that_moves_in_a_mixed_file_keeps_its_ending() {
    for (text, line, keys, expected) in [
        ("a\r\nb\nc\n", 0, "ddp", "b\na\r\nc\n"),
        ("a\r\nb\nc\n", 1, "yyP", "a\r\nb\nb\nc\n"),
        ("a\r\nb\nc\n", 1, "yyggP", "b\na\r\nb\nc\n"),
        // The rest of the file has only one kind until the line is back.
        ("a\r\nb\nc\n", 0, "ddGp", "b\nc\na\r\n"),
        ("a\nb\r\nc\r\n", 0, "ddp", "b\r\na\nc\r\n"),
        ("a\nb\r\nc\r\n", 1, "yy<C-n>p", "a\nb\r\nb\r\nc\r\n"),
    ] {
        let mut editor = editor(text, (line, 0));
        type_keys(&mut editor, keys).await;
        assert_eq!(editor.current_buffer().contents(), expected, "{keys}");
    }
}

#[tokio::test]
async fn text_from_the_clipboard_gets_the_line_ending_of_the_file() {
    for (text, clipboard, expected) in [
        ("a\r\nb\r\n", "x\ny\n", "a\r\nx\r\ny\r\nb\r\n"),
        ("a\nb\n", "x\r\ny\r\n", "a\nx\ny\nb\n"),
        // A carriage return alone is text.
        ("a\nb\n", "x\ry", "ax\ry\nb\n"),
        ("a\r\nb\r\n", "x\ry\nz", "ax\ry\r\nz\r\nb\r\n"),
        // A new file has no lines yet.
        ("", "x\r\ny", "x\ny\n"),
    ] {
        let mut editor = editor(text, (0, 0));
        editor.config.clipboard.enabled = true;
        editor.test_set_clipboard(Box::new(
            crate::clipboard::MemoryClipboardProvider::with_text(clipboard),
        ));
        type_keys(&mut editor, "\"+p").await;
        assert_eq!(
            editor.current_buffer().contents(),
            expected,
            "{clipboard:?}"
        );
    }
}

#[tokio::test]
async fn an_emptied_file_keeps_its_line_ending_for_a_put() {
    for (keys, expected) in [
        ("ggdG\"lp", "l1\r\n  l2\r\nl3\r\n"),
        ("ggdG\"cp", "c1\r\n  c2\r\nc3"),
        ("ggVG\"lp", "l1\r\n  l2\r\nl3\r\n"),
    ] {
        let mut editor = editor("one\r\ntwo\r\n", (0, 0));
        type_keys(&mut editor, keys).await;
        assert_eq!(editor.current_buffer().contents(), expected, "{keys}");
    }
}

/// An editor with `Ctrl-z` for undo and `Ctrl-y` for redo in Insert mode.
fn editor_with_insert_undo(text: &str) -> Editor {
    let mut editor = editor(text, (0, 0));
    for (key, action) in [("Ctrl-z", Action::Undo), ("Ctrl-y", Action::Redo)] {
        let action = KeyAction::Single(action);
        editor.config.keys.insert.insert(key.into(), action);
    }
    editor
}

#[tokio::test]
async fn undo_in_insert_mode_takes_back_what_was_just_typed() {
    let text = "file a.txt\n";
    for (keys, expected) in [
        ("AFIRST<Esc>0iXYZ<C-z>", "file a.txtFIRST"),
        ("AFIRST<Esc>0iXYZ<C-z>new<Esc>", "newfile a.txtFIRST"),
        ("AFIRST<Esc>0iXYZ<C-z><C-z>", "file a.txt"),
        ("AFIRST<Esc>0iXYZ<C-z><C-z>new<Esc>u", "file a.txt"),
        ("AFIRST<Esc>0iXYZ<C-z><C-z><C-z>new", "newfile a.txt"),
        // Nothing was typed yet, so the change before it is the newest one.
        ("AFIRST<Esc>0i<C-z>new<Esc>", "newfile a.txt"),
        ("AFIRST<Esc>0iXYZ<C-z><C-y>", "XYZfile a.txtFIRST"),
        // New text is the newest change, so there is nothing to redo.
        ("AFIRST<Esc>0iXYZ<C-z>new<C-y>", "newfile a.txtFIRST"),
        ("AFIRST<Esc>0iXYZ<C-z>new<Esc>uu", "file a.txt"),
        ("AFIRST<Esc>0iXYZ<C-z>new<Esc>.", "nenewwfile a.txtFIRST"),
        ("oone<CR>two<C-z>new<Esc>", "newfile a.txt"),
    ] {
        let mut editor = editor_with_insert_undo(text);
        type_keys(&mut editor, keys).await;
        assert_eq!(outcome(&editor).0, expected, "{keys}");
        let history = &editor.current_buffer().undo_history;
        history
            .validate()
            .unwrap_or_else(|error| panic!("{keys}: {error}"));
        type_keys(&mut editor, "<Esc>uuuu").await;
        assert_eq!(editor.current_buffer().contents(), text, "{keys}");
    }
}

#[tokio::test]
async fn a_plugin_undoes_its_edit_only_while_it_is_the_newest_change() {
    let mut editor = editor("text\n", (0, 0));
    let mut frame = RenderBuffer::new(80, 24, &crate::theme::Style::default());
    let mut runtime = Runtime::new();
    let origin = crate::undo::EditOrigin::Plugin {
        name: "mark".into(),
    };
    editor.begin_transaction_with_origin("mark", origin);
    editor.replace_range(TextRange::insertion(TextPosition::new(0, 0)), "MARK ");
    let id = editor.commit_transaction_id().unwrap();

    type_keys(&mut editor, "ityped").await;
    let typed = editor.current_buffer().contents();
    let refused = editor
        .undo_plugin_document_transaction(&mut frame, &mut runtime, "mark", None, &id)
        .await
        .unwrap_err();
    assert!(refused.to_string().contains("no longer"), "{refused}");
    assert_eq!(editor.current_buffer().contents(), typed);

    type_keys(&mut editor, "<Esc>ui").await;
    editor
        .undo_plugin_document_transaction(&mut frame, &mut runtime, "mark", None, &id)
        .await
        .unwrap();
    type_keys(&mut editor, "abc").await;
    editor.current_buffer().undo_history.validate().unwrap();
    type_keys(&mut editor, "<Esc>u").await;
    assert_eq!(editor.current_buffer().contents(), "text\n");
}

#[tokio::test]
async fn reverting_an_older_edit_counts_what_is_being_typed() {
    let mut editor = editor("file a.txt\n", (0, 0));
    editor.begin_transaction("plugin edit");
    let word = TextRange::new(TextPosition::new(0, 0), TextPosition::new(0, 4));
    editor.replace_range(word, "A");
    let id = editor.commit_transaction_id().unwrap();
    type_keys(&mut editor, "iA ").await;

    let mut frame = RenderBuffer::new(80, 24, &crate::theme::Style::default());
    editor
        .revert_transaction(&id, &mut frame, &mut Runtime::new())
        .await
        .unwrap();
    assert_eq!(editor.current_buffer().contents(), "A file a.txt\n");
    assert!(editor.is_insert());

    type_keys(&mut editor, "new <Esc>").await;
    assert_eq!(editor.current_buffer().contents(), "A new file a.txt\n");
    // The new text, the revert and the text before it are steps of their own.
    for expected in ["A file a.txt\n", "A A a.txt\n", "A a.txt\n", "file a.txt\n"] {
        type_keys(&mut editor, "u").await;
        assert_eq!(editor.current_buffer().contents(), expected);
    }
}

/// Reverts the newest change as `:AgentHistory` does.
async fn revert_newest(editor: &mut Editor) {
    let history = &editor.current_buffer().undo_history;
    let id = history.latest_transaction().unwrap().id.clone();
    let mut frame = RenderBuffer::new(80, 24, &crate::theme::Style::default());
    editor
        .revert_transaction(&id, &mut frame, &mut Runtime::new())
        .await
        .unwrap();
}

#[tokio::test]
async fn reverting_a_step_puts_deleted_letters_back_in_order() {
    for (text, cursor, keys) in [
        ("xyfoo\n", (0, 2), "i<BS><BS><Esc>"),
        ("wxyzfoo\n", (0, 3), "i<BS><Del><BS><Del><Esc>"),
        ("xyfoo\n", (0, 2), "i<BS><BS>new<Esc>"),
        ("xyfoo\n", (0, 2), "i<BS>a<BS><BS>b<Esc>"),
        ("one two three\n", (0, 4), "cwnew<Esc>"),
        ("one\ntwo\n", (1, 1), "i<BS><BS><BS>z<CR><Esc>"),
    ] {
        let mut editor = editor(text, cursor);
        type_keys(&mut editor, keys).await;
        assert_ne!(editor.current_buffer().contents(), text, "{keys}");
        revert_newest(&mut editor).await;
        assert_eq!(editor.current_buffer().contents(), text, "{keys}");
    }
}

#[tokio::test]
async fn enter_in_a_snippet_keeps_the_other_placeholders() {
    for (keys, expected) in [
        ("<CR><Tab>b", "head f(|, b)"),
        ("<CR>a<Tab>b", "head f(|a, b)"),
        ("<CR><Tab><CR>b", "head f(|, |b)"),
        ("<CR><Tab><Tab>b", "head f(|, two)b"),
    ] {
        let mut editor = editor("head \n", (0, 5));
        type_keys(&mut editor, "a").await;
        let snippet = crate::editor::snippet::parse_snippet("f(${1:one}, ${2:two})$0");
        let start = TextPosition::new(0, 5);
        editor.move_to_insert_text_position(start);
        editor.replace_range(TextRange::insertion(start), &snippet.text);
        editor.activate_snippet_session(start, &snippet);
        editor.move_to_insert_text_position(TextPosition::new(0, 7));
        type_keys(&mut editor, keys).await;
        assert_eq!(outcome(&editor).0, expected, "{keys}");
    }
}

#[tokio::test]
async fn ctrl_u_after_changing_the_file_deletes_only_what_was_typed_there() {
    let mut editor = editor("first line\n", (0, 5));
    let mut other = Buffer::new(None, "older words\n".into());
    other.pos = (6, 0);
    editor.buffer_manager.push_buffer(other);
    let next = KeyAction::Single(Action::NextBuffer);
    editor.config.keys.insert.insert("Ctrl-n".into(), next);
    type_keys(&mut editor, "iab<C-n>").await;
    assert_eq!(outcome(&editor), ("older words".into(), (0, 6)));
    type_keys(&mut editor, "new<C-u>").await;
    assert_eq!(outcome(&editor).0, "older words");
}

#[tokio::test]
async fn dot_does_not_repeat_the_answer_to_a_substitution() {
    for answer in ["a", "l", "y"] {
        let mut editor = editor("abe\ncd\nxyz\n", (1, 0));
        type_keys(&mut editor, "xk:s/e//c<CR>").await;
        type_keys(&mut editor, answer).await;
        let text = editor.current_buffer().contents();
        type_keys(&mut editor, "j0.").await;
        assert!(editor.is_normal(), "{answer}");
        assert_ne!(editor.current_buffer().contents(), text, "{answer}");
        assert_eq!(outcome(&editor).0.split('|').nth(1), Some(""), "{answer}");
    }
}
