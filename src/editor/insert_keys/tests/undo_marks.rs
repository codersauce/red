//! Marks and the last selection when changes are undone and redone.

use super::outside_marks::{apply, lines_of, By, Random};
use super::*;

const LINES: &str = "one\ntwo\nthree\nfour\nfive";

/// The line and character of each mark, both starting at one. `-` stands for a line that is gone.
fn places(editor: &Editor, marks: &str) -> String {
    marks
        .chars()
        .map(|mark| {
            let place = editor.named_mark(mark).map(|anchor| {
                let at = editor.marked_position(anchor.char_index);
                if at != anchor.fallback {
                    return "-".to_string();
                }
                format!("{}:{}", at.line + 1, at.character + 1)
            });
            format!("{mark}{}", place.unwrap_or_default())
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[tokio::test]
async fn marks_return_to_deleted_lines_as_in_neovim() {
    // The text, the keys, and where the marks are in Neovim after them.
    #[rustfmt::skip]
    let cases = [
        (LINES, "jlmaddu", "a2:2"),
        (LINES, "jlmaddu<C-r>u", "a2:2"),
        (LINES, "jlmaddjddkddjxuuuu", "a2:2"),
        (LINES, "jlmajmbkdju<C-r>u", "a2:2 b3:2"),
        (LINES, "jlmaggdGu", "a2:2"),
        (LINES, "jlmaccnew<Esc>u", "a2:2"),
        (LINES, "jlmaggVGcnew<Esc>u", "a2:2"),
        (LINES, "jlma:2,3d<CR>u", "a2:2"),
        (LINES, "GmaggddjddggddGdduuuu", "a5:1"),
        // All changes of a macro are one step.
        (LINES, "llmaqqxddquu@qu", "a1:3"),
        (LINES, "jmaggqqxddxquuu@qu", "a2:1"),
        // What was marked in a new line returns with that line.
        (LINES, "jonew<Esc>mau<C-r>", "a3:3"),
        (LINES, "jonew<Esc>mauu<C-r><C-r>", "a3:3"),
        // The last selection, too.
        (LINES, "jVjdu", "<2:1"),
        (LINES, "jVjdu<C-r>u", "<2:1"),
        (LINES, "jVj<Esc>ggdGu", "<2:1"),
        (LINES, "jlvjl<Esc>ggdGu", "<2:2 >3:3"),
        (LINES, "jlvjldu", "<2:2 >3:3"),
        (LINES, "jl<C-v>jldu", "<2:2 >3:3"),
        ("one two three", "wve<Esc>0dwu", "<1:5 >1:7"),
        ("one two three", "wve<Esc>0Du", "<1:5 >1:7"),
        ("one two three", "wvey$bcwx<Esc>u", "<1:5 >1:7"),
    ];
    let mut wrong = Vec::new();
    for (text, keys, expected) in cases {
        for ending in ["", "\n", "\r\n"] {
            let text = text.replace('\n', if ending == "\r\n" { "\r\n" } else { "\n" });
            let mut editor = editor(&format!("{text}{ending}"), (0, 0));
            type_keys(&mut editor, keys).await;
            let marks: String = expected.split(' ').map(|mark| &mark[..1]).collect();
            let found = places(&editor, &marks);
            if found != expected {
                wrong.push(format!("{keys} {ending:?}: {found}, not {expected}"));
            }
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[tokio::test]
async fn a_range_covers_the_selected_lines_again_after_undo() {
    let mut wrong = Vec::new();
    for by in [By::Lines, By::ServerLines, By::ServerText, By::Inline] {
        for after in [
            "one\nfive\n",
            "one\ntwo\nfive\n",
            "one\n",
            "new\n",
            "one\n2\n3\nfive\n",
        ] {
            for keys in ["u", "u<C-r>u", "ggOx<Esc>uu", "Gddggxuuu"] {
                let mut editor = editor(&format!("{LINES}\n"), (0, 0));
                type_keys(&mut editor, "jlmajVj<Esc>").await;
                apply(&mut editor, by, after);
                type_keys(&mut editor, keys).await;
                let marks = places(&editor, "a<");
                type_keys(&mut editor, ":'<lt>,'>s/^/>/<CR>gvy").await;
                let (left, _) = outcome(&editor);
                let taken = editor
                    .registers
                    .get(&DEFAULT_REGISTER)
                    .unwrap()
                    .text
                    .clone();
                let found = (marks.as_str(), left.as_str(), taken.as_str());
                let expected = ("a2:2 <3:2", "one|two|>three|>four|five", ">three\n>four\n");
                if found != expected {
                    wrong.push(format!("{by:?} {after:?} {keys}: {found:?}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[tokio::test]
async fn a_range_covers_only_the_selected_lines_after_own_changes_are_undone() {
    for (keys, expected) in [
        ("jjVd<Esc>u", "one|two|>three|four|five"),
        ("jjjVjd<Esc>u", "one|two|three|>four|>five"),
        ("Vj<Esc>kddu", ">one|>two|three|four|five"),
        ("jjjVjdonew<Esc>uu", "one|two|three|>four|>five"),
        ("jVjgJu", "one|>two|>three|four|five"),
        ("jVjJu", "one|>two|>three|four|five"),
        ("jVjcnew<Esc>u", "one|>two|>three|four|five"),
    ] {
        for ending in ["", "\n"] {
            let mut editor = editor(&format!("{LINES}{ending}"), (0, 0));
            type_keys(&mut editor, keys).await;
            type_keys(&mut editor, ":'<lt>,'>s/^/>/<CR>").await;
            assert_eq!(outcome(&editor).0, expected, "{keys} {ending:?}");
        }
    }
}

#[tokio::test]
async fn undo_leaves_what_was_marked_after_the_change() {
    // Neovim puts these back to where they were before the change.
    for (keys, marks, expected) in [
        ("jlmaddGmau", "a", "a5:1"),
        ("jlmaddGmau<C-r>u", "a", "a5:1"),
        ("jlmaGddggmau", "a", "a1:1"),
        ("jlmAddGmAu", "A", "A5:1"),
        ("jVjdGV<Esc>u", "<", "<5:1"),
        ("jonew<Esc>mauGma<C-r>", "a", "a6:1"),
    ] {
        let mut editor = editor(&format!("{LINES}\n"), (0, 0));
        type_keys(&mut editor, keys).await;
        assert_eq!(places(&editor, marks), expected, "{keys}");
    }
}

/// Every mark with its place.
fn all_places(editor: &Editor) -> Vec<(u64, usize, TextPosition)> {
    let mut places: Vec<_> = editor
        .marks()
        .map(|mark| (mark.id, mark.char_index, mark.fallback))
        .collect();
    places.sort_by_key(|place| place.0);
    places
}

#[tokio::test]
async fn undo_and_redo_put_every_mark_back_at_random() {
    const EDITS: [&str; 20] = [
        "dd",
        "2dd",
        "dw",
        "D",
        "x",
        "J",
        "gJ",
        "p",
        "P",
        "yyp",
        "onew<Esc>",
        "Onew<Esc>",
        "cwnew<Esc>",
        "ccnew<Esc>",
        "Vjd",
        "vjd",
        "<C-v>jd",
        ":%s/e/xy/g<CR>",
        ">>",
        "ggdG",
    ];
    let mut wrong = Vec::new();
    for seed in 1..=20u64 {
        let mut random = Random::new(seed);
        let ending = ["", "\n", "\r\n"][random.below(3)];
        let lines = ["one two", "three", "", "  four five", "six", "seven"];
        let separator = if ending.is_empty() { "\n" } else { ending };
        let mut editor = editor(&format!("{}{ending}", lines.join(separator)), (0, 0));
        for mark in ["ma", "mb", "mc", "mA", "vjl<Esc>"] {
            let (down, right) = ("j".repeat(random.below(6)), "l".repeat(random.below(6)));
            type_keys(&mut editor, &format!("gg0{down}{right}{mark}")).await;
        }
        // The steps and what was there after each of them.
        let state = |editor: &Editor| (editor.current_buffer().contents(), all_places(editor));
        let mut states = vec![state(&editor)];
        let mut steps = Vec::new();
        for _ in 0..8 {
            let nodes = editor.current_buffer().undo_history.node_count();
            let step = if random.below(4) == 0 {
                let mut lines = lines_of(&editor);
                for _ in 0..=random.below(3) {
                    let at = random.below(lines.len() + 1);
                    match random.below(3) {
                        0 => lines.insert(at, format!("new{at}")),
                        1 if at < lines.len() => drop(lines.remove(at)),
                        _ => lines
                            .iter_mut()
                            .skip(at)
                            .take(1)
                            .for_each(|line| line.push('+')),
                    }
                }
                let ways = [By::Lines, By::ServerLines, By::ServerText, By::Inline];
                let by = ways[random.below(4)];
                apply(&mut editor, by, &(lines.join(separator) + ending));
                format!("{by:?}")
            } else {
                let keys = EDITS[random.below(EDITS.len())];
                let place = format!("gg{}", "j".repeat(random.below(6)));
                type_keys(&mut editor, &format!("{place}{keys}")).await;
                keys.to_string()
            };
            let added = editor.current_buffer().undo_history.node_count() - nodes;
            assert!(added <= 1, "{step} takes {added} steps");
            if added == 1 {
                states.push(state(&editor));
                steps.push(step);
            }
        }
        let count = steps.len();
        let there_and_back = (0..count).rev().chain(1..=count).chain((0..count).rev());
        let mut at = count;
        for next in there_and_back {
            let keys = if next < at { "u" } else { "<C-r>" };
            at = next;
            type_keys(&mut editor, keys).await;
            let (text, mut found) = state(&editor);
            let (expected_text, mut expected) = states[at].clone();
            // A later selection has taken the place of an earlier one, and stays.
            let ids = |places: &[(u64, usize, TextPosition)]| -> Vec<_> {
                places.iter().map(|place| place.0).collect()
            };
            let (now, then) = (ids(&found), ids(&expected));
            found.retain(|place| then.contains(&place.0));
            expected.retain(|place| now.contains(&place.0));
            if (&text, &found) != (&expected_text, &expected) {
                let steps = &steps;
                wrong.push(format!(
                    "{seed} {steps:?}: {keys} to {at}\n  {found:?}\n  {expected:?}\n  {text:?}"
                ));
                break;
            }
        }
    }
    assert!(wrong.is_empty(), "{}\n{}", wrong.len(), wrong.join("\n"));
}

#[tokio::test]
async fn a_step_remembers_only_the_marks_in_its_text() {
    let mut editor = editor("one\ntwo\nthree\n", (0, 0));
    type_keys(&mut editor, "majmbVj<Esc>").await;
    let saved = |editor: &Editor| editor.current_buffer().undo_history.saved_marks();
    // Nothing is marked in the first line after its first character.
    type_keys(&mut editor, "gg").await;
    for _ in 0..20 {
        type_keys(&mut editor, "Anew<Esc>x").await;
    }
    assert_eq!(saved(&editor), 0);
    // `b` and the start of the selection are at the place that every step replaces.
    type_keys(&mut editor, "j0").await;
    for _ in 0..20 {
        type_keys(&mut editor, "rx").await;
        type_keys(&mut editor, "ry").await;
    }
    assert_eq!(saved(&editor), 80);
    for _ in 0..3 {
        type_keys(&mut editor, &"u".repeat(40)).await;
        assert_eq!(saved(&editor), 80);
        type_keys(&mut editor, &"<C-r>".repeat(40)).await;
        assert_eq!(saved(&editor), 80);
    }
}
