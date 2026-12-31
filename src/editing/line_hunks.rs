//! Line-aligned differences between two versions of a document.
//!
//! Agent tools hand the editor a complete new image of a file. Replacing the whole
//! buffer with it moves the user's cursor, records the entire file in undo history,
//! and turns `:AgentHistory` into a before/after dump. These helpers reduce the
//! change to the lines that actually differ, so an edit can be applied hunk by hunk
//! and rendered as an ordinary unified diff.

use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    time::Duration,
};

use similar::{DiffTag, TextDiff};

use crate::{
    diff_ranges::{changed_ranges, op_ranges},
    undo::AnchorAffinity,
};

/// Bounds diffing on very large or very different files; a timed-out diff is still
/// correct, only less minimal.
const DIFF_TIMEOUT: Duration = Duration::from_millis(250);
/// Longest line text a diff preview keeps, so a changed line in a minified or
/// generated file does not copy the whole file into the preview.
pub(crate) const MAX_DIFF_LINE_CHARS: usize = 1_000;

/// Drops line endings and clips a line to [`MAX_DIFF_LINE_CHARS`].
pub(crate) fn preview_line_text(line: &str) -> String {
    let line = line.trim_end_matches(['\n', '\r']);
    match line.char_indices().nth(MAX_DIFF_LINE_CHARS) {
        Some((cut, _)) => format!("{}…", &line[..cut]),
        None => line.to_string(),
    }
}

/// One contiguous run of changed lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LineHunk {
    /// Replaced lines in the old document.
    pub old_lines: Range<usize>,
    /// Lines that replace them in the new document.
    pub new_lines: Range<usize>,
    /// Character range of `old_lines` in the old document.
    pub old_chars: Range<usize>,
    /// Text of `new_lines`, including line endings.
    pub new_text: String,
}

/// Returns the changed line runs from `before` to `after`, in document order.
pub(crate) fn line_hunks(before: &str, after: &str) -> Vec<LineHunk> {
    hunks_from_diff(&line_diff(before, after))
}

pub(crate) type LineDiff<'a> = TextDiff<'a, 'a, 'a, str>;

pub(crate) fn line_diff<'a>(before: &'a str, after: &'a str) -> LineDiff<'a> {
    TextDiff::configure()
        .timeout(DIFF_TIMEOUT)
        .diff_lines(before, after)
}

pub(crate) fn hunks_from_diff(diff: &LineDiff<'_>) -> Vec<LineHunk> {
    let mut old_starts = vec![0];
    let mut chars = 0;
    for line in diff.old_slices() {
        chars += line.chars().count();
        old_starts.push(chars);
    }
    let new_lines: Vec<&str> = diff.new_slices().to_vec();
    let mut hunks: Vec<LineHunk> = Vec::new();
    for (old, new) in changed_ranges(diff.ops()) {
        match hunks.last_mut() {
            Some(last) if last.old_lines.end == old.start && last.new_lines.end == new.start => {
                last.old_lines.end = old.end;
                last.new_lines.end = new.end;
            }
            _ => hunks.push(LineHunk {
                old_lines: old,
                new_lines: new,
                old_chars: 0..0,
                new_text: String::new(),
            }),
        }
    }
    for hunk in &mut hunks {
        hunk.old_chars = old_starts[hunk.old_lines.start]..old_starts[hunk.old_lines.end];
        hunk.new_text = new_lines[hunk.new_lines.clone()].concat();
    }
    hunks
}

pub(crate) fn changed_span(before: &str, after: &str) -> Option<crate::undo::AppliedTextEdit> {
    if before == after {
        return None;
    }
    let prefix = before
        .chars()
        .zip(after.chars())
        .take_while(|(before, after)| before == after)
        .count();
    let before_len = before.chars().count();
    let after_len = after.chars().count();
    let suffix_limit = before_len.min(after_len).saturating_sub(prefix);
    let suffix = before
        .chars()
        .rev()
        .zip(after.chars().rev())
        .take(suffix_limit)
        .take_while(|(before, after)| before == after)
        .count();
    Some(crate::undo::AppliedTextEdit {
        start_char: prefix,
        end_char: before_len - suffix,
        new_char_len: after_len - suffix - prefix,
    })
}

