//! Marks and the last selection while something else than the user edits the file.

use super::outside::{apply_from_server, change_on_disk, editor_on_disk, look_at_disk, SPLIT};
use super::*;

/// Lines that can be told apart, with some that cannot.
fn line(number: usize) -> String {
    format!(
        "{}item{number} = {}",
        " ".repeat(number % 3 * 2),
        number * 7
    )
}

fn text(lines: &[String], ending: &str) -> String {
    lines.join("\n") + ending
}

/// Whether `:'<,'>` counts the line of this mark as gone.
fn is_gone(editor: &Editor, mark: char) -> bool {
    let anchor = editor.named_mark(mark).unwrap();
    let position = editor.marked_position(anchor.char_index);
    matches!(mark, '<' | '>') && anchor.fallback.line > position.line
}

pub(super) struct Random(u64);

impl Random {
    pub(super) fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15))
    }

    pub(super) fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % limit
    }
}

/// The name in a line, which stays the same when its indentation or value changes.
fn name(line: &str) -> &str {
    line.trim_start().split(' ').next().unwrap()
}

pub(super) fn lines_of(editor: &Editor) -> Vec<String> {
    let contents = editor.current_buffer().contents();
    contents.lines().map(str::to_string).collect()
}

/// The line that `mark` leads to, or `None` if there is no such line.
fn marked(editor: &Editor, mark: char) -> Option<String> {
    let anchor = editor.named_mark(mark).unwrap();
    let position = editor.marked_position(anchor.char_index);
    lines_of(editor).get(position.line).cloned()
}

#[derive(Debug, Clone, Copy)]
pub(super) enum By {
    /// A reload, a formatter or an agent.
    Lines,
    /// A server that names each changed line.
    ServerLines,
    /// A server that sends the whole text.
    ServerText,
    /// An agent's inline change of a few lines.
    Inline,
}

/// Applies `after` in the way that `by` does.
pub(super) fn apply(editor: &mut Editor, by: By, after: &str) {
    let before = editor.current_buffer().contents();
    let hunks = crate::editing::line_hunks(&before, after);
    match by {
        By::Lines => {
            editor.begin_transaction("outside");
            editor.replace_reloaded_contents(after);
            let cursor = editor.cursor_snapshot();
            editor.commit_transaction(cursor);
        }
        By::ServerText => {
            apply_from_server(editor, &[(0, before.chars().count(), after)]);
        }
        By::ServerLines => {
            let edits: Vec<_> = hunks
                .iter()
                .map(|hunk| {
                    (
                        hunk.old_chars.start,
                        hunk.old_chars.end,
                        hunk.new_text.as_str(),
                    )
                })
                .collect();
            apply_from_server(editor, &edits);
        }
        By::Inline => {
            let (Some(first), Some(last)) = (hunks.first(), hunks.last()) else {
                return;
            };
            let (start, end) = (first.old_chars.start, last.old_chars.end);
            let tail = before.chars().count() - end;
            let new = after.chars().count() - tail;
            let new: String = after.chars().skip(start).take(new - start).collect();
            let buffer = editor.current_buffer();
            let range = TextRange::new(
                buffer.char_idx_to_position(start),
                buffer.char_idx_to_position(end),
            );
            editor.begin_transaction("inline");
            editor.replace_range(range, &new);
            let cursor = editor.cursor_snapshot();
            editor.commit_transaction(cursor);
        }
    }
    assert_eq!(editor.current_buffer().contents(), after);
}

