use std::sync::Arc;

/// Tab stops measured from the start of a logical line. Variable widths
/// describe successive intervals, with the final interval repeated.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TabStops {
    width: usize,
    boundaries: Option<Arc<[usize]>>,
}

impl TabStops {
    pub(crate) fn new(width: usize, variable: &[usize]) -> Self {
        let Some(&last) = variable.last() else {
            return width.into();
        };
        let mut end = 0usize;
        let boundaries = variable[..variable.len() - 1]
            .iter()
            .map(|&width| {
                end = end.saturating_add(width.max(1));
                end
            })
            .collect();
        Self {
            width: last.max(1),
            boundaries: Some(boundaries),
        }
    }

    fn interval(&self, column: usize) -> (usize, usize) {
        let Some(boundaries) = self.boundaries.as_deref() else {
            return (0, self.width);
        };
        let index = boundaries.partition_point(|&stop| stop <= column);
        let start = index.checked_sub(1).map_or(0, |i| boundaries[i]);
        let width = boundaries.get(index).map_or(self.width, |end| end - start);
        (start, width)
    }

    pub(crate) fn interval_width(&self, column: usize) -> usize {
        self.interval(column).1
    }

    pub(crate) fn advance(&self, column: usize) -> usize {
        let (start, width) = self.interval(column);
        width - (column - start) % width
    }

    pub(crate) fn next(&self, column: usize) -> usize {
        column.saturating_add(self.advance(column))
    }

    pub(crate) fn at_or_before(&self, column: usize) -> usize {
        let (start, width) = self.interval(column);
        column - (column - start) % width
    }

    /// Shift by whole indentation levels, optionally aligning to the first stop
    /// in the requested direction before traversing the remaining intervals.
    pub(crate) fn shift_indent(
        &self,
        mut column: usize,
        count: u16,
        right: bool,
        round: bool,
    ) -> usize {
        let mut levels = usize::from(count.max(1));
        if round {
            let base = self.at_or_before(column);
            if !right && column > base {
                levels -= 1;
            }
            column = base;
        }

        let move_by = |column: usize, amount| {
            if right {
                column.saturating_add(amount)
            } else {
                column.saturating_sub(amount)
            }
        };
        if self.boundaries.is_none() {
            return move_by(column, self.width.saturating_mul(levels));
        }
        for _ in 0..levels {
            // An unrounded shift retains its offset from the current stop.
            // For a left shift, the distance is the width *before* that stop.
            let at = if right {
                column
            } else {
                self.at_or_before(column).saturating_sub(1)
            };
            column = move_by(column, self.interval_width(at));
            if column == 0 {
                break;
            }
        }
        column
    }
}

impl From<usize> for TabStops {
    fn from(width: usize) -> Self {
        Self {
            width: width.max(1),
            boundaries: None,
        }
    }
}

impl From<&TabStops> for TabStops {
    fn from(stops: &TabStops) -> Self {
        stops.clone()
    }
}
