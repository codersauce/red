//! Positions of the changes in a `similar` diff.

use std::ops::Range;

use similar::{DiffOp, DiffTag};

/// Kind, old range and new range of each operation, counted from `start`.
///
/// Adds up the lengths instead of reading the positions: when `similar` 2 moves
/// changes past equal text, it leaves the old position of an insertion and the new
/// position of a deletion as they were.
pub(crate) fn op_ranges(
    (mut old, mut new): (usize, usize),
    ops: &[DiffOp],
) -> impl Iterator<Item = (DiffTag, Range<usize>, Range<usize>)> + '_ {
    ops.iter().map(move |op| {
        let (old_start, new_start) = (old, new);
        old += op.old_range().len();
        new += op.new_range().len();
        (op.tag(), old_start..old, new_start..new)
    })
}

/// The old and new range of every change among all operations of a diff. Use this
/// instead of `DiffOp::old_range` and `DiffOp::new_range`, see [`op_ranges`].
pub(crate) fn changed_ranges(ops: &[DiffOp]) -> Vec<(Range<usize>, Range<usize>)> {
    op_ranges((0, 0), ops)
        .filter(|(tag, ..)| *tag != DiffTag::Equal)
        .map(|(_, old, new)| (old, new))
        .collect()
}

/// Repeatable random texts, short and with few distinct lines and characters, so
/// that differences between them can be aligned in several ways.
#[cfg(test)]
pub(crate) fn random_texts(seed: u64) -> impl Iterator<Item = String> {
    let mut state = seed;
    let mut next = move |bound: u64| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((state >> 33) % bound) as usize
    };
    std::iter::repeat_with(move || {
        (0..next(10))
            .map(|_| ["a", "b", "é", "\n", "\n"][next(5)])
            .collect()
    })
}
