# Maintaining the Neovim filetype data

Red runs the Rust detector offline. The importer uses Neovim only when
regenerating the reference tables. It checks the installed 0.12.6 runtime
and the upstream test script against pinned SHA-256 digests.

## Run the tests

From the repository root, run the offline detector suite.

```fish
cargo test --locked -p red-filetype
```

The tests compare Red against 2,438 upstream table cases, 313 buffer
observations and 601 additional probes. The upstream tests include
preferences and simulated filesystem facts. The [supplemental probes](../../docs/filetype-detection/probes.jsonl)
also record whether Neovim used a weak fallback and which dialect it selected.

To check the supplemental data against an installed Neovim 0.12.6, run
`nvim --clean -n -i NONE -l docs/filetype-detection/replay.lua`.

## Regenerate or verify

1. **Get the matching sources.** Install Neovim 0.12.6 with the bundled Lua
   parser. Use a checkout of [the matching Neovim tag](https://github.com/neovim/neovim/tree/v0.12.6)
   for the optional scenario import. Use Python 3.9 or newer.
2. **Verify the tables and scenarios.** If the checkout is in `~/code/neovim`,
   run these commands.

   ```fish
   set nvim_tests ~/code/neovim/test/old/testdir/test_filetype.vim
   python3 scripts/filetype/generate.py --check --tests $nvim_tests
   ```

   Omit `--tests` to check just the runtime tables. Omit `--check` to write
   the generated files. The test importer runs the pinned upstream test
   functions in a temporary workspace and records data at buffer open and
   unload. It does not use the user's Neovim configuration.
3. **Refresh the provider inventory.** Use a local Red build and the
   [official catalog](https://github.com/codersauce/red-language-packs/releases/download/catalog-v1/v1.json).
   Catalog contents can change independently of Neovim.

   ```fish
   cargo build --locked -p red
   target/debug/red plugin catalog > target/filetype-catalog.txt
   python3 scripts/filetype/generate.py --providers target/debug/red --catalog target/filetype-catalog.txt
   ```

   The importer creates temporary files with filetype modelines, asks the
   binary which renderer each selects, and groups the answers in
   [PROVIDERS.md](../../docs/filetype-detection/PROVIDERS.md). The query
   uses an isolated configuration and never installs a language pack.

## Updating Neovim

- Review upstream runtime, test and license changes before updating the pins.
  The [upstream notice](../../licenses/neovim.txt) covers the imported data.
- Inspect the named handlers, anonymous callbacks, wrappers and line ranges
  in [registry.lua](registry.lua), [fixtures.lua](fixtures.lua) and
  [generate.py](generate.py). New declarations should fail the import until
  the translation and test coverage are explicit.
- Keep the handwritten Rust decisions in
  [red-filetype](../../crates/red-filetype/src/lib.rs) aligned with the source.
  Refresh the [handler checklist](../../docs/filetype-detection/handlers.tsv)
  and [rule inventory](../../docs/filetype-detection/rules.tsv) when the
  version changes. Recheck the malformed pattern and equal-priority ties.
- Run the offline suite and the editor integration tests. Keep intentional
  Red extensions, such as additional `env` flags, separate from the pinned
  reference behavior.
