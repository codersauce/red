# What Neovim detects when it opens a file

**Neovim chose generic `conf` for the Ghostty file.** The first line,
`# Look and feel`, triggered its last-resort rule. Neovide displayed that
result. Before this change, Red found no language and returned no highlight
spans. See the [current behavior](../LANGUAGES.md#check-a-filetype).

- [Implementation plan](../FILETYPE_DETECTION_PLAN.md)
- [Inventory of all 2,560 table entries](rules.tsv)
- [601 additional inputs with Neovim and Red results](probes.jsonl)

## Scope and evidence

The reference is **Neovim 0.12.6** with its default runtime. The Red baseline
is **0.14.0**, commit `0741f195`, with its bundled language registry. The
running Neovide instance also reported 0.12.6. Its extra rules are listed
separately below. The highlighter is unchanged in `0621bc70`, which includes Revide.

The investigation covers the type assigned to a document on open, including
ways that a later rule can change the result. File encoding, line endings,
indent detection, and languages embedded inside another language are separate
features. The set of built-in rules is finite. User functions, plugins and
even some built-in handlers can return new type names.

| Measurement | Result |
| --- | --- |
| Registered name, extension and path entries | 2,462 |
| Additional interpreter and text entries | 98 |
| Table entries observed returning a type | **2,559 of 2,560** |
| Upstream table cases replayed in real Neovim buffers | 2,438 of 2,438 matched the expected result |
| Additional upstream tests run in Neovim | 71 passed, including 313 named buffer observations |
| Additional original probes | 601, including negative controls, preference overrides and boundary cases |

**This measures rule coverage.** A successful example of a handler does not
exercise all of its branches. Some table entries share a handler. Some
decisions happen outside the tables.

## The decision order

The default [file events](https://github.com/neovim/neovim/blob/v0.12.6/runtime/filetype.lua)
call [`vim.filetype.match`](https://github.com/neovim/neovim/blob/v0.12.6/runtime/lua/vim/filetype.lua#L3204-L3309)
on read, new file and standard input. The first rule to return a type wins.
A handler can decline so the search continues.

| Order | Lookup | Direct types | Functions | Total | Example |
| --- | --- | ---: | ---: | ---: | --- |
| 1 | Exact absolute path | 75 | 1 | 76 | `/etc/profile` |
| 2 | Exact basename | 376 | 39 | 415 | `Cargo.lock` |
| 3 | Patterns with priority ≥ 0 | 395 | 16 | 411 | `tsconfig.test.json` → `jsonc` |
| 4 | Case-sensitive extension | 1,093 | 205 | 1,298 | `.c` → `c`, `.C` → `cpp` |
| 5 | Patterns with priority < 0 | 0 | 262 | 262 | A Git object under `.git/` |
| | **Name and path subtotal** | **1,939** | **523** | **2,462** | |
| 6a | Interpreter patterns when the first line starts with `#!` | 42 | 0 | 42 | `env -S python3 -u` → `python` |
| 6b | Text rules otherwise | 51 | 5 | 56 | A unified diff → `diff` |
| | **Table total** | **2,032** | **528** | **2,560** | |
| 7 | Generic configuration fallback | | | Outside the tables | `.conf` or a leading `#` |

### Names, paths and callbacks

- The [path matcher](https://github.com/neovim/neovim/blob/v0.12.6/runtime/lua/vim/filetype.lua#L2854-L2914)
  normalizes separators and expands `~`. It keeps the name as opened and an
  absolute path. A symlink opened as `.config/git/config` still identifies as
  `gitconfig`. A dotfile such as `.env` can match an extension.
- The 673 Lua patterns have 25 parent groups. A parent can match the typed
  name, absolute path or basename. A child containing `/` checks the typed
  and absolute paths. Otherwise it checks the basename. A missing environment
  variable disables that rule. Values are escaped before matching.
  The built-ins use `HOME`, `XDG_CONFIG_HOME` and `GNUPGHOME`.
- Higher priorities run first within each pattern stage. There are 411 at
  zero, one at −1 and 261 at negative infinity. Equal priority has no stable
  tie order. Captures can feed a callback.
- Of the 523 function entries, 244 just apply an ignore guard to a fixed
  type. Another 17 guard a callback. The rest comprise 221 named detector
  references, 12 suffix retries, 11 first-line tests, nine inline functions,
  seven ordered chains and two references to a shared `rc` check.
- Backups and templates can restart lookup on the shortened name. The
  [suffix list](https://github.com/neovim/neovim/blob/v0.12.6/runtime/lua/vim/filetype.lua#L1531-L1549)
  includes `.bak`, `.dpkg-bak`, `.dpkg-dist`, `.dpkg-old`, `.dpkg-new`, `.new`,
  `.old`, `.orig`, `.pacsave`, `.pacnew`, `.rpmsave` and `.rmpnew` as spelled
  upstream. Red uses the correct `.rpmnew`. There are separate rules for `.in`
  and trailing tildes. `configure.in` wins by exact name.

### Decisions that need file contents or context

The [detector module](https://github.com/neovim/neovim/blob/v0.12.6/runtime/lua/vim/filetype/detect.lua)
exports 108 functions. The registry refers to 103 by name, including through
wrappers. The other five are `asm_syntax`, `conf`, `match_contents`,
`printcap` and `shell`. Private helpers and inline functions also participate.

The [handler checklist](handlers.tsv) records the exported functions, their
source locations, fixed and observed answers, preferences and declines.
The probes and upstream scenarios reached all 108 exports and all 241
fixed handler–result pairs identified in this audit. A function can reach
the same answer through several branches. Values supplied by user settings
or embedded assembly hints are open-ended.

| Input | Decisions to preserve |
| --- | --- |
| An ambiguous extension | `.ts` checks for XML on line 1. `.m` distinguishes Objective-C, Octave, MATLAB, Mathematica and Murphi. `.h`, `.v`, `.pl`, `.mod`, `.cls`, `.html`, `.xml` and `.tex` have their own tests. |
| Shebang | Direct and Windows paths, common `env` switches and assignments, interpreter variants, shell dialects and Tcl wrappers. An unrecognized interpreter gets a lookup in the extension table. |
| Text without a shebang | Shell `:` and Zsh `emulate` checks precede the text table. It includes signatures for XML, HTML, YAML, PDF, mail, Git, language mode comments and diagnostic tools. Five functions check diffs, M4, strace, DNS/BAAN and gprof. CVS and locale rules run afterward. |
| Line positions | Generic content matching reads the first 100 lines and the last line of a longer buffer. Individual handlers have their own windows. Examples include Objective-C headers through line 200, Verilog/Coq through 500, Make through 1,000 and TeX ranges reaching line 2,000. |
| Long scans | Some handlers seek the next nonblank line or scan the document. A Terraform declaration at line 2,049 still changes `.tf` from `tf` to `terraform`. Shell wrappers and LambdaProlog also look beyond a fixed prefix. |
| Filesystem | M4 checks for nearby `configure.ac`. Hare README detection can look for `.ha` files. Other checks use executable status in `/etc/modutils/`, the existence of a pacman log or the configured udev rules directory. |
| Options and dialects | The two modules reference 49 global settings plus the shell option and environment. Some return an `on_detect` callback or directly set buffer data for assembly, shell, Make, DocBook, Modula-2, MetaPost, FVWM, printcap and XFree86. |

The [interpreter and text tables](https://github.com/neovim/neovim/blob/v0.12.6/runtime/lua/vim/filetype/detect.lua#L2051-L2379)
mix Lua patterns and Vim regular expressions. Twenty-six interpreter entries
and eight text entries request Vim regex matching. The functions contain
additional expressions. Case, word boundaries, line numbers, captures and
the fallback to Lua matching all affect the result.

### The Ghostty result

If every stronger check declines, [`detect.conf`](https://github.com/neovim/neovim/blob/v0.12.6/runtime/lua/vim/filetype/detect.lua#L333-L345)
accepts a lowercase `.conf` suffix or a `#` in column 1 of any of the first
five lines. No assignment is required. It can recognize an unknown extension
and even an unknown shebang this way. The result is marked as a fallback.

| Input | Clean Neovim | Bundled Red |
| --- | --- | --- |
| `ghostty/config` beginning with `# Look and feel` | `conf`, fallback | Undetected |
| Same name with only `font-family = "Maple Mono"` | Undetected | Undetected |
| Same name, first `#` in column 1 on line 5 / line 6 | `conf` / undetected | Undetected |
| Same name, only an indented comment | Undetected | Undetected |
| Empty `mystery.conf` | `conf`, fallback | Undetected |
| `kitty.conf`, `.git/config`, `.cargo/config`, `.kube/config` | `kitty`, `gitconfig`, `toml`, `yaml` | Undetected |
| `README.md` starting with `#` | `markdown` | `markdown` |
| `messages.ts` starting with an XML declaration | `xml` | `typescript` |

The Ghostty buffer in Neovide had `filetype=conf` and `syntax=conf`.
[Generic syntax](https://github.com/neovim/neovim/blob/v0.12.6/runtime/syntax/conf.vim)
colored the comment and quoted font name. It leaves bare keys and values alone.
The [filetype plugin](https://github.com/neovim/neovim/blob/v0.12.6/runtime/ftplugin/conf.vim)
uses `# %s` for commenting. Forcing `:syntax toml` in Red provides some color
but misclassifies bare values such as `extend`.

## What can change the final filetype

- [`vim.filetype.add`](https://github.com/neovim/neovim/blob/v0.12.6/runtime/lua/vim/filetype.lua#L2922-L3028)
  registers literal names, extensions, anchored patterns and functions. A
  function can accept a capture, decline, select a type or supply a callback.
- `setfiletype` respects earlier decisions. [`setfiletype FALLBACK`](https://github.com/neovim/neovim/blob/v0.12.6/runtime/doc/options.txt#L439-L454)
  leaves `did_filetype()` false so a later detector can replace a weak guess.
  The runtime checks user `scripts.vim` and loads `ftdetect/*.vim` and
  `ftdetect/*.lua`. A test script replaced `conf` and left a strong `rust`
  match alone. Directly setting `filetype` can override a strong result.
- [Modelines](https://github.com/neovim/neovim/blob/v0.12.6/runtime/doc/options.txt#L517-L622)
  run separately. The tested defaults scan five lines at each end. In
  `example.rs`, `vim: set ft=python:` changed the final type to Python.
  `vim: set syntax=python:` kept the Rust type and changed just the syntax.
  The `doc/*.txt` help check reads the last line even with modelines disabled.
- Special readers also assign types. [Compressed files](https://github.com/neovim/neovim/blob/v0.12.6/runtime/autoload/gzip.vim#L149-L158)
  can repeat detection on the decoded name. [Tar](https://github.com/neovim/neovim/blob/v0.12.6/runtime/autoload/tar.vim#L163),
  [ZIP](https://github.com/neovim/neovim/blob/v0.12.6/runtime/autoload/zip.vim#L249)
  and [ShaDa](https://github.com/neovim/neovim/blob/v0.12.6/runtime/plugin/shada.lua#L40-L45)
  have their own readers. Editors can also assign types to virtual buffers
  such as help and man pages.

### Additions in the example Neovide setup

The sample setup had 2,465 registry entries. The three additions
were `.hk` and `.husk` → `husk` and `.tcss` → `tcss`. No stock keys were
removed or replaced. File detection autocommands additionally covered
`.rhai`, `.ejs`, `._ejs`, a first-line EJS shebang and `.kdl`. Stock Neovim
already recognizes `.kdl`. There was no user `scripts.vim` on the active
runtime path. Lazy plugins can add more rules later.

## Red before this change

The [original bundled detector](https://github.com/codersauce/red/blob/0741f195/src/highlighter.rs#L1019-L1049) tried an exact
basename, a lowercase extension and a registered interpreter. The
[editor](https://github.com/codersauce/red/blob/0741f195/src/editor.rs#L5968-L6000) supplied only a bounded first-line
prefix. A missing language yielded no highlight spans. Even then,
[a language could have no grammar](https://github.com/codersauce/red/blob/0741f195/src/highlighter.rs#L1340-L1358).

The baseline registry had 17 definitions, including internal Markdown inline
syntax. It recognized 26 extensions, four Git message basenames and 13
interpreter names. [User configuration and language packs](../LANGUAGES.md)
can add selectors, grammar-free languages, native grammars and editing
settings. The comparison below excludes those additions.

| Result in Red on the 2,438 upstream table cases | Cases |
| --- | ---: |
| Same nonempty ID | 22 |
| Related provider with a different ID | 14 |
| Different type | 6 |
| Neovim returned a type and Red returned none | 2,393 |
| Both returned none | 3 |

The 14 provider differences are `sh` and `zsh` → `bash`, `ps1` →
`powershell`, `javascriptreact` → `jsx` and `typescriptreact` → `tsx`.
Sharing a parser does not make these dialects identical. Five other inputs
were `jsonc` in Neovim and `json` in Red. One was `tilde` versus `html`.
The tests include many historical formats and do not measure user frequency.

## How the inventory was checked

1. **Pin the sources.** Compare the installed runtime with the Git blobs at
   `v0.12.6`. The event loader, registry, detectors and `conf` syntax all
   matched. The registry blob is `01bb69c43512dca8c387c65c7797f78344d4a582`.
   The detector blob is `78f2b805ce5f230200393924a9daf9bcd58683d8`.
2. **Enumerate every table.** Join the entries from `vim.filetype.inspect()`
   and both private content tables to their declarations using Neovim's Lua
   parser. Expand wrapper references. Check that each runtime entry has
   exactly one location in the source.
3. **Replay upstream inputs.** Use the [five test tables](https://github.com/neovim/neovim/blob/v0.12.6/test/old/testdir/test_filetype.vim#L86-L1181)
   for 2,344 names, four case-sensitive names, 76 scripts, 13 `env` forms
   and one negative control. Use fresh buffers and the filename as typed.
   Run the other detection tests in a temporary directory. Compare the name
   and text with Red's `Highlighter::language_id_for_source`.
4. **Find examples for uncovered entries.** Trace successful rule returns in
   isolated Neovim processes. Compare the result, fallback flag and dialect
   fields with uninstrumented Neovim. Combine repeat runs for equal-priority
   overlaps. The running GUI was used only for the read-only configuration
   comparison.

The [Lua integration tests](https://github.com/neovim/neovim/blob/v0.12.6/test/functional/lua/filetype_spec.lua)
also cover symlinks, precedence, missing buffers and custom rules. Separate
spot checks exercised these behaviors. The full Neovim test suite was not run.

### Replay the additional probes

From the repository root, use the pinned Neovim version.

```sh
nvim --clean -n -i NONE -l docs/filetype-detection/replay.lua
```

The [runner](replay.lua) checks 601 synthetic cases for filetype, fallback
status and dialect fields. A warning about `make_microsoft` is expected
because one case tests that deprecated option. A mismatch exits with a
failing status and identifies the probe. For example, probes 4 and 5
put the same comment on lines 5 and 6. Only probe 4 should yield `conf`.

The `red` field records the bundled Red result at the investigation baseline.
The Lua runner checks the Neovim side. Run `cargo test -p red-filetype` to
check the current Rust detector against the recorded expectations. Neovim-specific `globals` and
`env` overrides apply to a single probe. They have no effect on Red.

### Reading the evidence

- Each row in [rules.tsv](rules.tsv) identifies one registration by source
  file and line under [`runtime/lua/vim/`](https://github.com/neovim/neovim/tree/v0.12.6/runtime/lua/vim).
  Follow that location for the exact pattern or callback. `literal_key` is
  populated for literal names and extensions. `guard` checks the ignore
  pattern, `first` tries alternatives, and `line1` chooses on the first line.
- `fixture` uses one-based indices into the named upstream table, the named
  buffers observed in a test, or [probes.jsonl](probes.jsonl). `neovim` and
  `red` report one example. `observed_rule_ids` lists all IDs seen at that
  rule, including preference overrides. A dash means no value. The synthetic
  filenames are inputs to the matcher and need not exist.
- In the probes, `neovim` lists the allowed results. An empty list means no
  match. Substitute the three environment variables in paths with isolated
  directories. Preserve trailing empty lines. Make the test buffer current,
  call `vim.filetype.match({buf = buf, filename = path})`, then call any
  returned `on_detect(buf)` before reading buffer variables. Filename plus
  `contents` alone misses the Ghostty fallback and the XML branch of `.ts`.

### Upstream quirks

- [One extensionless Vim-script check](https://github.com/neovim/neovim/blob/v0.12.6/runtime/lua/vim/filetype/detect.lua#L2183-L2184)
  ends with an unmatched `[`. Direct Lua matching confirmed a malformed
  pattern. The protected detector returned no type. This accounts for the
  single entry without a successful example. `.vim` itself works.
- With [overlapping Asterisk rules](https://github.com/neovim/neovim/blob/v0.12.6/runtime/lua/vim/filetype.lua#L2565-L2566),
  24 fresh clean processes returned `asterisk` 13 times and `asteriskvm`
  11 times for `asterisk/voicemail.conf.dpkg-tmp`.
- Some rules have surprising literal behavior. The extensionless XHTML rule
  interprets a Vim-looking expression as a Lua pattern. The XXD rule checks
  seven hex digits. The ignore guard also differs between Lua and Vim regex
  call sites. Synthetic `x.gz` with a leading `#` can yield weak `conf`
  before any decompression. Keep these cases separate from reader tests.
