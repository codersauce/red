# Blood grammar

`src/` and `LICENSE` are unmodified copies from
[anomalyco/tree-sitter-blood](https://github.com/anomalyco/tree-sitter-blood)
at `53868306130cb4039580b2d12bf9d57684f93ab8`, the revision that
the `blood-language` pack 0.1.0 also uses. `Cargo.toml`, `build.rs` and `lib.rs` are Red's.
The `tree-sitter-blood` crate on crates.io is a different project.

To update, copy `src/parser.c`, `src/scanner.c`, `src/tree_sitter/` and
`LICENSE` from the new revision, change the revision above, and run
`cargo test blood`. Then check `src/queries/highlights/blood.scm` against
upstream's `queries/highlights.scm`.
