//! A non-overlapping batch of byte replacements against one immutable document.
//! Protocols validate their own wire positions before constructing the batch.

use std::ops::Range;

pub(crate) struct Replacement<'a> {
    pub bytes: Range<usize>,
    pub text: &'a str,
}

pub(crate) enum CoincidentInsertions {
    InOrder,
    Reject,
}

pub(crate) struct ResolvedTextEdits<'a> {
    original: &'a str,
    edits: Vec<Replacement<'a>>,
}

impl<'a> ResolvedTextEdits<'a> {
    /// Ranges must have been resolved to valid UTF-8 boundaries in `original`.
    /// The stable sort preserves input order for identical insertion ranges.
    pub fn prepare(
        original: &'a str,
        mut edits: Vec<Replacement<'a>>,
        insertions: CoincidentInsertions,
    ) -> Option<Self> {
        edits.sort_by_key(|edit| (edit.bytes.start, edit.bytes.end));
        let overlaps = edits.windows(2).any(|pair| {
            let a = &pair[0].bytes;
            let b = &pair[1].bytes;
            a.end > b.start || (matches!(insertions, CoincidentInsertions::Reject) && a == b)
        });
        (!overlaps).then_some(Self { original, edits })
    }

    pub fn apply(&self) -> String {
        let mut text = String::with_capacity(self.original.len());
        let mut previous = 0;
        for edit in &self.edits {
            text.push_str(&self.original[previous..edit.bytes.start]);
            text.push_str(edit.text);
            previous = edit.bytes.end;
        }
        text.push_str(&self.original[previous..]);
        text
    }

    /// Project all ranges onto scalar indices in one forward scan.
    pub fn scalar_edits(&self) -> impl Iterator<Item = (Range<usize>, &'a str)> + '_ {
        let mut byte = 0;
        let mut scalar = 0;
        self.edits.iter().map(move |edit| {
            let start = scalar + self.original[byte..edit.bytes.start].chars().count();
            scalar = start + self.original[edit.bytes.clone()].chars().count();
            byte = edit.bytes.end;
            (start..scalar, edit.text)
        })
    }
}