#[tokio::test]
async fn marks_stay_on_their_lines_at_random() {
    let mut wrong: std::collections::BTreeMap<String, (usize, String)> = Default::default();
    for seed in 1..=60u64 {
        let mut random = Random::new(seed);
        let mut next = 1 + random.below(12);
        let lines: Vec<_> = (0..next).map(line).collect();
        let ending = ["\n", ""][random.below(2)];
        let mut editor = editor(&text(&lines, ending), (0, 0));

        let count = lines.len();
        let (first, last) = (random.below(count), random.below(count));
        editor.move_to_text_position(TextPosition::new(first.min(last), 0));
        let keys = ["V", "v"][random.below(2)];
        type_keys(&mut editor, keys).await;
        for _ in first.min(last)..first.max(last) {
            type_keys(&mut editor, "j").await;
        }
        type_keys(&mut editor, "<Esc>").await;
        for (mark, line) in ('a'..='z').zip(&lines) {
            let column = random.below(line.chars().count());
            let row = mark as usize - 'a' as usize;
            editor.move_to_text_position(TextPosition::new(row, column));
            editor.set_named_mark(mark);
        }
        let marks: Vec<char> = ('a'..='z').take(count).chain(['<', '>']).collect();
        // The name of the line, and its text while no change has touched it.
        let mut expected: Vec<_> = marks
            .iter()
            .map(|mark| marked(&editor, *mark).unwrap())
            .map(|line| (Some(name(&line).to_string()), Some(line)))
            .collect();

        for _ in 0..3 {
            let before = editor.current_buffer().contents();
            let mut lines = lines_of(&editor);
            let every = random.below(5) == 0;
            for _ in 0..1 + random.below(3) {
                let at = random.below(lines.len() + 1);
                match random.below(4) {
                    0 => {
                        lines.insert(at, line(next));
                        next += 1;
                    }
                    1 if lines.len() > 1 && at < lines.len() => {
                        lines.remove(at);
                    }
                    2 if at < lines.len() => lines[at] = format!("  {}", lines[at]),
                    3 if at < lines.len() => lines[at] = lines[at].trim_start().to_string(),
                    _ => {}
                }
            }
            if every {
                lines.iter_mut().for_each(|line| line.insert(0, '\t'));
            }
            if random.below(2) == 0 {
                // Rewrites lines next to each other. Some go in between and others come.
                let from = random.below(lines.len());
                let count = 1 + random.below(lines.len() - from);
                let mut block = Vec::new();
                for old in lines.drain(from..from + count) {
                    if random.below(4) == 0 {
                        block.push(line(next));
                        next += 1;
                    }
                    if random.below(5) > 0 {
                        block.push(match random.below(3) {
                            0 => format!("{old} + 1"),
                            1 => old.replace(" = ", " = new "),
                            _ => format!("  {old};"),
                        });
                    }
                }
                lines.splice(from..from, block);
                if lines.is_empty() {
                    lines.push(line(next));
                    next += 1;
                }
            }
            let after = text(&lines, ["\n", ""][random.below(2)]);
            let by = [By::Lines, By::ServerLines, By::ServerText, By::Inline][random.below(4)];
            let row = random.below(lines_of(&editor).len());
            editor.move_to_text_position(TextPosition::new(row, 0));
            let at = lines_of(&editor)[row].clone();
            apply(&mut editor, by, &after);
            if !matches!(by, By::Inline) && lines.iter().any(|line| name(line) == name(&at)) {
                let now = editor.cursor_text_position().line;
                if name(&lines[now]) != name(&at) {
                    let example = format!("seed {seed}: {at}\n  {before:?}\n  {after:?}");
                    let key = format!("{by:?} cursor off its line");
                    wrong.entry(key).or_insert((0, example)).0 += 1;
                }
            }
            for step in ["", "u", "<C-r>", "u", "<C-r>"] {
                if before == after {
                    break;
                }
                type_keys(&mut editor, step).await;
                let now = lines_of(&editor);
                let want = if step == "u" { &before } else { &after };
                assert_eq!(&editor.current_buffer().contents(), want, "seed {seed}");
                for (mark, (name_then, line_then)) in marks.iter().zip(&mut expected) {
                    let found = marked(&editor, *mark);
                    let kind = match mark {
                        '<' | '>' => *mark,
                        _ => 'a',
                    };
                    if !line_then.as_ref().is_some_and(|line| now.contains(line)) {
                        *line_then = None;
                    }
                    if !name_then
                        .as_ref()
                        .is_some_and(|then| now.iter().any(|line| name(line) == then))
                    {
                        *name_then = None;
                    }
                    let mut note = |what: &str| {
                        let key = format!("{by:?} {kind} {step:6} {what}");
                        let example = format!(
                            "seed {seed}: {mark} on {found:?}, not {name_then:?}\n  {before:?}\n  {after:?}"
                        );
                        wrong.entry(key).or_insert((0, example)).0 += 1;
                    };
                    if found.is_none() {
                        note("beyond the end");
                    }
                    if name_then.is_some() && is_gone(&editor, *mark) {
                        note("counts as gone");
                    }
                    if line_then.is_some() && found != *line_then {
                        note("off an unchanged line");
                    } else if name_then.is_some()
                        && found.as_deref().map(name) != name_then.as_deref()
                    {
                        note("off a rewritten line");
                    }
                }
            }
            // Start again from where the marks are now.
            expected = marks
                .iter()
                .map(|mark| {
                    // The lines of the selection are gone, and with them its place.
                    marked(&editor, *mark).filter(|_| !is_gone(&editor, *mark))
                })
                .map(|line| (line.as_deref().map(|line| name(line).to_string()), line))
                .collect();
        }
    }
    let report: Vec<_> = wrong
        .iter()
        .map(|(key, (count, example))| format!("{count:5} {key}\n      {example}"))
        .collect();
    assert!(report.is_empty(), "\n{}", report.join("\n"));
}

