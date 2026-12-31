//! What windows show after something else than the user edits the file.

use super::outside::{change_on_disk, editor_on_disk};
use super::outside_marks::{apply, By};
use super::*;

const WAYS: [By; 3] = [By::Lines, By::ServerLines, By::ServerText];

fn long(text: &str) -> String {
    (0..60).fold(text.to_string(), |text, row| format!("{text}line {row}\n"))
}

/// Splits the window, so that two windows show the file at the same place.
async fn split(editor: &mut Editor) {
    let mut frame = RenderBuffer::new(80, 24, &crate::theme::Style::default());
    editor
        .execute(&Action::SplitVertical, &mut frame, &mut Runtime::new())
        .await
        .unwrap();
}

/// The first line that each window shows on screen.
fn tops(editor: &mut Editor) -> Vec<usize> {
    let mut frame = RenderBuffer::new(80, 24, &crate::theme::Style::default());
    editor.render(&mut frame).unwrap();
    let windows = editor.window_manager.windows();
    windows.into_iter().map(|window| window.vtop).collect()
}

#[tokio::test]
async fn a_window_at_the_top_stays_there() {
    let before = "a\nb\nc\nd\n";
    for after in [
        "c\nb\na\nd\n",
        "b\na\nc\nd\n",
        "new\na\nb\nc\nd\n",
        "B\nC\na\nd\n",
    ] {
        for text in [str::to_string, long] {
            let (before, after) = (text(before), text(after));
            for (wrap, keys) in [
                (true, "jjj"),
                (true, "jjji"),
                (true, "jjjV"),
                (false, "jjj"),
            ] {
                for by in WAYS {
                    let mut editor = editor(&before, (0, 0));
                    editor.window_mut().wrap = wrap;
                    split(&mut editor).await;
                    type_keys(&mut editor, keys).await;
                    apply(&mut editor, by, &after);
                    assert_eq!(
                        tops(&mut editor),
                        [0, 0],
                        "{after:.12?} {wrap} {keys} {by:?}"
                    );
                }
                let (_directory, mut editor) = editor_on_disk(&before).await;
                editor.window_mut().wrap = wrap;
                split(&mut editor).await;
                type_keys(&mut editor, keys).await;
                change_on_disk(&mut editor, &after).await;
                assert_eq!(
                    tops(&mut editor),
                    [0, 0],
                    "{after:.12?} {wrap} {keys} on disk"
                );
            }
        }
    }
}

#[tokio::test]
async fn a_window_further_down_keeps_its_text() {
    let before = long("a\nb\nc\nd\n");
    for after in [
        "c\nb\na\nd\n",
        "new\na\nb\nc\nd\n",
        "d\n",
        "B 1\nB 2\nB 3\nB 4\nB 5\n",
    ] {
        let after = long(after);
        for wrap in [true, false] {
            for keys in ["", "i", "V"] {
                for by in WAYS {
                    let mut editor = editor(&before, (30, 0));
                    editor.window_mut().wrap = wrap;
                    let top = tops(&mut editor)[0];
                    assert!(top > 4);
                    let shown = editor.current_buffer().get(top).unwrap();
                    split(&mut editor).await;
                    assert_eq!(tops(&mut editor), [top, top]);
                    type_keys(&mut editor, keys).await;
                    apply(&mut editor, by, &after);
                    for top in tops(&mut editor) {
                        let line = editor.current_buffer().get(top).unwrap();
                        assert_eq!(line, shown, "{after:.12?} {wrap} {keys} {by:?}");
                    }
                }
            }
        }
    }
}

#[tokio::test]
async fn a_window_scrolls_down_only_if_a_long_line_hides_the_cursor() {
    let mut scrolled = [0, 0];
    for length in [20, 900, 1_400, 1_600] {
        let before = format!("a\n{}\nc\n", "x".repeat(length));
        for place in [(1, 0), (1, length / 2), (1, length - 1), (2, 0)] {
            for added in [1, 2, 5, 30] {
                for by in WAYS {
                    let mut editor = editor(&before, place);
                    if tops(&mut editor) != [0] || editor.window().skipcol > 0 {
                        continue;
                    }
                    let after = "new\n".repeat(added) + &before;
                    apply(&mut editor, by, &after);
                    let top = tops(&mut editor)[0];
                    let line = place.0 + added;
                    let note = format!("{length} {place:?} {added} {by:?}");
                    assert_eq!(editor.cursor_text_position().line, line, "{note}");
                    if top > 0 || editor.window().skipcol > 0 {
                        // The margin around the cursor can scroll a little earlier.
                        scrolled[1] += 1;
                        let window = editor.view_from_start(editor.window());
                        let rows = window.map(|window| {
                            let layout = editor.layout_for_window(&window);
                            let mut rows = layout.rows.iter();
                            rows.rfind(|row| row.line == line).unwrap().row
                        });
                        assert!(rows.is_none_or(|row| row + 3 >= editor.vheight()), "{note}");
                    } else {
                        scrolled[0] += 1;
                    }
                    let top = editor.window().vtop;
                    assert!(editor.cursor_visible_from(top, line) || editor.window().skipcol > 0);
                }
            }
        }
    }
    assert!(scrolled.iter().all(|count| *count > 20), "{scrolled:?}");
}
