//! Kujo's Tree-sitter grammar. See README.md for its source and how to update it.

use tree_sitter_language::LanguageFn;

extern "C" {
    fn tree_sitter_kujo() -> *const ();
}

/// The Tree-sitter language for Kujo.
pub const LANGUAGE: LanguageFn = unsafe { LanguageFn::from_raw(tree_sitter_kujo) };
