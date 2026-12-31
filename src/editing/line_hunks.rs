//! Line-aligned differences between two versions of a document.
//!
//! Agent tools hand the editor a complete new image of a file. Replacing the whole
//! buffer with it moves the user's cursor, records the entire file in undo history,
//! and turns `:AgentHistory` into a before/after dump. These helpers reduce the
//! change to the lines that actually differ, so an edit can be applied hunk by hunk
//! and rendered as an ordinary unified diff.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    ops::Range,
    time::{Duration, Instant},
};

use similar::{
    algorithms::{patience, Capture},
    DiffOp, DiffTag, TextDiff,
};

use crate::{
    diff_ranges::{changed_ranges, op_ranges},
    undo::AnchorAffinity,
};

/// Bounds diffing on very large or very different files; a timed-out diff is still
/// correct, only less minimal.
const DIFF_TIMEOUT: Duration = Duration::from_millis(250);
/// Longer blocks are not compared word by word, so that this needs little memory.
const MAX_WORD_DIFF_BYTES: usize = 4 * 1024 * 1024;
/// In longer lines, only the words that a diff finds in the same order count.
const MAX_LINE_WORDS: usize = 200;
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
    let old_lines: Vec<&str> = before.split_inclusive('\n').collect();
    let new_lines: Vec<&str> = after.split_inclusive('\n').collect();
    if before != after && !have_common_line(&old_lines, &new_lines) {
        return vec![LineHunk {
            old_lines: 0..old_lines.len(),
            new_lines: 0..new_lines.len(),
            old_chars: 0..before.chars().count(),
            new_text: after.to_string(),
        }];
    }
    hunks_from_diff(&line_diff(before, after))
}

