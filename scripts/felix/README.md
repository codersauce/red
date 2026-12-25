# Felix reference smoke test

Run the official Helix 25.07.1 editor through a two-buffer editing workflow. The runner verifies the release archive against its pinned SHA-256 digest, extracts its bundled runtime into a temporary directory, and launches Helix in an isolated tmux session with fresh user and project configuration.

On Apple Silicon, with Python 3.12+, tmux, and the GitHub CLI installed, run these commands from the Red repository root.

```sh
mkdir -p ~/.cache/red-felix/reference
gh release download 25.07.1 --repo helix-editor/helix \
  --pattern helix-25.07.1-aarch64-macos.tar.xz \
  --dir ~/.cache/red-felix/reference --skip-existing
python3 scripts/felix/reference_smoke.py \
  ~/.cache/red-felix/reference/helix-25.07.1-aarch64-macos.tar.xz > reference-trace.json
```

The trace selects two matches with the regex prompt, changes both to `bar`, switches documents and back, then undoes and redoes the change. At each checkpoint the runner waits for the expected visible line, mode, active document, and selection count. It reads tmux's pane without sending inspection commands to Helix. A mismatch times out with the last visible frame. A successful run writes the captured frames and archive identity to standard output.

Build the state observer once from the pinned checkout. Apply the patch to a clean checkout at that revision. Keep the observer separate from both production binaries.

```sh
git clone https://github.com/helix-editor/helix.git ~/.cache/red-felix/hx-source
git -C ~/.cache/red-felix/hx-source checkout --detach a05c151bb6e8e9c65ec390b0ae2afe7a5efd619b
git -C ~/.cache/red-felix/hx-source apply "$PWD/scripts/felix/helix-observer.patch"
(cd ~/.cache/red-felix/hx-source && HELIX_DISABLE_AUTO_GRAMMAR_BUILD=1 RUSTUP_TOOLCHAIN=stable cargo build --locked -p helix-term --bin hx)
cargo build --locked --features helix --bin red
python3 scripts/felix/reference_smoke.py ~/.cache/red-felix/reference/helix-25.07.1-aarch64-macos.tar.xz \
  --observer ~/.cache/red-felix/hx-source/target/debug/hx --candidate target/debug/red > comparison.json
```

The runner compares the observer with tracing disabled and enabled against the release's visible frames, checks all 17 reference events against the fixture, and exercises Red at the same 11 terminal checkpoints. Separate traces compare five paging frames and eight repeat checkpoints, including undo after a counted repeat in another document opened in a split.

The search-prompt trace checks the bottom row and terminal caret in both editors while recalling a previous query, moving inside it, inserting a wide character, deleting it, and cancelling. It also checks the search-history menu, Tab and Shift-Tab wraparound, and the visible query and caret after narrowing and widening the terminal. The per-key fixtures also compare the prompt text and its UTF-8 cursor offset against the observer after every key, including bracketed paste and history traversal in a selection prompt.

Two split-view traces search the same document independently in each pane. One uses 100 numbered lines. The other uses a single line that wraps across 100 display rows. Each row contains a tab, a joined emoji, a CJK character, and a zero-width space, so the expected tags also check where both editors break the line. Separate per-key fixtures move onto adjacent zero-width spaces, extend a selection across rows, and replace the selected character. Both split traces check every visible row in each pane during preview, after accepting a search, and after canceling with Escape or Ctrl-C. The per-key wrapped paging and search fixtures also check the character offset at the top of the viewport, which can fall partway through a line.

The unwrapped horizontal scrolling trace compares both editors in a 24-cell document window. An ASCII ruler on the second line identifies the visible columns after each move. The other two lines check a joined emoji clipped at either edge, tabs, CJK text, and the actual insert caret after the emoji.

The clipboard trace uses an isolated OSC 52 transport in both editors. It checks multi-selection and primary-only yanks, paste before and after, replace, and undo. When another application appends to a previous Red yank, Red uses the complete external text. This approved difference from Helix 25.07.1 is exercised through the attached clipboard client. The completion-repeat trace accepts two distinct language-server candidates during one Insert session, switches documents, repeats twice, and checks undo and redo.

