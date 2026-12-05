//! Align a unified diff document into side-by-side rows.
//!
//! Pairing follows hunk order. It does not search for similar lines. The
//! document's line indices stay unchanged so staging still addresses the
//! unified patch.

use super::{is_newline_marker, WorkspaceDocumentLine};

/// One screen row in the paired layout.
///
/// A spanning row (hunk header, patch metadata, or an unnumbered note) sets
/// `span` and leaves both cells empty. A context line uses the same document
/// index on both sides. A blank pad is `None`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PairedRow {
    pub left: Option<usize>,
    pub right: Option<usize>,
    pub span: Option<usize>,
}

impl PairedRow {
    fn span(index: usize) -> Self {
        Self {
            left: None,
            right: None,
            span: Some(index),
        }
    }

    fn cells(left: Option<usize>, right: Option<usize>) -> Self {
        Self {
            left,
            right,
            span: None,
        }
    }

    pub(super) fn min_line(self) -> Option<usize> {
        [self.span, self.left, self.right]
            .into_iter()
            .flatten()
            .min()
    }
}

pub(super) fn pair_visible(lines: &[WorkspaceDocumentLine], visible: &[usize]) -> Vec<PairedRow> {
    let mut rows = Vec::new();
    let mut seen_hunk = false;
    let mut body = Vec::new();
    for &index in visible {
        let Some(line) = lines.get(index) else {
            continue;
        };
        if !seen_hunk {
            rows.push(PairedRow::span(index));
            if line.kind == "hunk" {
                seen_hunk = true;
            }
            continue;
        }
        if is_span_line(line) {
            flush_body(&body, lines, &mut rows);
            body.clear();
            rows.push(PairedRow::span(index));
        } else {
            body.push(index);
        }
    }
    flush_body(&body, lines, &mut rows);
    rows
}

fn flush_body(indices: &[usize], lines: &[WorkspaceDocumentLine], rows: &mut Vec<PairedRow>) {
    let mut cursor = 0;
    while cursor < indices.len() {
        let index = indices[cursor];
        let Some(line) = lines.get(index) else {
            cursor += 1;
            continue;
        };
        if is_newline_marker(line) {
            let previous = cursor
                .checked_sub(1)
                .and_then(|previous| lines.get(indices[previous]));
            rows.push(marker_row(index, previous));
            cursor += 1;
            continue;
        }
        match line.kind.as_str() {
            "context" => {
                rows.push(PairedRow::cells(Some(index), Some(index)));
                cursor += 1;
            }
            "removed" | "added" => {
                let (removed, before_note) = take_run(indices, lines, &mut cursor, "removed");
                let (added, after_note) = take_run(indices, lines, &mut cursor, "added");
                let count = removed.len().max(added.len());
                for offset in 0..count {
                    rows.push(PairedRow::cells(
                        removed.get(offset).copied(),
                        added.get(offset).copied(),
                    ));
                }
                if before_note.is_some() || after_note.is_some() {
                    rows.push(PairedRow::cells(before_note, after_note));
                }
            }
            _ => {
                rows.push(PairedRow::span(index));
                cursor += 1;
            }
        }
    }
}

/// Git emits a final-newline notice after the last line of either side.
/// It annotates that run and does not interrupt replacement pairing.
fn take_run<'a>(
    indices: &'a [usize],
    lines: &[WorkspaceDocumentLine],
    cursor: &mut usize,
    kind: &str,
) -> (&'a [usize], Option<usize>) {
    let start = *cursor;
    while indices
        .get(*cursor)
        .is_some_and(|&index| lines[index].kind == kind)
    {
        *cursor += 1;
    }
    let run = &indices[start..*cursor];
    let marker = indices
        .get(*cursor)
        .copied()
        .filter(|&index| !run.is_empty() && is_newline_marker(&lines[index]));
    if marker.is_some() {
        *cursor += 1;
    }
    (run, marker)
}

fn marker_row(index: usize, previous: Option<&WorkspaceDocumentLine>) -> PairedRow {
    match previous.map(|line| line.kind.as_str()) {
        Some("context") => PairedRow::cells(Some(index), Some(index)),
        Some("removed") => PairedRow::cells(Some(index), None),
        Some("added") => PairedRow::cells(None, Some(index)),
        _ => PairedRow::span(index),
    }
}

fn is_span_line(line: &WorkspaceDocumentLine) -> bool {
    if is_newline_marker(line) {
        return false;
    }
    match line.kind.as_str() {
        "hunk" | "meta" => true,
        "context" => line.old_line.is_none() && line.new_line.is_none(),
        "added" | "removed" => false,
        _ => true,
    }
}