/// A small edit for moving places in the text, and the side of it that every place right there
/// goes to. Without one, the place decides.
pub(crate) type AnchorEdit = (crate::undo::AppliedTextEdit, Option<AnchorAffinity>);

/// Reduce a replacement to localized scalar edits for view anchors. The
/// returned edits run backwards so every start offset uses the preimage.
pub(crate) fn anchor_edits(
    start: usize,
    before: &str,
    after: &str,
) -> Vec<crate::undo::AppliedTextEdit> {
    let edits = line_anchor_edits(start, before, after);
    edits.into_iter().map(|(edit, _)| edit).collect()
}

/// Like [`anchor_edits`]. A rewritten line is only compared with the line that replaces it, so
/// a place in it stays on that line.
pub(crate) fn line_anchor_edits(start: usize, before: &str, after: &str) -> Vec<AnchorEdit> {
    let edit = |start_char, len, new_char_len| crate::undo::AppliedTextEdit {
        start_char,
        end_char: start_char + len,
        new_char_len,
    };
    if before.is_empty() || after.is_empty() {
        let (old, new) = (before.chars().count(), after.chars().count());
        // Whole lines push down what is at their start.
        let side = after.ends_with('\n').then_some(AnchorAffinity::Right);
        return vec![(edit(start, old, new), side)];
    }
    let mut changes = Vec::new();
    let mut cursor = before.chars();
    let mut offset = 0;
    let deadline = std::time::Instant::now() + DIFF_TIMEOUT;
    let new_lines: HashSet<&str> = after.split_inclusive('\n').collect();
    let mut old_lines = before.split_inclusive('\n');
    let hunks = if old_lines.any(|line| new_lines.contains(line)) {
        line_hunks(before, after)
    } else {
        // Comparing long texts without a common line would only use up the time limit.
        vec![LineHunk {
            old_lines: 0..before.split_inclusive('\n').count(),
            new_lines: 0..after.split_inclusive('\n').count(),
            old_chars: 0..before.chars().count(),
            new_text: after.to_string(),
        }]
    };
    for hunk in hunks {
        if hunk.old_chars.start > offset {
            cursor.nth(hunk.old_chars.start - offset - 1);
        }
        let old = cursor.as_str();
        if !hunk.old_chars.is_empty() {
            cursor.nth(hunk.old_chars.len() - 1);
        }
        let old = &old[..old.len() - cursor.as_str().len()];
        offset = hunk.old_chars.end;
        let mut at = start + hunk.old_chars.start;
        let mut side = AnchorAffinity::Right;

        let old: Vec<&str> = old.split_inclusive('\n').collect();
        let new: Vec<&str> = hunk.new_text.split_inclusive('\n').collect();
        for (old, new) in paired_lines(&old, &new, deadline) {
            let (Some(old), Some(new)) = (old, new) else {
                let count = |line: Option<&str>| line.map_or(0, |line| line.chars().count());
                changes.push((edit(at, count(old), count(new)), new.map(|_| side)));
                at += count(old);
                continue;
            };
            let (old, old_ending) = split_line_ending(old);
            let (new, new_ending) = split_line_ending(new);
            // Bound character-level diff storage on large replacements.
            if old.len().max(new.len()) > 64 * 1024 {
                if let Some(mut span) = changed_span(old, new) {
                    span.start_char += at;
                    span.end_char += at;
                    changes.push((span, None));
                }
            } else if old != new {
                let diff = TextDiff::configure()
                    .deadline(deadline)
                    .diff_chars(old, new);
                for (old, new) in changed_ranges(diff.ops()) {
                    changes.push((edit(at + old.start, old.len(), new.len()), None));
                }
            }
            at += old.chars().count();
            if old_ending != new_ending {
                let ending = edit(at, old_ending.len(), new_ending.len());
                changes.push((ending, Some(AnchorAffinity::Left)));
            }
            if old_ending.is_empty() {
                // This was the last line. More lines come after everything in it.
                side = AnchorAffinity::Left;
            }
            at += old_ending.len();
        }
    }
    changes.reverse();
    changes
}

