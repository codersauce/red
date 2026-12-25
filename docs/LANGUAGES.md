# Language extensions

Red and Revide share one filetype detector. It recognizes a document even
when its syntax highlighter is unavailable. Language definitions in your
configuration and installed packages supply additional associations, grammars,
comment templates, indentation rules, formatters and language servers.

## Check a filetype

Red includes tmux highlighting for `.tmux.conf` and `tmux.conf`. Use
`:syntax tmux` for a config with a different name. The rules follow
[Neovim 0.12.6](https://github.com/neovim/neovim/blob/v0.12.6/runtime/syntax/tmux.vim).
Numbered colors use the xterm RGB palette. Other tokens use your Red theme.

Open `:syntax` to see the automatic choice, how Red made it and the available
highlighter. Use `:syntax conf` to force configuration highlighting for the
current buffer, `:syntax off` to disable highlighting or `:syntax auto` to
check again. None of these commands edits the text.

From fish, use the same detector without opening an editor window.

```fish
red language detect ~/.config/ghostty/config
printf '# Look and feel\nfont-family = "Maple Mono"\n' | red language detect --json --name ghostty/config -
```

The second command reports `"filetype":"conf"`, `"fallback":true` and
`"highlighter":"conf"`. A `null` highlighter means Red has no renderer for
that type. See the [provider inventory](filetype-detection/PROVIDERS.md)
and [language pack manager](#browse-and-install-language-packs).

## How automatic detection works

1. **Match names and paths.** Red checks the full path, basename and
   higher-priority patterns, then the extension and lower-priority patterns.
   A rule can inspect contents or decline. For example, an XML declaration
   on the first line of a `.ts` file selects XML. Backup names like
   `example.rs.bak` retry the original name.
2. **Check the contents.** Red looks for an interpreter in a shebang or
   signatures such as a unified diff. The generic configuration fallback
   recognizes `.conf` or a `#` in column one of any of the first five lines.
   A name like `config` alone gives no hint. Git, Cargo, SSH and Kubernetes
   paths have more specific rules.
3. **Apply literal modelines.** By default Red checks the first and last
   five lines. A hint like `vim: set ft=toml:` selects a filetype.
   `vim: set syntax=toml:` changes just the renderer. Red never executes
   commands or expressions from a modeline. Put `modelines = 0` under
   `[filetypes]` to disable these hints. Explicit syntax choices take precedence.

Red reevaluates automatic decisions when the text, path or language
configuration changes. Long scans and local filesystem checks finish in the
background. Reading an unknown file never installs a parser or opts the file
into a new language server or external formatter.

## Customize detection

Use `[languages.<id>]` for exact paths, filenames, extensions and
interpreters. Use `[[filetypes.rules]]` for exceptions. Here a Ghostty
configuration without comments still gets `conf` colors, and an unknown
file with a particular header can replace a weak guess.

```toml
[filetypes]
modelines = 5

[filetypes.preferences]
c_syntax_for_h = true
filetype_m = "objc"

[[filetypes.rules]]
pattern = '.*/ghostty/config'
filetype = "conf"

[[filetypes.rules]]
pattern = '.*'
contents = '^# project settings'
filetype = "toml"
fallback_only = true
```

- `pattern` is a Rust regular expression anchored to the whole basename.
  Include a slash to match the path. Red normalizes separators to `/`.
- `contents` is an optional Rust regular expression matched against up to
  100 lines and 16 KiB from the beginning. Use `(?m)` for line anchors.
- Higher `priority` wins within a group. Nonnegative values run before
  built-in path patterns. Negative values run after the extension. Equal
  values preserve declaration order. `fallback_only` waits until all
  stronger matches have declined.
- Preferences use [Neovim's detector names](filetype-detection/handlers.tsv)
  without a `g:` prefix. Two inline rules also accept `filetype_asa` and
  `dosbatch_syntax_for_btm`. Use a Rust regex for `ft_ignore_pat`.

For a conditional decision, add a Lua callback in your own Red configuration.

```toml
[[filetypes.rules]]
pattern = '(.+)[.]settings'
filetype = "conf"
callback = '''
if captures[1] == "build" then return "toml" end
return contents:find("^#") ~= nil
'''
```

The callback receives the absolute `path`, bounded `contents` and up to 16
numbered `captures`. Return `true` to choose the rule's type, a literal
filetype name for a different choice, or `false` or `nil` to decline.
The editor runs callbacks off the render path in a fresh Lua state with
a 1 MiB heap limit and a 50,000-instruction budget. It exposes no editor,
module loader, process or filesystem API. A runtime error declines the
rule. Invalid configuration leaves the previous rules active on
`:languages reload`.

## Python

Red includes Python highlighting, `#` comments, four-space indentation, and
syntax-aware selections for `.py`, `.pyw`, and `.pyi` files. Use `python`, `py`,
`py3`, or `python3` in Markdown fences or with `:syntax`. No language pack or
native grammar approval is required.

For completion, navigation, and diagnostics, install Pyright. Red detects
`pyright-langserver` on `PATH` at startup and on `:languages reload`. To use
a different server, set `[languages.python.lsp]` or configure a named server
with Python document selectors.

Black is optional. To enable it, install `black` and add this table to
`~/.config/red/config.toml`.

```toml
[languages.python.formatter]
name = "Black"
command = "black"
args = ["--quiet", "--stdin-filename", "{file}", "-"]
root_markers = ["pyproject.toml", "setup.cfg", ".git"]
```

Red checks project-local executables, including `.venv/bin/black`, before
`PATH`. Use `Space f` to format explicitly. Formatting on save is on by default.
Set `on_save = false` under `[formatting]` to disable it.

**Upgrading from the official pack.** Red uses the built-in grammar even if
`python-language` is installed. An enabled pack with an approved grammar keeps
its Black settings. To keep Black after removing the pack, add the table above
first. You can then run `red plugin remove python-language` and `:languages reload`.
Keep the pack installed if older Red versions share your configuration.
Custom language packs and explicit settings still take precedence.

## Blood

Red includes highlighting, `//` comments, four-space indentation and
syntax-aware selections for `.blood` files, including `package.blood` and
`workspace.blood`. Open a file to use them. You don't need a language pack
or a grammar approval.

For hover, go-to-definition and diagnostics, install the
[Blood toolchain](https://blood-lang.org/) and put `blood` on your `PATH`.
Red starts `blood lsp` when you open a Blood file. If you install Blood while
Red is running, restart Red so that it sees the new `PATH`. To use a different
server, set `[languages.blood.lsp]`.

Blood is pre-alpha and its syntax changes between releases. The
`blood-language` pack can carry a newer grammar than your copy of Red. When
that pack is installed, Red uses its grammar, queries and server settings
instead of the built-in ones. Run `red plugin remove blood-language` to go
back.

## Configure tabs and indentation

Set options in `~/.config/red/config.toml`. Place global settings before any
table headers. Override individual settings under `[languages.<id>]`.

```toml
tabstop = 8
shiftwidth = 4
softtabstop = -1
expandtab = true

[languages.go]
expandtab = false
```

| Option | Behavior |
| --- | --- |
| `tabstop` | Distance between hard tab stops. An existing tab advances to the next stop measured from the start of its line. |
| `shiftwidth` | Columns per indentation level. Zero follows the hard tab width. |
| `softtabstop` | Insert-mode Tab and Backspace step. A negative value follows `shiftwidth`. Zero uses hard stops for Tab and deletes a single character on Backspace. |
| `expandtab` | Generate spaces when true. When false, use tabs where they fit and spaces to reach the exact column. |
| `smarttab` | Use `shiftwidth` for Tab and Backspace in leading whitespace. |
| `shiftround` | Round shifts to indentation boundaries. |
| `copyindent` | Preserve the source line's tabs and spaces when copying indentation onto a new line. |
| `preserveindent` | Retain existing leading whitespace where it fits when changing indentation. |
| `vartabstop` | Override uniform hard stops with a list of positive widths. For example, `[4, 8]` stops at offsets 4, 12, 20, and so on. |
| `varsofttabstop` | Override uniform soft stops with a list of positive widths. The last width repeats and an empty list restores uniform stops. |

Positive widths can be up to 9999 columns. Red starts with its existing language
defaults and spaces enabled. A language's
legacy `indent_width` supplies the baseline for all three widths. Explicit
global options override that baseline, and explicit per-language options take
precedence over global options. An override containing only these tab options
inherits the rest of an installed language pack's definition.

Red looks for configured indentation by language, then by file extension.
It falls back to the detected language's built-in defaults. For example,
an extensionless script starting with `#!/bin/bash` uses two-column indentation.
`:syntax off` uses the detected language for tab and shift settings.

With `vartabstop = [4, 8]` and `shiftwidth = 0`, two right shifts from
column zero reach column 12. Visual `2>` applies both levels in one undo
step. In Insert mode, `softtabstop = -1` and leading `smarttab` use the first
shift width, four columns here. Use `varsofttabstop = [4, 8]` with `smarttab`
disabled for soft stops at columns 4, 12, and 20.

Use `red -c languages.rust.tabstop=8 src/main.rs` to override a value for one
invocation. Use `:languages reload` to apply config changes to open buffers.
LSP formatters receive the effective shift width at the start of the line and
the `expandtab` value.

## Add a language in your configuration

Add a table to `~/.config/red/config.toml`:

```toml
[languages.buildspec]
extensions = ["build"]
filenames = ["Buildfile"]
aliases = ["build-script"]
comment = "# %s"
indent_width = 2

[languages.buildspec.grammar]
builtin = "rust"
# Optional: replace the bundled Rust structural queries.
# textobjects = ["queries/buildspec/textobjects.scm"]

[languages.buildspec.lsp]
command = "build-language-server"
args = ["--stdio"]
root_markers = ["Buildfile", ".git"]

[languages.buildspec.lsp.settings.build]
validate = true
```

Configured extensions are case-insensitive and may start with a dot.
Built-in rules distinguish cases such as `.c` and `.C`. Exact names are
case-sensitive and take precedence over extensions. A nonempty list of
user selectors replaces the previous list for that language. Package
defaults fill gaps in built-in detection.

Red recognizes interpreter names in a first-line shebang without requiring
executable permission. Bundled interpreters include `sh`, `bash`, `dash`,
`ash`, `zsh` (using Bash syntax), `fish`, `pwsh`, `powershell`, `node`,
`nodejs`, `python`, `python3`, `pypy`, `pypy3`, `lua`, `luajit`, and `husk`.

Add interpreter basenames to a language definition or pack manifest.

```toml
[languages.buildspec]
shebangs = ["buildspec", "buildspec3"]
```

Red recognizes direct paths and common `env` forms, including `env -S`,
`-i`, `-u NAME`, `-C DIR`, `--` and assignments. Numeric versions such as
`python3.12` fall back to the registered base name. Red never evaluates
shell text. An unrecognized shebang can still yield the generic `conf`
fallback.

Syntax recognition can be broader than interpreter registration. For
example, `#!/usr/bin/env python3-config` selects Python highlighting but
does not select a Python formatter through its shebang.

Aliases are accepted by `:syntax build-script`, syntax completion and
Markdown code fences. Automatic language-server attachment still requires
an explicit filename or extension selector.

Every field is optional. A grammar-free language can still provide syntax
selection, comments, indentation, or an LSP. Use `lsp.server = "typescript"`
to attach another language to an existing named server instead of starting a
separate process. Explicit `[lsp.servers.<name>]` definitions and explicit
`[commenting.languages]` entries take precedence over generated defaults.

`initialization_options` is sent in the LSP `initialize` request. Nested
`settings` values are returned to `workspace/configuration` requests; dotted
sections select nested objects and unknown sections resolve to JSON `null`.

## Attach multiple language servers to one document

Named servers with overlapping filename or extension selectors all attach to
the document. Each receives open, change, save, and close notifications with
its configured language ID. Diagnostics are merged for display, while an empty
report clears only the server that published it. Code actions are collected
from every attached server and commands are sent back to their origin.

Red sends ordinary single-result requests, such as completion, hover,
navigation, symbols, and inlay hints, to the first ready attached server that
advertises the capability. A selected profile puts its primary server first,
then its enabled companions in the order listed by the pack. For independently
configured servers without a profile, configuration names still determine the
order alphabetically. Red skips servers that lack the requested capability.

For example, TypeScript and ESLint can share `.ts` and `.tsx` selectors:

```toml
[lsp.servers.eslint]
command = "vscode-eslint-language-server"
args = ["--stdio"]
documents = [
  { language_id = "typescript", file_extensions = ["ts"] },
  { language_id = "typescriptreact", file_extensions = ["tsx"] },
]
root_markers = ["eslint.config.js", "package.json", ".git"]

[lsp.servers.typescript]
command = "typescript-language-server"
args = ["--stdio"]
documents = [
  { language_id = "typescript", file_extensions = ["ts"] },
  { language_id = "typescriptreact", file_extensions = ["tsx"] },
]
root_markers = ["tsconfig.json", "package.json", ".git"]
```

An external formatter remains independent of these attachments. A configured
Prettier formatter continues to win under `formatting.provider = "auto"`; when
formatting falls back to LSP, Red uses the same capable-server selection rule.
The complete regression configuration is in
[`tests/fixtures/multi_server_lsp/config.toml`](../tests/fixtures/multi_server_lsp/config.toml).

For rust-analyzer launches, Red also reads `rust-analyzer.rustfmt.extraArgs` from
the nearest project-local `.vscode/settings.json`. Settings files may contain comments and
trailing commas. Red searches upward from the Cargo workspace but never beyond
the Git repository, and applies these arguments only to that project's language
server. Explicit `initialization_options` or `settings` in your Red configuration
take precedence. Other VS Code settings, including executable and environment
overrides, are not imported.

After loading a project, rust-analyzer prepares its data so that the first hover and
completion come quickly. In a large project this takes several gigabytes of memory; to
save them, and wait for the first answer instead, switch the preparation off:

```toml
[lsp.servers.rust]
command = "rust-analyzer"
args = ["-v"]
language_id = "rust"
file_extensions = ["rs"]
root_markers = ["Cargo.toml", ".git"]

[lsp.servers.rust.initialization_options.cachePriming]
enable = false
```

To use Rust Glancer as an alternative Rust language server, see the
[setup guide](RUST_GLANCER.md) and [configuration example](../examples/rust-glancer.toml).

## Restart a language server

If a server is stuck, gives outdated answers or has crashed, restart it without
leaving Red:

```vim
:LspRestart
:LspRestart rust
```

Without a name, the command restarts every server of the current file. With
the name of a server from your configuration, it restarts that server in every
workspace with an open file. Press Tab to complete the name. The command is also
available as **Restart language server** in the command palette.

The new process gets all open files with their current text, including unsaved
changes, and your buffers don't change. Diagnostics from the old process
disappear, and its late answers are ignored.

Red shows a notice if a server writes the same problem to stderr after every
edit, because its answers may then be out of date. Numbers in the line may
differ. The notice appears after at least ten edits over 20 seconds, and it goes
away once the server recovers or restarts. Open `:messages` for the full
text. Servers that write a log to stderr, with a time or a level at the start of
its lines, never cause this notice. The Red log has everything that servers write.

## Load a native Tree-sitter grammar

Reuse an installed Neovim parser and its queries:

```toml
[languages.css]
extensions = ["css"]
aliases = ["stylesheet"]
comment = "/* %s */"
indent_width = 2

[languages.css.grammar]
path = "~/.local/share/nvim/site/parser/css.so"
symbol = "tree_sitter_css"
highlights = [
  "~/.local/share/nvim/lazy/nvim-treesitter/runtime/queries/css/highlights.scm",
]
textobjects = ["~/.config/red/queries/css/textobjects.scm"]
```

Native grammar shared libraries execute arbitrary code inside the editor. Red
never loads one until you explicitly approve its canonical path and exact
SHA-256 digest:

```shell
red language trust css
```

You can also set `trusted = true` directly in the language's grammar table; that
configuration change is itself explicit consent. Approval is stored in
`trusted-grammars.json` with owner-only permissions. Replacing the library
invalidates its approval. Revoke approval with:

```shell
red language untrust css
```

Red copies approved bytes to an immutable digest-addressed grammar cache before
loading them. Missing symbols, incompatible Tree-sitter ABIs, invalid queries,
and unapproved or changed binaries quarantine only the affected language at
startup.

## Navigate syntax-aware text objects

Red bundles structural Tree-sitter queries for Rust, Markdown, JavaScript, JSX,
TypeScript, TSX, JSON, TOML, YAML, Bash, Fish, PowerShell, Python, Blood, Lua, and HTML. Available
objects depend on the language's query: not every language defines calls,
functions, classes, comments, and parameters.

First-party C, C#, C++, CSS, Go, HTML, Java, Kotlin, PHP, Svelte,
Swift, and Vue packs also receive compatible structural queries. Older installed
packs use Red's bundled fallbacks immediately; newer releases declare and ship
their own query files. Explicit package or user queries take precedence. These
operations use Tree-sitter and do not require the optional language server.

| Keys | Operation |
| --- | --- |
| `]m`, `[m` | Move to the next or previous call. |
| `]f`, `[f` | Move to the next or previous function. |
| `]c`, `[c` | Move to the next or previous class or equivalent declaration. |
| `am`, `im` | Select an outer or inner call. |
| `af`, `if` | Select an outer or inner function. |
| `ac`, `ic` | Select an outer or inner class. |
| `ak`, `ik` | Select an outer or inner comment. |
| `Space ] a`, `Space [ a` | Swap a parameter with its next or previous sibling. |
| `Space ] m`, `Space [ m` | Swap a function with its next or previous sibling. |

Structural motions accept counts, work in Visual mode and after operators, and
record jumps. Objects work with delete, change, yank, and case-change operators;
outer functions and classes use linewise selections and registers. Swaps stay
inside the same syntactic container, preserve separators, and form one undoable,
repeatable edit. Existing `Space n` and `Space p` plugin/navigation bindings are
unchanged.

`:syntax off` disables structural operations. Languages without structural
queries, including Husk and Git commit messages, remain editable without them.
The editor lazily parses documents up to 2 MiB, caches their syntax trees,
queries only the requested object kind, and progressively bounds directional
searches in larger documents. Edits, syntax changes, and language reloads
invalidate the affected cached state.

Configure `languages.<id>.grammar.textobjects` with an ordered list of query
files to replace a reused grammar's bundled structural queries or provide
queries for a native grammar. Supported capture names are `@call.outer`,
`@call.inner`, `@function.outer`, `@function.inner`, `@class.outer`,
`@class.inner`, `@comment.outer`, `@comment.inner`, `@parameter.outer`, and
`@parameter.inner`. Repeated captures in one match form a single range.

Query files must already include any inherited patterns. Standard Tree-sitter
predicates such as `#eq?` and `#match?` work; Neovim-specific `; inherits:`,
`#offset!`, and Lua predicates are not interpreted. Unsupported custom
predicates are rejected when the language configuration is loaded. Bundled
upstream queries are normalized for this runtime, with comment and Fish function
interiors supplied by Red when needed.

## Browse and install language packs

Open **Language packs** from the command palette to browse Red's catalog. The
picker labels official and curated packs separately from custom sources, shows
host and target compatibility, and reports missing language-server commands.
Installing a pack is always an explicit action.

The same catalog is available from the CLI:

```shell
red plugin catalog
red plugin install --catalog go-language
```

Catalog entries resolve to immutable, target-specific release archives. Red
checks the archive's declared byte length and SHA-256 digest before extracting
it, validates its manifest against the catalog entry, and verifies every
bundled grammar digest. **Grammars run native code inside Red.** Install
only from a source you trust. The default picker action and interactive
terminal installs from the official catalog approve the verified grammar bytes
during installation. For a pack from anywhere else, `red plugin install` asks
first, and pressing Enter declines. Choose the option without approval to
review the package first.

Scripts, CI, redirected input or output, and bulk updates grant no new
approvals by default. To approve the installed bytes explicitly, use this
option.

```shell
red plugin install --catalog swift-language --trust-native-grammars
```

The default catalog is published from
[`codersauce/red-language-packs`](https://github.com/codersauce/red-language-packs).
Set `RED_PLUGIN_CATALOG_URL` or pass `--catalog-url` to use another catalog that
follows the same schema.

## Set up language servers and formatters

If a pack's server is missing when you open a file, click **Enable** or
**Set up** on the bottom row, or run `:LspSetup`. Add a language ID to
set up a specific server, for example `:LspSetup k1`. Installing a pack
from the editor also offers setup if its server is missing. Choose **Use
this server** to activate an existing installation, Tab for more options
or Esc to dismiss. Downloads require a separate review.

In **Language packs** (`:plugins`), choose an installed pack and open
**Tools**. Choose a tool to inspect its executable, source, version and
setup instructions.
`:LspStatus`, `:LspInstall` and `:LspUpdate` open the same list filtered to
servers. Add a language ID to narrow the list. Press `i` on a pack tool
failure in `:messages` to open the relevant tools.

The CLI can inspect tools offline, including the ones declared by older packs.

```sh
red language tools --json
red language tools k1 --role lsp
red language tools php --file src/index.php --role formatter
```

Use **Locate executable** or `--locate PATH` if Red cannot find a tool.
When a pack offers a supported download, Red can install its recommended
version or the newest compatible version listed by the pack. Reviewing a
supplier update never installs it. An unrecognized executable version does
not mean the tool is outdated.

```sh
red language tools k1 --role lsp --check-updates
red language tools k1 --role lsp --install
red language tools k1 --role lsp --update --latest-compatible
```

A tool change requires confirmation. Review the download origin and scope.
Use `--yes` to authorize a specific change in a script. `--rollback`
restores the previous saved selection when available. `--forget` clears a
selection without deleting the executable. CLI changes with `--file` select
a tool for that project. In the editor, changes apply globally unless a project
selection already exists. **Configure this project** limits a choice to the
current document's project. **Configure global defaults** leaves project
choices intact. Existing explicit configuration takes precedence.

Reopen **Tools** to see the cached upstream version and the time of the last
check. To refresh it daily in the background, enable this setting.

```toml
[updates]
language_tools = true
```

Network checks are opt-in. Tool downloads and upstream checks use Python 3.9
or later. npm tools also require Node.js and npm. Set `RED_NPM_REGISTRY` to
an HTTPS mirror if your network requires one. The pack pins direct package
and plugin integrity hashes. npm resolves transitive dependencies into a
local lockfile with lifecycle scripts disabled. Tool installation is separate from
native grammar approval. Declining a tool download leaves highlighting and
indentation enabled. CLI changes take effect in an open editor after
`:languages reload`.

### Choose a language profile

Open **Profiles and prerequisites** when a language offers alternative servers.
For built-in Rust, open `:LspStatus rust` or select **Rust** in `:plugins`.
The default profile uses rust-analyzer. The Glancer profile uses
`rust-glancer lsp` and needs the `rust-src` component of the project's Rust
toolchain. Existing explicit server settings win. If you already configured
Glancer, review its prerequisites without replacing your diagnostics settings.

```sh
red language tools rust --file src/main.rs
red language tools rust --file src/main.rs --profile glancer
red language tools rust --file src/main.rs --profile glancer --update
```

Choose **Review selection** to see the selected tool and its required
dependencies. Optional components start unchecked. In the CLI, pass
`--optional ID` for each extra you want, or `--no-optional` to clear the list.
Omitting both preserves the existing selection. `--profile off` disables the
language server while keeping the formatter. Use `--role formatter` to manage
formatting independently.

Review the whole group before confirming. Changes to external toolchains, such
as a rustup component installation, may persist even if another step fails.

### Provide tools with a pack

Keep the launch command, arguments and project markers in `red-plugin.toml`.
An optional `red-tools.toml` beside it describes downloads. Red ignores
unsupported recipes and can still locate an existing executable.

- Schema 1 groups recipes by language and role (`lsp` or `formatter`).
  For an archive, pin the version and a GitHub release URL, SHA-256 and
  relative executable path per target. For npm, pin the package, version
  and SHA-512 integrity of each direct dependency. For manual setup,
  provide instructions and list required components.
- Schema 2 adds named profiles. See [the built-in Rust definition](../src/language_tools/rust.toml)
  for a default, an alternative and a toolchain prerequisite. Each profile
  selects one `primary` and may list optional `companions` in priority order.
  The default must match the manifest's command and arguments. A tool may
  declare `requires` and `optional` lists of tool IDs. Cycles and unknown
  dependencies invalidate the profile.
- The supplier's latest release is informational. To offer other compatible
  downloads, include `releases` with exact versions and the same verification
  fields as the recommendation. Verify actual initialization or formatting
  before publishing a pin. Red never runs a pack-provided installation script.

## Create or install a custom language package

A package needs `red-plugin.toml` but does not need a Husk entrypoint or native
companion:

```toml
schema_version = 1

[plugin]
id = "acme-languages"
name = "Acme language pack"
version = "1.0.0"
red_api = "^0.6.0"

[languages.acme]
extensions = ["acme"]
filenames = ["Acmefile"]
comment = "// %s"
indent_width = 4

[languages.acme.grammar]
symbol = "tree_sitter_acme"
highlights = ["queries/acme/highlights.scm"]
textobjects = ["queries/acme/textobjects.scm"]

[languages.acme.grammar.targets.aarch64-apple-darwin]
path = "grammars/aarch64-apple-darwin/acme.dylib"

[languages.acme.grammar.targets.x86_64-unknown-linux-gnu]
url = "https://github.com/acme/red-languages/releases/download/v1.0.0/acme.so"
sha256 = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"

[languages.acme.lsp]
command = "acme-lsp"
args = ["--stdio"]
root_markers = ["Acmefile", ".git"]
```

Bundled grammar and query paths are package-relative, cannot traverse outside
the package, and cannot escape through symlinks. Downloaded grammars must use
a GitHub HTTPS URL and a matching SHA-256 digest.

The editor's **Add custom source** action accepts either a local path or
`owner/repository[@git-ref]`. Custom sources are clearly marked as unreviewed.
On the CLI, install them explicitly:

```shell
red plugin install --path ./acme-languages
red plugin install acme/red-languages
```

In an interactive terminal, Red asks before it approves native code from these
sources. If you decline, the pack is installed and its native grammars stay
inactive. Pass `--trust-native-grammars` or `--no-trust-native-grammars` to
answer in advance. You can approve the exact installed bytes later with
`red language trust acme` or withdraw approval with `red language untrust acme`.
An interactive update of a single approved pack can approve changed bytes in
the same step, and asks again if the pack is not from the official catalog. A
previous refusal or revocation still defaults to no approval.
A local rebuild that changes a grammar invalidates its approval. A package
cannot grant itself permission to load native code.

If a package and user configuration define the same language ID, the explicit
user definition wins.

First-party language packs are maintained together in the language-pack
monorepo, while each pack keeps an independent version, release tag, artifact,
and catalog entry. For example, the Swift pack supplies its own Tree-sitter
grammar, highlight queries, SwiftPM root detection, and SourceKit-LSP
configuration without adding Swift-specific code to Red.

Language packs can also supply an injection query through
`languages.<id>.grammar.injections`. Both dynamic `@injection.language`
captures and static Tree-sitter query properties are supported:

```scheme
((script_element
  (raw_text) @injection.content)
 (#set! injection.language "javascript"))
```

Injected languages are optional: Red highlights them only when their language
is already available. Opening one pack never installs or approves another
pack's native grammar.

## Reload without restarting

After editing your configuration, installing a package, or approving a grammar,
run:

```vim
:languages reload
```

The command is also available as **Reload language definitions** in the command
palette. Red prepares and validates the entire new language registry before
replacing the existing one, refreshes editor highlighting and workspace
previews, preserves open and unsaved buffers, and restarts only language-server
processes whose definitions actually changed. Invalid reloads leave the current
language configuration active. There is no automatic filesystem watching or
implicit native-code approval.

## Indentation queries

Red owns newline edits, cursor movement, indentation width, and undo. A language
pack supplies declarative Tree-sitter rules, without a running language server:

```toml
[languages.example.grammar]
indents = ["queries/indents.scm"]
```

This field requires host API `^0.12.0`. Explicit query lists replace bundled
indentation rules. Query files use Red's version-1 capture contract:

- `@indent.begin`: opens one indentation level.
- `@indent.end`: closes the matching level and aligns with its opener.
- `@indent.branch`: aligns with an opener without closing its level.
- `@indent.ignore`: makes a comment or literal opaque, preserving multiline text.
- `@indent.zero`: aligns a leading token at column zero.
- `@indent.match`: supplies a dynamic matching key, such as a tag name.
- `@indent.continuation`: marks an explicit line continuation; consecutive
  continuations share one indentation level and the completed statement resets it.

Brackets match automatically. For keywords or tag nodes, use
`(#set! indent.match "group")` on both matching patterns. Unknown captures,
properties, or custom predicates are rejected. Multiple openers on one source
line contribute one level. New lines inherit nearby actual indentation plus
the structural difference; leading closers align with their matching opener.
Unfinished syntax is supported, and size/time limits fall back to ordinary
auto-indent. Python uses its own indentation rules for suites, continuations,
and dedents alongside the query for comments and strings.

Use `red language check-indent fixtures.json` to test the effective, installed
language configuration. Native grammars still require explicit trust. Fixtures
are a JSON array with `name`, `language`, `source`, zero-based `line`,
`expected` display columns, and optional `width` (default 4). Include a blank
target line in `source` to test opening a line; include a closing token on the
target to test dedenting.
