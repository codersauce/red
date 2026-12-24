//! Panics that Red expects from a library and recovers from.
//!
//! The panic hook runs before a panic is caught, and the editor's hook gives the
//! terminal back to the shell. Work that runs through [`catch`] tells the hook to
//! leave the terminal alone, because the editor carries on.

use std::cell::Cell;
use std::panic::{catch_unwind, AssertUnwindSafe};

thread_local! {
    static CATCHING: Cell<bool> = const { Cell::new(false) };
}

/// Runs `work` and returns `None` if it panics. State that `work` changes must
/// not be used after a panic.
pub(crate) fn catch<T>(work: impl FnOnce() -> T) -> Option<T> {
    let nested = CATCHING.replace(true);
    let result = catch_unwind(AssertUnwindSafe(work));
    CATCHING.set(nested);
    result.ok()
}

/// Whether a panic on this thread will be caught. For use in a panic hook.
#[must_use]
pub fn is_expected() -> bool {
    CATCHING.get()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panic_is_expected_only_while_the_work_runs() {
        assert!(!is_expected());
        assert_eq!(catch(is_expected), Some(true));
        assert_eq!(
            catch(|| {
                assert_eq!(catch(|| panic!("inner")), None::<()>);
                is_expected()
            }),
            Some(true)
        );
        assert_eq!(catch(|| panic!("outer")), None::<()>);
        assert!(!is_expected());
    }
}