fn split_line_ending(line: &str) -> (&str, &str) {
    let text = line.strip_suffix('\n').unwrap_or(line);
    let text = text
        .strip_suffix('\r')
        .filter(|_| text.len() < line.len())
        .unwrap_or(text);
    line.split_at(text.len())
}

/// Pairs each old line with the new one that replaces it. Lines that only differ in the spaces
/// around them belong together, and between those, lines at the same place.
fn paired_lines<'a>(
    old: &[&'a str],
    new: &[&'a str],
    deadline: std::time::Instant,
) -> Vec<(Option<&'a str>, Option<&'a str>)> {
    let trimmed = |lines: &[&'a str]| lines.iter().map(|line| line.trim()).collect::<Vec<_>>();
    let (old_text, new_text) = (trimmed(old), trimmed(new));
    let diff = TextDiff::configure()
        .deadline(deadline)
        .diff_slices(&old_text, &new_text);
    let mut pairs = Vec::new();
    let mut pair =
        |old: Range<usize>, new: Range<usize>, old_lines: &[&'a str], new_lines: &[&'a str]| {
            for index in 0..old.len().max(new.len()) {
                pairs.push((
                    old_lines[old.clone()].get(index).copied(),
                    new_lines[new.clone()].get(index).copied(),
                ));
            }
        };
    let (mut old_at, mut new_at) = (0, 0);
    for (tag, old_range, new_range) in op_ranges((0, 0), diff.ops()) {
        if tag == DiffTag::Equal {
            pair(old_at..old_range.start, new_at..new_range.start, old, new);
            (old_at, new_at) = (old_range.end, new_range.end);
            pair(old_range, new_range, old, new);
        }
    }
    pair(old_at..old.len(), new_at..new.len(), old, new);
    pairs
}

/// Where a line of the old document ends up after the hunks are applied. A line
/// inside a replaced run stays at the same offset within its replacement, clamped to
/// the replacement's last line.
pub(crate) fn map_line(line: usize, hunks: &[LineHunk]) -> usize {
    let mut shift: isize = 0;
    for hunk in hunks {
        if line < hunk.old_lines.start {
            break;
        }
        if line < hunk.old_lines.end {
            let offset = (line - hunk.old_lines.start).min(hunk.new_lines.len().saturating_sub(1));
            return hunk.new_lines.start + offset;
        }
        shift += hunk.new_lines.len() as isize - hunk.old_lines.len() as isize;
    }
    line.saturating_add_signed(shift)
}

/// Where lines of the old document are after the hunks are applied. In a replaced run, each old
/// line leads to the new one that replaces it.
pub(crate) struct LineMap<'a> {
    before: ropey::Rope,
    hunks: &'a [LineHunk],
    /// The new line for each old one, for the hunks that were asked for.
    replaced: HashMap<usize, Vec<Option<usize>>>,
}

impl<'a> LineMap<'a> {
    pub(crate) fn new(before: ropey::Rope, hunks: &'a [LineHunk]) -> Self {
        Self {
            before,
            hunks,
            replaced: HashMap::new(),
        }
    }

    /// The line that `line` is now, or `None` if it was removed.
    pub(crate) fn line(&mut self, line: usize) -> Option<usize> {
        let hunks = self.hunks;
        let index = hunks.partition_point(|hunk| hunk.old_lines.end <= line);
        let Some(hunk) = hunks
            .get(index)
            .filter(|hunk| hunk.old_lines.contains(&line))
        else {
            return Some(map_line(line, hunks));
        };
        let before = &self.before;
        let replaced = self.replaced.entry(index).or_insert_with(|| {
            let old = before.slice(hunk.old_chars.clone()).to_string();
            let old: Vec<&str> = old.split_inclusive('\n').collect();
            let new: Vec<&str> = hunk.new_text.split_inclusive('\n').collect();
            let mut next = hunk.new_lines.start;
            let mut lines = Vec::with_capacity(old.len());
            let deadline = std::time::Instant::now() + DIFF_TIMEOUT;
            for (old, new) in paired_lines(&old, &new, deadline) {
                if old.is_some() {
                    lines.push(new.map(|_| next));
                }
                next += usize::from(new.is_some());
            }
            lines
        });
        let index = line - hunk.old_lines.start;
        replaced.get(index).copied().flatten()
    }

    /// Like [`Self::line`]. A removed line leads to one next to it.
    pub(crate) fn nearest(&mut self, line: usize) -> usize {
        self.line(line)
            .unwrap_or_else(|| map_line(line, self.hunks))
    }
}

/// The role of one line in a unified diff.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum DiffLineKind {
    /// `@@ -a,b +c,d @@`
    Hunk,
    Context,
    Added,
    Removed,
}

