# Automatic filetype detection in Red

**Give Red and Revide one document detector.** Use Neovim 0.12.6 as the
reference, generate the built-in rule tables and port their decision
functions to Rust. Keep the detected filetype independent of which grammar
is installed.

**Start with generic configuration highlighting.** It addresses the Ghostty
example and exercises the full path from detection to visible colors.

This proposal targets Red and Revide at `0621bc70`. No editor behavior has
changed. See the [investigation](filetype-detection/RESEARCH.md),
[rule inventory](filetype-detection/rules.tsv) and
[additional test inputs](filetype-detection/probes.jsonl).

## What counts as parity

- For ordinary files, reproduce the pinned Neovim filetype, fallback flag
  and relevant dialect information given the same path, text and preferences.
  Cover no match, new files, standard input, and detection requested again.
- Keep a type such as `python` visible even without its language pack.
  Installing a compatible pack should add highlighting without changing the
  detected type. Track **recognition** and **highlighting** separately.
- Keep explicit buffer choices and user associations. Test stock behavior
  first, then test Red-specific defaults, installed packs and user overrides.
- Provide equivalents for custom detectors. Arbitrary third-party Vimscript
  and Lua can invent types or perform other actions. Compatibility with
  every possible plugin is open-ended.
- Track later modelines and file readers separately from the core matcher.
  Syntax scripts, indentation plugins and language servers have independent
  behavior. This work includes a `conf` highlighter and a provider inventory
  for the other detected types.

## Ownership

```mermaid
flowchart TD
    Input["Document name, available lines and filesystem facts"] --> Rules["Filetype resolver"]
    Registry["Built-in rules, language packs and user settings"] --> Rules
    Rules --> Result["Buffer result with type, dialect, source rule and fallback flag"]
    Result --> Selection["Apply explicit buffer choices"]
    Selection --> Edit["Status line, comments and indentation"]
    Selection --> Provider["Select an available syntax provider"]
    Provider --> View["Highlighting, structural editing and previews"]
```