The completion trace exercises 45 checkpoints with two active selections. Up, Tab, and Ctrl-P cycle through candidates. The language server still sees the original document during preview. Ctrl-C discards the preview and keeps any filter text typed at both cursors. Typing or pressing Escape with a candidate selected accepts the preview before processing the key. One candidate requires deferred resolution.

The snippet-stops trace replaces four mirrored defaults across two selections, navigates to the two independent second stops, and verifies that replacing an enclosing placeholder skips its removed child.

The trace also accepts a snippet at both selections, replaces two successive placeholders, and undoes the changes. Undo after accepting a filtered completion restores the text from the time of the request. Dot repeats the saved completion at the primary cursor and replays ordinary typing at both cursors. The language server independently verifies the resulting document and counts completion requests during repeat. Helix 25.07.1 crashes when advancing from the second replaced placeholder to the final stop in this trace. A Red regression advances to that stop and types at both cursors.

The pending-input cases compare Normal and Select mode after every key. They cover modified character arguments, counts before and inside prefixes, canceled finds, bracketed paste while waiting for an argument, and counted motion repeats across multiple selections. Enter searches for a line ending across LF and CRLF while retaining the previous character motion for `Alt-.`.

A terminal trace also cancels a counted Space command, sends bracketed paste while the leader is pending, and checks the next edit in both panes after a counted window prefix.

The selection fixtures compare counts, range direction, and which selection stays primary after merging, trimming, filtering, or copying. Copies cover short lines, tabs and wide characters, selections spanning more than one line, and mixed LF and CRLF with a standalone carriage return or Unicode separator.

A terminal trace checks the messages shown when a regex or removal would leave no selections, then edits the preserved selection.

The whole-line selection fixtures cover counts, reversed selections, and files that mix CRLF and LF with a standalone carriage return or Unicode separator inside a line.

The text-object fixtures exercise inner and around selections for words, paragraphs, quotes, and nested delimiters. They include backward selections, Unicode delimiters, unmatched selections in a multi-cursor edit, counted searches, and CRLF paragraph separators.

The Red integration test compares directed selections, primary index, mode, register values, pending prefixes, text, and active document at each event. To replay the manual workflow in disposable files, run `sh scripts/felix/try-workflow.sh "$PWD/target/debug/red"`.

The [coverage inventory](coverage.toml) maps the M1 commands to per-key cases and paired terminal checkpoints. CI checks that each listed counted command starts with a real count in both Normal and Select mode, and each Insert alias is observed in Insert mode. CSI-u input distinguishes Ctrl-I from Tab and Shift-Backspace from Backspace. CI rejects missing or duplicate cases, missing fields, and a dropped event or reversed selection in the observer fault check. The per-key suite uses a separate isolated session per case. Each includes its initial text and the input prefix leading up to every observation. It checks that Helix received the intended keys and includes CRLF, empty files, an EOF selection, combining marks, ZWJ emoji, counts and direction changes. Run the stored fixtures with `cargo test --locked -p felix-core` and `cargo test --locked -p red --features helix --lib editor::felix`. Paging and long-distance search cases also compare the top visible row. Repeat cases compare the recorded insert keys, including after undo and redo. To compare a fresh trace, extract the verified release runtime, run `scripts/felix/scenarios.py` with Python and its `--observer`, `--runtime`, `--seed` and `--steps` options, then pass the output file to the same tests through `FELIX_SCENARIOS`. The Felix conformance workflow does this on pull requests and runs a longer motion sequence on candidate pushes and nightly builds.

To exercise the real LSP delivery path, run the following with a Helix-enabled binary. A local test language server applies Red's incremental updates independently. The runner checks the server's final document hash and the bytes Red saved to disk after deleting eight selections in a Unicode file opened in a split.

```sh
python3 scripts/edit_replay_bench.py --binary target/debug/red --scenario felix-change \
  --lines 300 --block-rows 8 --lsp incremental --split --unicode
```

See the [milestone acceptance criteria](../../docs/HELIX_IMPLEMENTATION_PLAN.md) for the remaining command families and host workflows.

### Ordinary typing and cursor latency