/// One rendered line of a unified diff. Line numbers are one-based.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub(crate) struct DiffLine {
    pub kind: DiffLineKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old_line: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new_line: Option<usize>,
    pub text: String,
}

/// Line-change totals for a diff.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub(crate) struct DiffStat {
    pub added: usize,
    pub removed: usize,
}

/// Render a bounded preview from the same operations used to apply the edit.
pub(crate) fn unified_diff(
    diff: &LineDiff<'_>,
    context: usize,
    max_lines: usize,
) -> (Vec<DiffLine>, DiffStat, usize) {
    let old = diff.old_slices();
    let new = diff.new_slices();
    let mut lines = Vec::new();
    let mut stat = DiffStat::default();
    let mut total = 0;
    let clean = preview_line_text;
    for group in diff.grouped_ops(context) {
        // Only the first group can start with a change, and then at the first line.
        let (old_start, new_start) = match group.first() {
            Some(op) if op.tag() == DiffTag::Equal => (op.old_range().start, op.new_range().start),
            Some(_) => (0, 0),
            None => continue,
        };
        let old_len = group.iter().map(|op| op.old_range().len()).sum();
        let new_len = group.iter().map(|op| op.new_range().len()).sum();
        let mut push = |line: DiffLine, lines: &mut Vec<DiffLine>| {
            total += 1;
            if lines.len() < max_lines {
                lines.push(line);
            }
        };
        push(
            DiffLine {
                kind: DiffLineKind::Hunk,
                old_line: None,
                new_line: None,
                text: format!(
                    "@@ -{} +{} @@",
                    hunk_range(old_start, old_len),
                    hunk_range(new_start, new_len)
                ),
            },
            &mut lines,
        );
        for (tag, old_range, new_range) in op_ranges((old_start, new_start), &group) {
            match tag {
                DiffTag::Equal => {
                    for (offset, line) in old[old_range.clone()].iter().enumerate() {
                        push(
                            DiffLine {
                                kind: DiffLineKind::Context,
                                old_line: Some(old_range.start + offset + 1),
                                new_line: Some(new_range.start + offset + 1),
                                text: clean(line),
                            },
                            &mut lines,
                        );
                    }
                }
                DiffTag::Delete | DiffTag::Insert | DiffTag::Replace => {
                    for (offset, line) in old[old_range.clone()].iter().enumerate() {
                        stat.removed += 1;
                        push(
                            DiffLine {
                                kind: DiffLineKind::Removed,
                                old_line: Some(old_range.start + offset + 1),
                                new_line: None,
                                text: clean(line),
                            },
                            &mut lines,
                        );
                    }
                    for (offset, line) in new[new_range.clone()].iter().enumerate() {
                        stat.added += 1;
                        push(
                            DiffLine {
                                kind: DiffLineKind::Added,
                                old_line: None,
                                new_line: Some(new_range.start + offset + 1),
                                text: clean(line),
                            },
                            &mut lines,
                        );
                    }
                }
            }
        }
    }
    (lines, stat, total)
}