/// Whether any line is in both texts. Comparing long texts without one only takes time.
fn have_common_line(old: &[&str], new: &[&str]) -> bool {
    let new: HashSet<&str> = new.iter().copied().collect();
    old.iter().any(|line| new.contains(line))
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
/// a place in it stays on that line. In lines that were only wrapped or joined, it stays at its
/// letter.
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
    let deadline = Instant::now() + DIFF_TIMEOUT;
    for hunk in line_hunks(before, after) {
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

        let (mut old_text, mut new_text) = (old, hunk.new_text.as_str());
        let old: Vec<&str> = old.split_inclusive('\n').collect();
        let new: Vec<&str> = hunk.new_text.split_inclusive('\n').collect();
        let (mut old_lines, mut new_lines) = (&old[..], &new[..]);
        for (pair_old, pair_new) in paired_lines(&old, &new, deadline) {
            // Wrapped lines can already include some of the pairs after them.
            let is_next = |line: Option<&str>, lines: &[&str]| {
                line.zip(lines.first())
                    .is_some_and(|(line, next)| std::ptr::eq(line, *next))
            };
            let pair = (is_next(pair_old, old_lines), is_next(pair_new, new_lines));
            if pair == (false, false) {
                continue;
            }
            let (old_count, new_count) = rewrapped(old_lines, new_lines, deadline)
                .unwrap_or((usize::from(pair.0), usize::from(pair.1)));
            let old = take_lines(&mut old_text, &mut old_lines, old_count);
            let new = take_lines(&mut new_text, &mut new_lines, new_count);
            let (Some(old), Some(new)) = (old, new) else {
                let count = |line: Option<&str>| line.map_or(0, |line| line.chars().count());
                changes.push((edit(at, count(old), count(new)), new.map(|_| side)));
                at += count(old);
                continue;
            };
            let (old, old_ending) = split_line_ending(old);
            let (new, new_ending) = split_line_ending(new);
            if (old_count, new_count) != (1, 1) {
                // The letters are the same, so only the text between them can change. Text that
                // moved to a line of its own takes the places at its start along.
                let mut at = at;
                let between = |text| str::split(text, char::is_alphanumeric);
                for (old, new) in between(old).zip(between(new)) {
                    if let Some(mut span) = changed_span(old, new) {
                        span.start_char += at;
                        span.end_char += at;
                        changes.push((span, Some(AnchorAffinity::Right)));
                    }
                    at += old.chars().count() + 1;
                }
            // Bound character-level diff storage on large replacements.
            } else if old.len().max(new.len()) > 64 * 1024 {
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

/// Takes the first `count` of `lines` and their text from the start of `text`.
fn take_lines<'a>(text: &mut &'a str, lines: &mut &[&str], count: usize) -> Option<&'a str> {
    let (taken, left) = lines.split_at(count);
    *lines = left;
    let (taken, left) = text.split_at(taken.iter().map(|line| line.len()).sum());
    *text = left;
    (count > 0).then_some(taken)
}

/// How many of the first lines have the same letters in the same order, so that they were only
/// wrapped or joined.
fn rewrapped(old: &[&str], new: &[&str], deadline: Instant) -> Option<(usize, usize)> {
    fn letters(line: &str) -> impl Iterator<Item = char> + '_ {
        line.chars().filter(|c| c.is_alphanumeric())
    }
    let (first_old, first_new) = (*old.first()?, *new.first()?);
    if old.len().max(new.len()) == 1 || first_old == first_new {
        return None;
    }
    if letters(first_old).next().is_none() || letters(first_new).next().is_none() {
        // A line with only signs, such as an opening bracket, may also be a new one.
        let sign = |line: &str| line.trim_start().chars().next();
        if sign(first_old)? != sign(first_new)? {
            return None;
        }
    }
    let (mut old_letters, mut new_letters) = (Vec::new(), Vec::new());
    let (mut old_count, mut new_count, mut same) = (0, 0, 0);
    while same == 0 || old_letters.len() != new_letters.len() {
        if old_letters.len() <= new_letters.len() {
            old_letters.extend(letters(old.get(old_count)?));
            old_count += 1;
        } else {
            new_letters.extend(letters(new.get(new_count)?));
            new_count += 1;
        }
        let both = old_letters.len().min(new_letters.len());
        if old_letters[same..both] != new_letters[same..both] || Instant::now() > deadline {
            return None;
        }
        same = both;
    }
    Some(with_signs(old, new, (old_count, new_count)))
}

/// Adds the next lines to the first ones while they have only signs, such as a closing bracket,
/// and one of the signs is missing on their side.
fn with_signs(old: &[&str], new: &[&str], mut count: (usize, usize)) -> (usize, usize) {
    let text = |lines: &[&str]| {
        let chars = lines.iter().flat_map(|line| line.chars());
        chars.filter(|c| !c.is_whitespace()).collect::<Vec<_>>()
    };
    let has_all = |all: &[char], some: &[char]| {
        let mut all = all.iter();
        some.iter().all(|c| all.any(|other| other == c))
    };
    let next_signs = |lines: &[&str], count: usize| {
        let signs = text(lines.get(count..=count)?);
        let only_signs = !signs.is_empty() && !signs.iter().any(|c| c.is_alphanumeric());
        only_signs.then_some(signs)
    };
    let (mut old_text, mut new_text) = (text(&old[..count.0]), text(&new[..count.1]));
    while !has_all(&new_text, &old_text) {
        let Some(signs) = next_signs(new, count.1) else {
            break;
        };
        new_text.extend(signs);
        count.1 += 1;
    }
    while !has_all(&old_text, &new_text) {
        let Some(signs) = next_signs(old, count.0) else {
            break;
        };
        old_text.extend(signs);
        count.0 += 1;
    }
    count
}

fn split_line_ending(line: &str) -> (&str, &str) {
    let text = line.strip_suffix('\n').unwrap_or(line);
    let text = text
        .strip_suffix('\r')
        .filter(|_| text.len() < line.len())
        .unwrap_or(text);
    line.split_at(text.len())
}

/// The words of lines and the line that each is in. Signs such as `=` say little about a line.
fn words<'a>(lines: &[&'a str]) -> (Vec<&'a str>, Vec<usize>) {
    let words = lines.iter().enumerate().flat_map(|(row, line)| {
        line.split(|c: char| !c.is_alphanumeric() && c != '_')
            .filter(|word| !word.is_empty())
            .map(move |word| (word, row))
    });
    words.unzip()
}

/// How many bytes the words that both lines have make up, in any order.
fn shared_bytes(old: &[&str], new: &[&str]) -> usize {
    let mut left: HashMap<&str, usize> = HashMap::new();
    for word in old {
        *left.entry(word).or_default() += 1;
    }
    let mut shared = 0;
    for word in new {
        if let Some(count) = left.get_mut(word).filter(|count| **count > 0) {
            *count -= 1;
            shared += word.len();
        }
    }
    shared
}

