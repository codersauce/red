//! Anomaly's Blood grammar. See README.md for its source and how to update it.

use tree_sitter_language::LanguageFn;

extern "C" {
    fn tree_sitter_blood() -> *const ();
}

/// The Tree-sitter language for Blood.
pub const LANGUAGE: LanguageFn = unsafe { LanguageFn::from_raw(tree_sitter_blood) };