/// Column widths for a detail pane, including the one-column rule.
///
/// Each side must be at least 16 columns or the caller renders unified.
pub(super) fn paired_pane_widths(detail_width: usize) -> Option<(usize, usize)> {
    let left = detail_width.saturating_sub(1) / 2;
    let right = detail_width.saturating_sub(left).saturating_sub(1);
    (left >= 16 && right >= 16).then_some((left, right))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(
        kind: &str,
        text: &str,
        old_line: Option<usize>,
        new_line: Option<usize>,
    ) -> WorkspaceDocumentLine {
        WorkspaceDocumentLine {
            id: text.to_string(),
            text: text.to_string(),
            kind: kind.to_string(),
            old_line,
            new_line,
            ..WorkspaceDocumentLine::default()
        }
    }

    #[test]
    fn pairs_replacements_context_and_newline_markers_by_hunk_order() {
        let lines = vec![
            line("meta", "diff --git a/f b/f", None, None),
            line("hunk", "@@ -1,4 +1,4 @@", None, None),
            line("context", "keep", Some(1), Some(1)),
            line("removed", "old", Some(2), None),
            line("removed", "older", Some(3), None),
            line("added", "new", None, Some(2)),
            line("added", "extra", None, Some(3)),
            line("context", "tail", Some(4), Some(4)),
            line("meta", "\\ No newline at end of file", None, None),
            line("hunk", "@@ -8 +8 @@", None, None),
            line("added", "only new", None, Some(8)),
            line("meta", "\\ No newline at end of file", None, None),
            line("context", "… more lines", None, None),
        ];
        let visible: Vec<_> = (0..lines.len()).collect();
        let rows = pair_visible(&lines, &visible);

        assert_eq!(rows[0], PairedRow::span(0));
        assert_eq!(rows[1], PairedRow::span(1));
        assert_eq!(rows[2], PairedRow::cells(Some(2), Some(2)));
        assert_eq!(rows[3], PairedRow::cells(Some(3), Some(5)));
        assert_eq!(rows[4], PairedRow::cells(Some(4), Some(6)));
        assert_eq!(rows[5], PairedRow::cells(Some(7), Some(7)));
        assert_eq!(rows[6], PairedRow::cells(Some(8), Some(8)));
        assert_eq!(rows[7], PairedRow::span(9));
        assert_eq!(rows[8], PairedRow::cells(None, Some(10)));
        assert_eq!(rows[9], PairedRow::cells(None, Some(11)));
        assert_eq!(rows[10], PairedRow::span(12));
    }

    #[test]
    fn backslash_content_keeps_its_side_even_if_it_matches_marker_text() {
        let lines = [
            line("hunk", "@@ -1,2 +1,2 @@", None, None),
            line("context", r"\begin", Some(1), Some(1)),
            line("removed", r"\ No newline at end of file", Some(2), None),
            line("added", r"\new", None, Some(2)),
            line("meta", r"\ No newline at end of file", None, None),
            line("meta", r"\ other note", None, None),
        ];
        assert_eq!(
            pair_visible(&lines, &[0, 1, 2, 3, 4, 5]),
            [
                PairedRow::span(0),
                PairedRow::cells(Some(1), Some(1)),
                PairedRow::cells(Some(2), Some(3)),
                PairedRow::cells(None, Some(4)),
                PairedRow::span(5),
            ]
        );
    }

    #[test]
    fn missing_final_newlines_do_not_split_a_replacement() {
        let lines = [
            line("hunk", "@@ -1 +1 @@", None, None),
            line("removed", "old", Some(1), None),
            line("meta", r"\ No newline at end of file", None, None),
            line("added", "new", None, Some(1)),
            line("meta", r"\ No newline at end of file", None, None),
        ];
        for (visible, after) in [(&[0, 1, 2, 3, 4][..], Some(4)), (&[0, 1, 2, 3][..], None)] {
            assert_eq!(
                pair_visible(&lines, visible),
                [
                    PairedRow::span(0),
                    PairedRow::cells(Some(1), Some(3)),
                    PairedRow::cells(Some(2), after),
                ]
            );
        }
    }

    #[test]
    fn a_longer_removed_run_pads_the_right_side() {
        let lines = vec![
            line("hunk", "@@ -1,2 +1 @@", None, None),
            line("removed", "first", Some(1), None),
            line("removed", "second", Some(2), None),
            line("added", "replacement", None, Some(1)),
            line("meta", "\\ No newline at end of file", None, None),
        ];
        let rows = pair_visible(&lines, &[0, 1, 2, 3, 4]);
        assert_eq!(rows[1], PairedRow::cells(Some(1), Some(3)));
        assert_eq!(rows[2], PairedRow::cells(Some(2), None));
        assert_eq!(rows[3], PairedRow::cells(None, Some(4)));
    }

    #[test]
    fn a_removed_run_without_additions_stays_on_the_left() {
        let lines = vec![
            line("hunk", "@@ -1 +0,0 @@", None, None),
            line("removed", "gone", Some(1), None),
            line("meta", "\\ No newline at end of file", None, None),
        ];
        let rows = pair_visible(&lines, &[0, 1, 2]);
        assert_eq!(rows[1], PairedRow::cells(Some(1), None));
        assert_eq!(rows[2], PairedRow::cells(Some(2), None));
    }
}