#[tokio::test]
async fn a_file_that_is_emptied_and_written_again_keeps_the_places() {
    let lines: Vec<_> = (0..9).map(line).collect();
    let all = text(&lines, "\n");
    let (_directory, mut editor) = editor_on_disk(&all).await;
    type_keys(&mut editor, "jjVj<Esc>jjma").await;
    let marks = ['a', '<', '>'];
    let before = marks.map(|mark| marked(&editor, mark));
    let cursor = editor.cursor_text_position();
    let path = editor.current_buffer().file.clone().unwrap();
    look_at_disk(&mut editor).await;
    std::fs::write(&path, "").unwrap();
    look_at_disk(&mut editor).await;
    look_at_disk(&mut editor).await;
    change_on_disk(&mut editor, &format!("above\n{all}")).await;
    let after = marks.map(|mark| marked(&editor, mark));
    let moved = TextPosition::new(cursor.line + 1, cursor.character);
    assert_eq!((after, editor.cursor_text_position()), (before, moved));

    // A file that stays empty is shown empty after a moment.
    std::fs::write(&path, "").unwrap();
    look_at_disk(&mut editor).await;
    assert_ne!(editor.current_buffer().contents(), "");
    editor.open_file_watcher.wait_for_emptied_files();
    look_at_disk(&mut editor).await;
    assert_eq!(editor.current_buffer().contents(), "");
}