- Add a resolver under `src/language/` to the existing immutable
  [`LanguageRegistry`](../src/highlighter.rs#L142-L149). Reuse
  [configuration and package assembly](../src/language.rs). Keep theme,
  parser, grammar approval and query loading in their existing owners.
- Let the editor cache a buffer's automatic result. Give standalone
  previews the same resolver with either a full document, a partial view
  with real line numbers, or just a name. Missing lines are unknown.
- Preserve the original type string. Resolve a provider by exact ID, then
  an explicit alias or tested compatibility mapping. Examples include
  `javascriptreact` → `jsx`, `typescriptreact` → `tsx`, `ps1` →
  `powershell` and `sh` → `bash`. Keep the shell dialect. Preserve
  dotted names like `typescript.glimmer` without relaxing validation of
  executable language packs.
- Keep `SyntaxSelection::Auto`, `Language` and `Off` buffer-local.
  A forced language wins. `Off` suppresses colors and structural operations
  while keeping the detected editing settings. Automatic results never mark
  the buffer dirty or enter the undo history.

## Matching and overrides

Use [Neovim's order](https://github.com/neovim/neovim/blob/v0.12.6/runtime/lua/vim/filetype.lua#L3204-L3309).

1. **Check exact names.** Try the absolute path, then the basename.
2. **Try higher-priority patterns.** Match nonnegative priorities in descending order.
3. **Check the extension.** Preserve case and dotfile behavior.
4. **Try lower-priority patterns.** Match negative priorities in descending order.
5. **Inspect content.** Choose the interpreter or text path. Some earlier
   name rules also inspect contents and can decline.
6. **Try generic configuration.** Return a replaceable `conf` guess.
   Otherwise leave the type unset.

At the same selector and priority, explicit user mappings win over package
and built-in mappings. Preserve existing case-insensitive user extensions.
Check case-sensitive stock keys before Red's lowercase built-in fallback.
Keep extra Red interpreters and `env` forms. Registering a parser for
TypeScript should leave the XML branch for `.ts` intact. Only an explicit
association should replace that decision. Preserve the existing behavior
when users replace an entire list of selectors.

Use declaration order for equal-priority stock rules. Record a specific
override when needed for a known overlap, such as Asterisk voicemail.
Keep the reference outputs and Red's chosen result in a test.

## Implementation order

### 1. Establish the reference tests

- Create a development-only importer and test runner. Pin the
  [upstream source](https://github.com/neovim/neovim/tree/v0.12.6/runtime/lua/vim)
  by tag and hashes. Review the [Neovim license](https://github.com/neovim/neovim/blob/v0.12.6/LICENSE.txt)
  and file-specific notices before redistributing any derived code or data.
- Collect the upstream filename, content and scenario tests. Reuse the 601
  [replayable probes](filetype-detection/RESEARCH.md#replay-the-additional-probes). Use a fresh current Neovim buffer, the
  name as opened and any returned callback. Check the final `filetype`
  on real opens separately from `vim.filetype.match`.
- Store inputs, dialects, expected IDs, fallback flags and rule locations.
  Report which rules lack a working example and which branches remain
  untested. Normal Red builds and tests should run offline without Neovim.

**Acceptance.** Reproduce the measured baseline. Account for every table
entry, the malformed upstream pattern and the known tie. Fail the importer
when an unfamiliar declaration, wrapper or pattern would be dropped.

### 2. Make Ghostty work through the shared resolver

- Introduce the cached result and move Red's existing basename, extension
  and shebang decisions behind it. Replace the duplicate first-line logic
  in [`buffer_language_id`](../src/editor.rs#L6016-L6034) and
  [`current_language_id`](../src/editor.rs#L17509-L17523).
- Add the weak `.conf` or column-one `#` check over lines 1–5.
  Keep broad automatic fallback in preview until the stronger rules are in
  place. Otherwise an unsupported script beginning with `#` could be
  misclassified during rollout.
- Add `conf` to the [specialized highlighters](../src/highlighter.rs#L106-L113)
  and `# %s` to the comment defaults. Scan each line for comments starting
  at column 1 or after whitespace, single- and double-quoted strings,
  escaped quotes and backslashes, and `TODO`, `FIXME` and `XXX` in comments.
  Reuse theme styles and return UTF-8 byte spans. Leave bare values alone.
- Show the detected type in the existing [status line](../src/editor/rendering.rs#L4283-L4287).
  Show the rule, fallback status and available provider in the syntax picker.
  Keep `:syntax conf`, `:syntax auto` and `:syntax off` usable without a pack.

**Acceptance.** In Red and Revide, open a copy of the Ghostty example.
Verify the label, comment and quoted string colors. Check line 5 versus 6,
indented comments, `text#text`, `"# in a string"`, Unicode, incomplete
quotes, edits, undo, scrolling, forced syntax and disabled syntax. Compare
actual spans against `confComment` and `confString` in clean Neovim.

### 3. Generate all name and path rules

- Extract the 2,462 entries and their source locations from the pinned
  registry. Read the declarations as well as `vim.filetype.inspect()` to
  retain handlers, ordered alternatives, wrappers, parents and priorities.
  Generate data for the 1,939 direct types and 244 guarded fixed types.
  Give the remaining 279 entries typed actions that share handler functions.
- Preserve the typed name and absolute path, both separators, `~`, symlinks,
  case distinctions, environment expansion and captures. Keep the 25 parent
  groups to skip irrelevant patterns. Match both stages around the extension
  lookup. Retry shortened backup names only while the name gets shorter.
- Translate the finite set of built-in Lua pattern constructs at generation
  time. Use Red's Rust regex dependency for equivalent expressions and
  explicit predicates for exceptions. Keep shipped data separate from
  hand-written decisions. Avoid a running Neovim process or a Vim API
  emulation layer inside Red.

**Acceptance.** Test every name/path entry. Exercise `.c` versus `.C`,
`.env`, `Dockerfile.dev`, `Cargo.lock`, `tsconfig.test.json`, Git/Cargo/Kubernetes
paths ending in `config`, `.rs.in`, backup chains and missing environment
variables. Keep `README.MD` and Red-specific associations working.

### 4. Port the conditional and content decisions

| Work to split into reviewable changes | Required coverage |
| --- | --- |
| Interpreters | All 42 patterns, shell branches, Tcl wrappers, Windows paths, `env` forms, numeric versions and interpreter lookup in the extension table |
| Text signatures | All 56 entries with line ranges, case rules and the five functions, plus shell, Zsh, CVS and locale checks outside the table |
| Ambiguous names | Every named and inline decision, first-line test and ordered alternative. Test every distinct answer, default and decline |
| Dialects and preferences | Preserve relevant callback effects as typed metadata. Map each of the 49 upstream settings to a Red preference, association or documented default |
| External context | Inject file existence, executable status, nearby files and directory facts. Test M4, Hare, udev, modutils and pacman with isolated fixtures |

Use the [checklist of 108 detector exports](filetype-detection/handlers.tsv)
and inspect the private helpers they call. Test Vim regex behavior explicitly, including word boundaries,
lookarounds, captures, case, substitutions and Lua fallback. Convert complex
expressions into small Rust checks where necessary. Treat the malformed Vim
pattern as a recorded no-match for this version.

**Acceptance.** Compare raw filetypes, fallback flags and dialects on the
reference cases. Add positive and negative fixtures for every branch absent
from the inventory. Examples include the five `.m` outcomes, XML/TypeScript,
shell dialects, a late Terraform declaration and missing or denied filesystem
access.

### 5. Connect the editor, previews and extension points

| Consumer | Change |
| --- | --- |
| [Editor](../src/editor.rs), [bracket matching](../src/matchit.rs#L96-L103) | Read one result for colors, comments, tab settings, matching, text objects and indentation. Remove the separate Rust suffix check. Preserve explicit extension settings. |
| [Picker](../src/ui/picker.rs#L198-L224), [read-only preview](../src/editor/readonly_preview.rs#L307-L317), [Explore](../src/editor/explore_ui.rs#L652) | Use document context when available. Keep a filename-only answer provisional. Respect an explicit preview language. |
| [Diff](../src/plugin/workspace.rs#L2146-L2164), [Markdown file preview](../src/ui/markdown.rs#L716) | Resolve each source document or diff side once. Never treat a visible hunk or viewport as line 1. Keep explicit code-fence language lookup separate. |
| [Save](../src/editor/save.rs#L480-L535), [LSP](../src/lsp/manager.rs#L337-L354) | Preserve formatter and language-server selectors, multiple server attachments and trust checks. Keep automatic tool launch behind explicit routing. Test whitespace trimming exclusions and Save As. |
| [Language config](../src/config.rs#L1145-L1176), [package loading](../src/language.rs) | Add full-path and prioritized pattern associations, interpreter and content conditions, preference overrides and a way to replace weak guesses. Reuse the existing validation and atomic reload path. |

- **Custom rules.** Support the live TCSS, Husk, Rhai and EJS rules as
  optional associations. KDL is already a stock rule. For decisions that
  need code, design an opt-in Red plugin callback with bounded input, a
  priority, a return value or decline, and an explicit override policy.
  Keep it off the rendering path. Never source a user's Neovim configuration
  automatically. If a public host API change is needed, check the released
  and pending API versions and follow the repository's compatibility policy.
- **Modelines.** Parse literal `ft`/`filetype` and `syn`/`syntax` hints
  in the enabled first and last lines. Test both modeline forms, version
  guards, disabled modelines, overlapping ranges and the separate help
  rule. A syntax hint changes only the provider. Restrict values to safe
  names. Never evaluate expressions or commands from document text.
- **File readers.** Let a reader supply its virtual type or rerun detection
  with the decoded name and text. Track compressed files, archive members,
  archive listings and ShaDa explicitly. Mark absent readers as gaps in
  opening those files. Keep decoder implementation and process execution
  outside the detector.

**Acceptance.** The same complete document gets the same result in Red,
Revide and previews. User rules can replace weak guesses. Test partial input,
missing grammars, successful and failed reloads, renamed files, symlinks,
session restoration and explicit overrides. A new guess alone cannot start
an external command, approve native code or rewrite the file.

### 6. Check performance and enable automatic detection

- Read only the lines a rule needs. Cache the result by buffer identity,
  path, relevant contents, options and registry generation. Reuse it across
  windows. Invalidate on relevant edits, undo, rename, explicit redetection
  and language reload. Reuse the existing viewport cache for color spans.
- Run expensive scans and filesystem probes outside rendering. Use an
  immutable snapshot and discard stale answers. If a foreground budget is
  exhausted, keep the result provisional and finish asynchronously. Avoid
  silently truncating a handler to the first 100 lines.
- Measure cold open, time to visible colors, typing, scrolling and picker
  navigation on macOS, Linux and Windows. Compare with the same build,
  documents and window sizes on the baseline. Include a huge first line,
  a large `.tf` file, a renamed symlink and a directory with slow metadata.
  A redraw without relevant changes should perform zero detection scans.
- Enable the complete automatic path when the reference tests and Red's
  existing language tests pass. Check actual colors in both clients.
  Run `cargo clippy --all-targets --all-features -- -D warnings` before
  pushing Rust changes.

## Completion and maintenance

- **Detection coverage.** Account for all 2,560 entries and the decisions
  outside the tables. Require zero unexplained differences on the upstream
  cases, local probes and branch fixtures. List each deliberate deviation
  with its input, reason and expected Red result.
- **Provider coverage.** For each detected ID, list a bundled renderer,
  compatible provider, available pack or missing renderer. Prioritize gaps
  exposed by the tests, such as JSONC, Git configuration, INI and diffs.
  Test new providers independently against expected spans. Keep grammar
  installation and approval explicit.
- **Updates.** On a new Neovim release, regenerate the tables and fixtures
  in a reviewable change. Diff added, removed and changed keys, handler
  bodies, priorities, preferences and outputs. Fail validation on an
  unmapped handler. Revisit known quirks when the pinned source changes.