Run from the repository root on an idle machine with Python 3.11 or newer. Build the same revision with the same dependencies in both profiles. On the reference Mac, set `CARGO_RESOLVER_LOCKFILE_PATH="$PWD/target/red-local/Cargo.lock"` in the environment of the Cargo commands. The local override is recorded in [input-baseline.json](input-baseline.json).

```sh
CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 cargo build --locked --features helix --bin red
CARGO_INCREMENTAL=0 cargo build --locked --release --features helix --bin red
sh scripts/felix/input-matrix.sh target/debug/red target/release/red target/felix-perf/results local
python3 scripts/felix/performance.py --binary target/debug/red
```

The matrix alternates editing-model order across five repetitions. Each run sends 100 warmup inputs followed by 1,000 measured inputs and writes its raw observations to a separate JSON file. A sample ends when a complete PTY frame shows the expected source position. Each run also saves and compares the entire disposable fixture. The gate compares the median of the five run percentiles to the [recorded calibration](input-baseline.json). Absolute timings are specific to the reference machine. CI checks behavior and redraw counts.

For a quick investigation, substitute a real file with `--source`. The runner copies it and edits only the copy. Use an unindented, nonempty line with text to its right for this workload. To include project discovery, pass `--project-root "$PWD"`. The scratch copy then lives under the project's existing `target` directory.

```sh
python3 scripts/felix/input_bench.py --binary target/debug/red --model helix \
  --source README.md --line 4 --scenario typing --cols 200 --rows 60 \
  --events 40 --warmup 4 --perf-mode trace
python3 scripts/felix/input_bench.py --binary target/release/red --model helix \
  --scenario horizontal --events 40 --warmup 4 --burst --burst-ms 10
```

To reproduce the image-rendering regression, copy the README screenshot alongside the disposable document. This check waits for the Kitty pixel upload before the measured keys, then fails if an unchanged image is encoded again. `image` in the result says how long the upload, the decoding and the encoding took. A PTY is sufficient. Run it with either `--scenario typing` or `--scenario vertical`.

```sh
python3 scripts/felix/input_bench.py --binary target/debug/red --model helix \
  --source README.md --source-asset docs/images/editor-overview.jpg \
  --line 4 --scenario typing --cols 152 --rows 94 --events 12 --warmup 4 \
  --perf-mode trace --config-override markdown_images=kitty --verify-image-reuse
```

The paced burst reports time through the last expected frame and time from the last write until that frame. Motion reverses direction and ends on a distinct row and column. The document marker verifies the destination. On macOS, add `--sample FILE` to a longer diagnostic run to collect a separate process sample. Compare gating runs with instrumentation disabled.

## M2 register comparisons

The register corpus runs separately from the accepted M1 motions fixture. Generate it with the same pinned observer and release runtime, using `scripts/felix/scenarios.py --suite registers --observer <hx> --runtime <runtime>`. Compare the output with `scripts/felix/fixtures/registers.json`. Run `cargo test -p felix-core --test reference reference_registers` and `cargo test --features helix --lib registers_match_reference_at_every_key` to exercise the standalone engine and Red chooser. The paired terminal runner also yanks into a named register, switches documents, inserts it with Ctrl-r and undoes the insertion in both editors.

The 16 cases compare 366 per-key observations across named and built-in registers, Insert replay, directed selections, and the search register used by `n` and `N`. Search prompts compare their text, caret and candidates after each key. The copy command also exercises missing, read-only and empty slots. The observer binds F12 for that case. In Red, open `Space ?` and select **Copy between registers**, then type the source and destination register names.

The clipboard trace exercises the system and primary targets independently in both terminals. Red’s provider tests cover external clipboard changes, rejected writes before deletion, and reads after attaching a different client. On Linux, run `xvfb-run -a cargo test --features helix --lib native_primary_selection_is_independent_of_system_clipboard -- --ignored` to exercise the desktop provider on an isolated display.

### M2 macro comparisons

Press `Q` to start recording in the default register (`@`), press `Q` to finish, then use `q` to replay. To record into register `a`, type `"aQ`. After stopping, `"a2q` replays it twice. Each edit keeps its normal undo boundary. You can replay a recording in another document or paste its key notation from a register.

