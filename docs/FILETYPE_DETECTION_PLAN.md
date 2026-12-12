# Automatic filetype detection in Red

Red and Revide now share a Rust port of the Neovim 0.12.6 filetype
detector. An extensionless Ghostty configuration with an opening comment
selects `conf`. Both clients show the type, style comments and quoted
strings, and use `# %s` for commenting.

- [Try detection and configure overrides](LANGUAGES.md#check-a-filetype)
- [Read the baseline investigation](filetype-detection/RESEARCH.md)
- [Check built-in and optional renderers](filetype-detection/PROVIDERS.md)
- [Refresh the pinned data](../scripts/filetype/README.md)

## Ownership

```mermaid
flowchart TD
    Config["User configuration and installed packages"] --> Registry["Language registry"]
    Tables["Generated Neovim rules and Rust handlers"] --> Resolver["Filetype detector"]
    Registry --> Resolver
    Doc["Document path, text and available filesystem facts"] --> Resolver
    Resolver --> Cached["Automatic result per buffer"]
    Cached --> Selection["Apply buffer overrides"]
    Selection --> Editing["Status line, comments and indentation"]
    Selection --> Syntax["Choose an installed syntax provider"]
    Syntax --> Display["Highlighting and structural editing"]
    Resolver --> Preview["Previews and command-line inspection"]
```

| Owner | Responsibility |
| --- | --- |
| [red-filetype](../crates/red-filetype/src/lib.rs) | Match names, inspect text, record the reason, dialect and fallback status, and read literal modelines. |
| [Language assembly](../src/language.rs) | Combine package defaults and user settings. Reject invalid changes before replacing the active registry. |
| [Language registry](../src/highlighter.rs) | Map the detected name to a registered syntax provider. Keep parser loading and trust decisions separate. |
| [Buffer manager](../src/editor/buffer_manager.rs) and [cache](../src/language/detection.rs) | Share one result between windows. Retire stale results on edits, path changes, close and registry replacement. |
| [Editor](../src/editor.rs) | Apply explicit syntax choices. Recheck on `:syntax auto`. Keep editing settings when highlighting is off. |
| [Configuration highlighter](../src/highlighter/configuration.rs) | Return styled UTF-8 byte ranges for comments, strings, section headers and keys. |
| [Terminal rendering](../src/editor/rendering.rs) and [Revide bridge](../crates/revide/src/bridge.rs) | Present the same styled rows and status information. |

## Implementation decisions

### 1. Pin a reference that can run offline

The importer converts the 2,462 name and path registrations into Rust
lookups and grouped pattern tests. It also imports the 42 interpreter
patterns and direct text signatures. Handwritten Rust handles multi-line
tests, context checks, callbacks and exceptional expressions. The source
digests and declaration order are pinned. Builds and ordinary tests need
no Neovim installation.

- [Inventory of 2,560 entries](filetype-detection/rules.tsv)
- [Conditional handler checklist](filetype-detection/handlers.tsv)
- [Generated lookups](../crates/red-filetype/src/generated.rs)
- [Upstream data and comparison tests](../crates/red-filetype/tests/parity.rs)

### 2. Keep detection independent of coloring

A recognized type remains visible even if its grammar is unavailable.
For example, `javascriptreact` uses the JSX parser and `sh` can use the
Bash parser. The raw type retains its name and dialect. A syntax-only
modeline changes the renderer while leaving editing preferences alone.

Generic `conf` highlighting is line-local. A leading or whitespace-delimited
`#` starts a comment outside quoted strings. Bare values are plain.
INI-style files also color section headers and keys. JSONC uses the JSON
grammar with comments. Standalone diffs share the Git commit diff styles.

### 3. Preserve [Neovim's matching order](https://github.com/neovim/neovim/blob/v0.12.6/runtime/lua/vim/filetype.lua#L3204-L3309)

1. **Check exact names.** Try the absolute path and then the basename.
2. **Match higher-priority patterns.** Try nonnegative user priorities and
   built-in patterns. Keep the original spelling of a symlink.
3. **Check the extension.** Respect case-sensitive stock choices. Explicit
   Red extension associations remain case-insensitive.
4. **Match lower-priority patterns.** Run negative-priority rules after
   extension matching. Backup handlers retry a strictly shorter name.
5. **Inspect content.** Use the interpreter branch for `#!`. Otherwise
   test the text signatures. A name rule can also inspect the document.
6. **Resolve weak results.** Fallback-only user rules can replace a generic
   configuration guess. The default fallback accepts a lowercase `.conf`
   suffix or any `#` in column one of lines 1–5.
7. **Apply explicit hints.** Read literal modelines, then honor a manual
   syntax choice. Do not treat a modeline or callback as a tool selector.

### 4. Keep contextual work outside rendering

The [conditional rules](../crates/red-filetype/src/handlers.rs) use their
own inspection limits. The [content stage](../crates/red-filetype/src/contents.rs)
uses up to 100 lines plus the last line. Foreground decisions use a bounded
view of the rope. If a handler needs more text, a filesystem check or a
configured Lua callback, a worker finishes the check on a shared snapshot.
Only the matching cache entry can publish the answer. Scrolling an unchanged
document reuses the decision.

A local reader can supply [filesystem facts](../crates/red-filetype/src/context.rs).
For example, an adjacent `configure.ac` can change an M4 file's type. A
directory lookup runs only when its rule requires it. No path lookup for a
grammar or executable follows from a guess.

### 5. Use the available context in each surface

- [Picker](../src/ui/picker.rs) caches the language with the document.
  A partial preview uses a real prefix. A diff uses the contiguous prefix
  of each [source projection](../src/plugin/workspace.rs).
- [Explore](../src/explore/index.rs) resolves the file contents before
  indexing a candidate. This matters for shebangs and XML files ending
  in `.ts`.
- [Read-only splits](../src/editor/readonly_preview.rs) accept a language
  hint or a filename. Markdown fences still use explicit language names.
- [LSP routing](../src/lsp/manager.rs) retains its document selectors.
  [Saving](../src/editor/save.rs) selects a formatter using explicit
  associations. The CLI reports the result without starting an editor.
- A custom rule can run a user-configured Lua callback in a bounded
  environment. This is independent of the public Red plugin host protocol.

### 6. Verify changes and record boundaries

```fish
cargo test --locked -p red-filetype
cargo test --locked -p red --lib filetype
cargo test --locked -p red --test filetype_detection
cargo test --locked -p revide extensionless_config
cargo test --locked -p red --test architecture
cargo clippy --all-targets --all-features -- -D warnings
```

The reference suite covers 2,438 upstream table cases, 313 recorded buffer
scenarios and 601 supplemental inputs. Regression tests also cover offscreen
edits, delayed answers, explicit overrides, failure during reload, comments,
quoted text, and provider selection in the native frame.

The following differences have explicit boundaries.

- Red retains its extra interpreter aliases, lowercase extension fallback
  and additional `env` flags. User-selected patterns use Rust regex syntax.
- Equal-priority upstream rules can have unstable order. Red uses source
  order with a more specific Asterisk voicemail rule first. The malformed
  Vim-script signature is a no-match in this version.
- The port handles document filetypes and literal modeline hints. It does
  not run Neovim startup files, Vimscript, filetype plugins or arbitrary
  editor commands. A partial view may lack the lines needed for a decision.
- The detector accepts decoded text. Red has no general compressed-file,
  tar, ZIP or ShaDa buffer reader. Such readers would need to pass a decoded
  member name and contents or explicitly select a listing type. Filetype
  detection never decompresses a file or runs an external utility.