#[tokio::test]
async fn typing_goes_on_at_the_end_when_every_line_changes() {
    let lines: Vec<_> = (0..300).map(line).collect();
    let indented: Vec<_> = lines.iter().map(|line| format!("\t{line}")).collect();
    let mut wrong = Vec::new();
    for by in [By::Lines, By::ServerLines, By::ServerText] {
        for typed in ["", "x", "\n"] {
            let mut editor = editor(&text(&lines, ""), (299, 0));
            type_keys(&mut editor, "A").await;
            type_keys(&mut editor, &typed.replace('\n', "<CR>")).await;
            let before = editor.current_buffer().contents();
            let ending = &before[text(&lines, "").len()..];
            let after = text(&indented, ending);
            apply(&mut editor, by, &after);
            type_keys(&mut editor, "YZ").await;
            if editor.current_buffer().contents().trim_end() != format!("{after}YZ").trim_end() {
                wrong.push(format!(
                    "{by:?} {typed:?} {:?}",
                    editor.cursor_text_position()
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[tokio::test]
async fn the_last_selection_reaches_a_line_that_lost_its_indentation() {
    let mut wrong = Vec::new();
    for by in [By::Lines, By::ServerLines, By::ServerText, By::Inline] {
        let mut editor = editor("a\n    b\n    c\nd\n", (1, 0));
        type_keys(&mut editor, "Vj<Esc>").await;
        apply(&mut editor, by, "a\n    b\nc\nd\n");
        type_keys(&mut editor, ":'<lt>,'>s/^/>/<CR>").await;
        let (left, _) = outcome(&editor);
        if left != "a|>    b|>c|d" {
            wrong.push(format!("{by:?} {left}"));
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[tokio::test]
async fn places_in_deleted_lines_at_the_end_lead_to_a_line() {
    let mut wrong = Vec::new();
    for by in [By::Lines, By::ServerLines, By::ServerText, By::Inline] {
        for ending in ["\n", ""] {
            for (keys, expected) in [
                ("'aix<Esc>", "a|xb"),
                // The selected lines are gone, and `b` was never selected.
                (":'<lt>,'>s/^/>/<CR>", "a|b"),
                ("gvd", "a"),
            ] {
                let mut editor = editor("a\nb\nc\nd\n", (3, 0));
                type_keys(&mut editor, "makVj<Esc>").await;
                apply(&mut editor, by, &format!("a\nb{ending}"));
                type_keys(&mut editor, keys).await;
                let (left, cursor) = outcome(&editor);
                if left != expected {
                    wrong.push(format!("{by:?} {ending:?} {keys}: {left} {cursor:?}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[tokio::test]
async fn marks_stay_on_their_lines_when_the_one_above_is_split() {
    let (before, after) = SPLIT;
    for by in [By::Lines, By::ServerLines, By::ServerText, By::Inline] {
        let mut editor = editor(before, (0, 0));
        type_keys(&mut editor, "majmbjmcjmdjmegg").await;
        apply(&mut editor, by, after);
        for step in ["", "u", "<C-r>"] {
            type_keys(&mut editor, step).await;
            let lines: Vec<_> = ('a'..='e')
                .map(|mark| marked(&editor, mark).unwrap())
                .map(|line| line.chars().take(7).collect::<String>())
                .collect();
            let expected = ["head", "let a =", "let b =", "let c =", "tail"];
            assert_eq!(lines, expected, "{by:?} {step}");
        }
    }
}

#[tokio::test]
async fn a_range_covers_the_selected_lines_that_are_left() {
    for by in [By::Lines, By::ServerLines, By::ServerText, By::Inline] {
        for (keys, after, expected) in [
            ("jVjj", "a\nb\n", "a|>b"),
            ("jVj", "a\nc\nd\n", "a|>c|d"),
            ("GV", "a\nb\nc\n", "a|b|c"),
            ("GV", "a\nb\nc\nd\ne\n", "a|b|c|>d|e"),
        ] {
            let mut editor = editor("a\nb\nc\nd\n", (0, 0));
            type_keys(&mut editor, keys).await;
            type_keys(&mut editor, "<Esc>").await;
            apply(&mut editor, by, after);
            type_keys(&mut editor, ":'<lt>,'>s/^/>/<CR>").await;
            assert_eq!(outcome(&editor).0, expected, "{by:?} {keys}");
        }
    }
}

#[tokio::test]
async fn a_range_covers_a_selected_line_that_only_lost_its_end() {
    // The text, the keys, and what is left after `>` was put before the selected lines.
    #[rustfmt::skip]
    let typed = [
        ("one two", "wved", ">one "),
        ("a\none two", "jwved", "a|>one "),
        ("a\none two", "jwvec<Esc>", "a|>one "),
        ("a\none two\nb c", "jwvG$d", "a|>one "),
        // This line is gone, also after one more change.
        ("a\nb\nc", "jjVd", "a|b"),
        ("a\nb\nc", "jjVdggAx<Esc>", "ax|b"),
        ("a\nb\nc", "jjVdAx<Esc>", "a|bx"),
        // The selected lines are one line now.
        ("a\nb\nc\nd\ne", "jVjgJ", "a|>bc|d|e"),
        ("a\nb\nc\nd\ne", "jvjgJ", "a|>bc|d|e"),
        ("a\nb\nc\nd\ne", "j<C-v>jgJ", "a|>bc|d|e"),
        ("a\nb\nc\nd\ne", "jVjJ", "a|>b c|d|e"),
        ("a\n\nc\nd", "jV<Esc>kJ", ">a|c|d"),
        ("a\n\nc\nd", "jVj<Esc>ggJ", ">a|>c|d"),
    ];
    let mut wrong = Vec::new();
    for (text, keys, expected) in typed {
        for ending in ["", "\n"] {
            let mut editor = editor(&format!("{text}{ending}"), (0, 0));
            type_keys(&mut editor, keys).await;
            type_keys(&mut editor, ":'<lt>,'>s/^/>/<CR>").await;
            let (left, _) = outcome(&editor);
            if left != expected {
                wrong.push(format!("{keys} {ending:?}: {left}, not {expected}"));
            }
        }
    }

    for by in [By::Lines, By::ServerLines, By::ServerText, By::Inline] {
        for (keys, after, expected) in [
            ("jwwV", "a\none two", "a|>one two"),
            ("j$v", "a\none two", "a|>one two"),
            ("jwwV", "new\na\n  one two", "new|a|>  one two"),
            ("jwwV", "one two", ">one two"),
            ("jwwV", "a", "a"),
            ("jwwV", "ax", "ax"),
        ] {
            let mut editor = editor("a\none two three", (0, 0));
            type_keys(&mut editor, &format!("{keys}<Esc>")).await;
            apply(&mut editor, by, after);
            type_keys(&mut editor, ":'<lt>,'>s/^/>/<CR>").await;
            let (left, _) = outcome(&editor);
            if left != expected {
                wrong.push(format!("{by:?} {keys} {after:?}: {left}, not {expected}"));
            }
        }
    }

    // Each line goes together with the line break before it.
    for (keys, removed, expected) in [
        ("jV", 1..2, "a|c|d|e"),
        ("jVj", 1..2, "a|>c|d|e"),
        ("jVj", 2..3, "a|>b|d|e"),
        ("jVj", 1..3, "a|d|e"),
        ("jVjj", 2..3, "a|>b|>d|e"),
        ("jjjVj", 4..5, "a|b|c|>d"),
        ("jjjVj", 3..5, "a|b|c"),
    ] {
        let mut editor = editor("a\nb\nc\nd\ne", (0, 0));
        type_keys(&mut editor, &format!("{keys}<Esc>")).await;
        editor.begin_transaction("remove");
        editor.replace_scalars(removed.start * 2 - 1, removed.end * 2 - 1, "");
        editor.commit_transaction(editor.cursor_snapshot());
        type_keys(&mut editor, ":'<lt>,'>s/^/>/<CR>").await;
        let (left, _) = outcome(&editor);
        if left != expected {
            wrong.push(format!("{keys} {removed:?}: {left}, not {expected}"));
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[tokio::test]
async fn places_stay_at_their_letters_when_lines_are_wrapped_or_joined() {
    let wrapped = "foo(\n    alpha,\n    beta,\n)\n";
    let chain = "let x = items\n    .iter()\n    .map(first)\n    .collect();\n";
    let nth_letter = |text: &str, nth: usize| {
        let letters = text.char_indices().filter(|(_, c)| c.is_alphanumeric());
        letters.map(|(at, _)| at).nth(nth)
    };
    let letters = |text: &str| -> String {
        let chars = text.chars();
        chars.filter(|c| c.is_alphanumeric() || *c == '~').collect()
    };
    let mut wrong = Vec::new();
    for (before, after) in [
        ("foo(alpha, beta)\n", wrapped),
        (wrapped, "foo(alpha, beta)\n"),
        ("let x = items.iter().map(first).collect();\n", chain),
        (
            "if ready { return value; }\n",
            "if ready {\n    return value;\n}\n",
        ),
        ("one two three\nfour five\n", "one two\nthree four\nfive\n"),
        ("abcd\n", "ab\ncd\n"),
    ] {
        let (before, after) = (
            format!("head\n{before}tail\n"),
            format!("head\n{after}tail\n"),
        );
        for by in [By::Lines, By::ServerText, By::Inline] {
            for nth in 0.. {
                let Some(at) = nth_letter(&before, nth) else {
                    break;
                };
                let mut editor = editor(&before, (0, 0));
                let place = editor.current_buffer().char_idx_to_position(at);
                editor.move_to_text_position(place);
                type_keys(&mut editor, "mav<Esc>i").await;
                let resume = editor.pause_edit_transaction();
                apply(&mut editor, by, &after);
                editor.resume_insert_transaction(resume);
                for mark in ['a', '<', '>'] {
                    let found = editor.named_mark(mark).unwrap().char_index;
                    if Some(found) != nth_letter(&after, nth) {
                        wrong.push(format!("{by:?} {mark} {after:?}: {:?}", &after[found..]));
                    }
                }
                if matches!(by, By::Inline) {
                    continue;
                }
                type_keys(&mut editor, "~").await;
                let mut expected = letters(&after);
                expected.insert(nth, '~');
                let typed = editor.current_buffer().contents();
                if letters(&typed) != expected {
                    wrong.push(format!("{by:?} typing: {typed:?}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}