/// `start,len` in unified-diff notation, where an empty range names the line before it.
fn hunk_range(start: usize, len: usize) -> String {
    match len {
        0 => format!("{start},0"),
        1 => format!("{}", start + 1),
        _ => format!("{},{len}", start + 1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff_ranges::random_texts;

    fn apply(before: &str, hunks: &[LineHunk]) -> String {
        let mut chars: Vec<char> = before.chars().collect();
        for hunk in hunks.iter().rev() {
            chars.splice(hunk.old_chars.clone(), hunk.new_text.chars());
        }
        chars.into_iter().collect()
    }

    #[test]
    fn a_one_line_change_in_a_long_file_is_one_small_hunk() {
        let before: String = (0..1000).map(|line| format!("line {line}\n")).collect();
        let after = before.replace("line 500\n", "line five hundred\n");
        let hunks = line_hunks(&before, &after);
        assert_eq!(hunks.len(), 1);
        assert_eq!(hunks[0].old_lines, 500..501);
        assert_eq!(hunks[0].new_text, "line five hundred\n");
        assert_eq!(apply(&before, &hunks), after);
    }

    #[test]
    fn hunks_reproduce_the_new_document_for_inserts_deletes_and_unicode() {
        let cases = [
            ("a\nb\nc\n", "a\nb\nc\n"),
            ("a\nb\nc\n", "x\na\nc\nd\n"),
            ("", "new\nfile"),
            ("no newline", "no newline\n"),
            ("é\n🦀\nz\n", "é\nz\n🦀\n"),
            ("one\r\ntwo\r\n", "one\r\n2\r\n"),
        ];
        for (before, after) in cases {
            assert_eq!(
                apply(before, &line_hunks(before, after)),
                after,
                "{before:?}"
            );
        }
        assert!(line_hunks("same\n", "same\n").is_empty());
    }

    #[test]
    fn hunks_keep_the_order_of_lines_when_equal_lines_can_be_matched_differently() {
        let (before, after) = ("a\n\n", "\n\nb");
        assert_eq!(apply(before, &line_hunks(before, after)), after);
    }

    #[test]
    fn hunks_anchors_and_headers_reproduce_random_documents() {
        let mut texts = random_texts(1);
        for _ in 0..20_000 {
            let (before, after) = (texts.next().unwrap(), texts.next().unwrap());
            let case = format!("{before:?} -> {after:?}");
            let hunks = line_hunks(&before, &after);
            assert_eq!(apply(&before, &hunks), after, "{case}");
            for pair in hunks.windows(2) {
                assert!(pair[0].old_lines.end < pair[1].old_lines.start, "{case}");
                assert!(pair[0].new_lines.end < pair[1].new_lines.start, "{case}");
            }

            // The edits run backwards, so the text before each one is still old.
            let mut length = before.chars().count();
            let mut limit = length;
            for edit in anchor_edits(0, &before, &after) {
                assert!(edit.start_char <= edit.end_char, "{case}");
                assert!(edit.end_char <= limit, "{case}");
                limit = edit.start_char;
                length = length - (edit.end_char - edit.start_char) + edit.new_char_len;
            }
            assert_eq!(length, after.chars().count(), "{case}");

            let old: Vec<&str> = before.split_inclusive('\n').collect();
            let (mut rebuilt, mut at) = (Vec::new(), 0);
            for line in unified_diff(&line_diff(&before, &after), 0, usize::MAX).0 {
                match line.kind {
                    DiffLineKind::Hunk => {
                        let start = |range: &str| {
                            let (start, len) =
                                range[1..].split_once(',').unwrap_or((&range[1..], "1"));
                            start.parse::<usize>().unwrap() - usize::from(len != "0")
                        };
                        let ranges: Vec<&str> = line.text.split(' ').collect();
                        rebuilt.extend(
                            old[at..start(ranges[1])]
                                .iter()
                                .map(|l| preview_line_text(l)),
                        );
                        at = start(ranges[1]);
                        assert_eq!(rebuilt.len(), start(ranges[2]), "{case}");
                    }
                    DiffLineKind::Context => unreachable!("no context was asked for"),
                    DiffLineKind::Removed => at += 1,
                    DiffLineKind::Added => rebuilt.push(line.text),
                }
            }
            rebuilt.extend(old[at..].iter().map(|l| preview_line_text(l)));
            let expected: Vec<_> = after.split_inclusive('\n').map(preview_line_text).collect();
            assert_eq!(rebuilt, expected, "{case}");
        }
    }

    #[test]
    fn lines_map_through_inserts_above_and_stay_inside_replacements() {
        let before = "a\nb\nc\nd\ne\n";
        let after = "new\na\nB\nc\ne\n";
        let hunks = line_hunks(before, after);
        assert_eq!(map_line(0, &hunks), 1, "pushed down by the insert above");
        assert_eq!(map_line(1, &hunks), 2, "replaced line keeps its place");
        assert_eq!(map_line(2, &hunks), 3);
        assert_eq!(
            map_line(3, &hunks),
            4,
            "a deleted line lands on the line after it"
        );
        assert_eq!(map_line(4, &hunks), 4);
    }

    #[test]
    fn preview_lines_are_clipped_so_minified_files_stay_small() {
        let before = format!("{}\n", "a".repeat(50_000));
        let after = format!("b{}\n", "a".repeat(50_000));
        let (lines, stat, _) = unified_diff(&line_diff(&before, &after), 3, 100);
        assert_eq!(
            stat,
            DiffStat {
                added: 1,
                removed: 1
            }
        );
        for line in &lines {
            assert!(line.text.chars().count() <= MAX_DIFF_LINE_CHARS + 1);
        }
        assert!(lines[2].text.starts_with('b') && lines[2].text.ends_with('…'));
        assert_eq!(preview_line_text("short\r\n"), "short");
    }

    #[test]
    fn unified_diff_has_headers_context_numbers_and_stats() {
        let before: String = (1..=20).map(|line| format!("line {line}\n")).collect();
        let after = before
            .replace("line 5\n", "line five\n")
            .replace("line 15\n", "");
        let (lines, stat, total) = unified_diff(&line_diff(&before, &after), 2, 100);
        assert_eq!(total, lines.len());
        assert_eq!(
            stat,
            DiffStat {
                added: 1,
                removed: 2
            }
        );
        let text: Vec<String> = lines
            .iter()
            .map(|line| {
                let mark = match line.kind {
                    DiffLineKind::Hunk => "",
                    DiffLineKind::Context => " ",
                    DiffLineKind::Added => "+",
                    DiffLineKind::Removed => "-",
                };
                format!("{mark}{}", line.text)
            })
            .collect();
        assert_eq!(
            text,
            [
                "@@ -3,5 +3,5 @@",
                " line 3",
                " line 4",
                "-line 5",
                "+line five",
                " line 6",
                " line 7",
                "@@ -13,5 +13,4 @@",
                " line 13",
                " line 14",
                "-line 15",
                " line 16",
                " line 17",
            ]
        );
        assert_eq!(lines[3].old_line, Some(5));
        assert_eq!(lines[4].new_line, Some(5));

        let (lines, _, total) = unified_diff(&line_diff(&before, &after), 2, 4);
        assert_eq!(lines.len(), 4);
        assert_eq!(total, 13, "the full length is kept when lines are cut");
    }
}

#[test]
fn anchor_diff_uses_the_same_line_boundaries_as_its_offsets() {
    let edits = anchor_edits(4, "a\rb", "a\rc");
    assert_eq!(
        edits,
        [crate::undo::AppliedTextEdit {
            start_char: 6,
            end_char: 7,
            new_char_len: 1
        }]
    );
}