/// The old and new lines that belong together by their words, in the order of both texts.
/// Without time left there are none.
fn similar_lines(old: &[&str], new: &[&str], deadline: Instant) -> Vec<(usize, usize)> {
    let bytes: usize = old.iter().chain(new).map(|line| line.len()).sum();
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() || bytes > MAX_WORD_DIFF_BYTES {
        return Vec::new();
    }
    let ((old_words, old_rows), (new_words, new_rows)) = (words(old), words(new));
    // Words that are there only once come first, which is fast in long texts. The other half
    // of the time is for comparing the lines themselves.
    // `TextDiff` would also tidy up the result, which takes far too long with many matches.
    let mut diff = Capture::new();
    let until = Some(deadline - left / 2);
    let (old_all, new_all) = (0..old_words.len(), 0..new_words.len());
    let Ok(()) =
        patience::diff_deadline(&mut diff, &old_words, old_all, &new_words, new_all, until);
    let mut candidates = BTreeMap::new();
    for op in diff.into_ops() {
        if let DiffOp::Equal {
            old_index,
            new_index,
            len,
        } = op
        {
            for at in 0..len {
                let pair = (old_rows[old_index + at], new_rows[new_index + at]);
                *candidates.entry(pair).or_insert(0) += old_words[old_index + at].len();
            }
        }
    }
    let row = |rows: &[usize], row| {
        rows.partition_point(|other| *other < row)..rows.partition_point(|other| *other <= row)
    };
    let mut pairs: Vec<((usize, usize), usize)> = Vec::new();
    let mut wrapped_end = (0, 0);
    for (pair, mut shared) in candidates {
        if pair.0 < wrapped_end.0 || pair.1 < wrapped_end.1 {
            continue;
        }
        let wrapped = rewrapped(&old[pair.0..], &new[pair.1..], deadline);
        if let Some(count) = wrapped.filter(|count| *count != (1, 1)) {
            // Its first line can have less in common with the right line than with another one.
            pairs.pop_if(|(last, _)| last.0 == pair.0 || last.1 == pair.1);
            pairs.push((pair, usize::MAX));
            wrapped_end = (pair.0 + count.0, pair.1 + count.1);
            continue;
        }
        let (old, new) = (row(&old_rows, pair.0), row(&new_rows, pair.1));
        if old.len().max(new.len()) <= MAX_LINE_WORDS {
            shared = shared_bytes(&old_words[old], &new_words[new]);
        }
        match pairs.last_mut() {
            Some((last, most)) if last.0 == pair.0 || last.1 == pair.1 => {
                if shared > *most {
                    (*last, *most) = (pair, shared);
                }
            }
            _ => pairs.push((pair, shared)),
        }
    }
    pairs.into_iter().map(|(pair, _)| pair).collect()
}

type LinePair<'a> = (Option<&'a str>, Option<&'a str>);