Run `scenarios.py --suite macros --observer <hx> --runtime <runtime>` and compare the output with `fixtures/macros.json` in this directory. The 17 cases check 230 physical inputs against Helix 25.07.1. Both `cargo test -p felix-core --test reference reference_macros` and `cargo test --features helix --lib macros_match_reference_at_every_key` replay that corpus. The paired terminal smoke checks the recording indicator, document switching, counted replay, and individual undo steps.

A recording stores physical keys. A nested replay stores the invocation, and a bracketed paste edits the document without adding its contents to the recording. Red applies its 10,000-key playback limit across the entire counted and nested invocation. Input in a sensitive dialog is excluded. A replay that reaches a focused panel or the workspace manager stops before sending it another key.

### M2 broad compatibility

Each generator starts the pinned Helix observer in disposable workspaces. Point `HX` at the observer and `HX_RUNTIME` at the extracted 25.07.1 release runtime. The same captures run against Red through its document input dispatcher.

```sh
out=$(mktemp -d)
for suite in registers macros structure shell navigation comments increments; do
  python3 scripts/felix/scenarios.py --observer "$HX" --runtime "$HX_RUNTIME" --suite "$suite" > "$out/$suite.json"
  cmp "scripts/felix/fixtures/$suite.json" "$out/$suite.json"
done
cargo test --locked -p felix-core
cargo test --locked -p red --features helix --lib editor::felix -- --test-threads=1
```

The paired terminal traces `broad`, `syntax-native`, `embedded` and `history-view` combine multiple commands. They surround two selected words, pipe them through a shell and undo the edit, and exercise a Rust function text object, expansion inside a Markdown code fence, comment toggling, visible word jumps and chronological undo across branches. The NeoTree plugin and language-server tests run through the full Red test suite.

Shell commands run in Red’s working directory. Each pipe or predicate receives the corresponding selection on stdin. Insert and append run once and reuse the result. Red collects all outputs before applying an undoable edit and limits output to 8 MiB per stream and across the collected fragments. Moving or editing during a command invalidates the result. In the originating document, Ctrl-C cancels the command and its queued macro continuation. On Unix, cancellation terminates the process group. On Windows, Red terminates the immediate shell process. The live shell fixture uses POSIX commands on macOS and Linux.

The tutor regressions replay a single-digit selection, counted and multi-selection increments and decrements, formatted dates and times, and comment toggles using the pinned observer. The paired terminal scenarios `tutor-splits` and `tutor-picker` check window placement, active file, and return to a single window after picker input.

## helix-cm6 key-sequence cases

[helix-cm6](https://github.com/Kosyakssss/helix-cm6) generates thousands of short Helix key sequences: a hand-written suite of about 280 sequences on 16 sample texts, seeded fuzz suites, and the language suites `md` (Markdown) and `code` (Rust, TypeScript, JSON, TOML and Bash samples). `scripts/felix/cm6/run.py` exports those cases from a pinned helix-cm6 checkout at run time, so none of its files are committed here. It runs each case in Helix 25.07.1 through `cm6/oracle.rs`, a Helix integration test that opens the text as `example.txt` (or `example.md`, `example.rs` and so on for language cases, with only those grammars built), sets the selections and records the final text, directed selections, primary index, mode and `"` register. Red then replays each case through its document input path in `src/editor/felix/cm6.rs` and compares the same fields.

```sh
python3 scripts/felix/cm6/run.py hand fuzz:1            # what pull requests run
python3 scripts/felix/cm6/run.py hand fuzz:1 fuzz:2 fuzz:3 fuzz:4 fuzz:5 md code   # nightly and pushes
python3 scripts/felix/cm6/run.py --no-baseline --report report.json hand
python3 scripts/felix/cm6/run.py --update-baseline hand fuzz:1 fuzz:2 fuzz:3 fuzz:4 fuzz:5 md code
```

The runner needs Git, Cargo and Bun. It clones both pinned repositories into `~/.cache/red-felix/cm6` and caches Helix's results there per case set. [baseline.txt](cm6/baseline.txt) lists the cases known to differ. The run fails when a case outside it differs, or when a listed case starts passing, so remove fixed cases with `--update-baseline`. Language cases use the languages Red has a grammar for; cases in other languages are left out.
