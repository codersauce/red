//! Pointer rules shared by selectable lists: a click selects, a double click accepts, and
//! the wheel moves by a fixed number of rows.

use std::time::{Duration, Instant};

/// Two clicks on one row within this time open it.
pub(crate) const DOUBLE_CLICK_INTERVAL: Duration = Duration::from_millis(400);
/// Rows moved by one wheel step.
pub(crate) const WHEEL_ROWS: isize = 3;

/// Remembers the last clicked row by identity, so a list that changes between two clicks
/// never opens a different row.
#[derive(Debug, Default)]
pub(crate) struct RowClicks<T> {
    last: Option<(T, Instant)>,
}

impl<T: PartialEq> RowClicks<T> {
    /// Whether a click on `row` completes a double click. Does not record it.
    pub fn completes(&self, row: &T) -> bool {
        self.last
            .as_ref()
            .is_some_and(|(last, at)| last == row && at.elapsed() <= DOUBLE_CLICK_INTERVAL)
    }

    pub fn record(&mut self, row: T) {
        self.last = Some((row, Instant::now()));
    }

    pub fn clear(&mut self) {
        self.last = None;
    }

    #[cfg(test)]
    pub fn expire(&mut self) {
        if let Some((_, at)) = &mut self.last {
            *at -= DOUBLE_CLICK_INTERVAL + Duration::from_millis(1);
        }
    }
}