/// Pairs the lines of a rewritten block: those that share the most words, and between them,
/// lines at the same place.
fn pair_rewritten<'a>(
    old: &[&'a str],
    new: &[&'a str],
    deadline: Instant,
    pairs: &mut Vec<LinePair<'a>>,
) {
    let similar = if old.len().max(new.len()) > 1 && !old.is_empty() && !new.is_empty() {
        similar_lines(old, new, deadline)
    } else {
        Vec::new()
    };
    let (mut old_at, mut new_at) = (0, 0);
    for (old_end, new_end) in similar.into_iter().chain([(old.len(), new.len())]) {
        let (gone, added) = (&old[old_at..old_end], &new[new_at..new_end]);
        for index in 0..gone.len().max(added.len()) {
            pairs.push((gone.get(index).copied(), added.get(index).copied()));
        }
        if let (Some(old), Some(new)) = (old.get(old_end), new.get(new_end)) {
            pairs.push((Some(old), Some(new)));
        }
        (old_at, new_at) = (old_end + 1, new_end + 1);
    }
}

/// Pairs each old line with the new one that replaces it. Lines that only differ in the spaces
/// around them belong together, and [`pair_rewritten`] pairs the others.
fn paired_lines<'a>(old: &[&'a str], new: &[&'a str], deadline: Instant) -> Vec<LinePair<'a>> {
    let trimmed = |lines: &[&'a str]| lines.iter().map(|line| line.trim()).collect::<Vec<_>>();
    let (old_text, new_text) = (trimmed(old), trimmed(new));
    if !have_common_line(&old_text, &new_text) {
        let mut pairs = Vec::new();
        pair_rewritten(old, new, deadline, &mut pairs);
        return pairs;
    }
    let left = deadline.saturating_duration_since(Instant::now());
    let diff = TextDiff::configure()
        .deadline(deadline - left / 2)
        .diff_slices(&old_text, &new_text);
    let mut pairs = Vec::new();
    let (mut old_at, mut new_at) = (0, 0);
    for (tag, same_old, same_new) in op_ranges((0, 0), diff.ops()) {
        if tag == DiffTag::Equal {
            let (before, after) = (&old[old_at..same_old.start], &new[new_at..same_new.start]);
            pair_rewritten(before, after, deadline, &mut pairs);
            (old_at, new_at) = (same_old.end, same_new.end);
            let same = old[same_old].iter().zip(&new[same_new]);
            pairs.extend(same.map(|(old, new)| (Some(*old), Some(*new))));
        }
    }
    pair_rewritten(&old[old_at..], &new[new_at..], deadline, &mut pairs);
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
            let deadline = Instant::now() + DIFF_TIMEOUT;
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

    /// The rows of the first and last pairs, if every line is rewritten and one is added on top.
    fn rewritten(count: usize, deadline: Instant) -> Vec<(Option<usize>, Option<usize>)> {
        let row = |row: usize| format!("let value_{row} = call({row});\n");
        let old: Vec<String> = (0..count).map(row).collect();
        let mut new = vec!["use other;\n".to_string()];
        new.extend(old.iter().map(|line| line.replace("let", "const")));
        let old: Vec<&str> = old.iter().map(String::as_str).collect();
        let new: Vec<&str> = new.iter().map(String::as_str).collect();
        let row_of = |lines: &[&str], line: Option<&str>| {
            line.map(|line| lines.iter().position(|other| *other == line).unwrap())
        };
        let pairs = paired_lines(&old, &new, deadline);
        let few = pairs.iter().take(50).chain(pairs.iter().rev().take(50));
        few.map(|pair| (row_of(&old, pair.0), row_of(&new, pair.1)))
            .collect()
    }

    #[test]
    fn rewritten_lines_are_paired_by_their_words() {
        // Long enough to notice when the time grows with the square of the number of lines.
        for count in [3, 20_000] {
            let pairs = rewritten(count, Instant::now() + Duration::from_secs(60));
            assert!(pairs.contains(&(None, Some(0))), "{count}");
            for (old, new) in pairs {
                assert_eq!(new, Some(old.map_or(0, |old| old + 1)), "{count}");
            }
        }
    }

    /// Lines are wrapped and joined at random, while others come, go and change.
    #[test]
    fn places_follow_their_words_when_lines_are_wrapped() {
        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        let mut below = |limit: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 11) as usize % limit
        };
        for _ in 0..4_000 {
            let mut next = 0;
            let (mut before, mut after) = (String::new(), String::new());
            let mut kept = Vec::new();
            for _ in 0..1 + below(4) {
                let mut words = |count: usize| -> Vec<String> {
                    let words = (next..next + count).map(|word| format!("w{word}x"));
                    next += count;
                    words.collect()
                };
                match below(6) {
                    0 => before += &(words(2).join(" ") + "\n"),
                    1 => after += &(words(2).join(" ") + "\n"),
                    2 => after += "\n",
                    _ => {
                        let words = words(2 + below(5));
                        for (index, word) in words.iter().enumerate() {
                            let last = index + 1 == words.len();
                            let mut end = || match below(3) {
                                _ if last => "\n",
                                0 => ",\n    ",
                                _ => ", ",
                            };
                            before += &(word.clone() + end());
                            after += &(word.clone() + end());
                        }
                        kept.extend(words);
                    }
                }
            }
            let edits = line_anchor_edits(0, &before, &after);
            for word in &kept {
                let (old, new) = (before.find(word).unwrap(), after.find(word).unwrap());
                for affinity in [AnchorAffinity::Left, AnchorAffinity::Right] {
                    let place = edits.iter().fold(old, |place, (edit, side)| {
                        edit.transform(place, side.unwrap_or(affinity))
                    });
                    assert_eq!(place, new, "{word} {affinity:?}\n{before}->\n{after}");
                }
            }
        }
    }

    #[test]
    fn rewritten_lines_are_paired_by_place_without_time() {
        let pairs = rewritten(3, Instant::now());
        let expected = [(0, 0), (1, 1), (2, 2)].map(|(old, new)| (Some(old), Some(new)));
        assert_eq!(pairs[..3], expected);
        assert_eq!(pairs[3], (None, Some(3)));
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
