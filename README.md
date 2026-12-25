# red

[![CI](https://github.com/codersauce/red/actions/workflows/ci.yml/badge.svg)](https://github.com/codersauce/red/actions/workflows/ci.yml)
[![Plugin System Check](https://github.com/codersauce/red/actions/workflows/plugin-check.yml/badge.svg)](https://github.com/codersauce/red/actions/workflows/plugin-check.yml)
[![Release](https://github.com/codersauce/red/actions/workflows/release.yml/badge.svg)](https://github.com/codersauce/red/actions/workflows/release.yml)
[![Latest release](https://img.shields.io/github/v/release/codersauce/red)](https://github.com/codersauce/red/releases/latest)
[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](LICENSE)
[![Discord](https://img.shields.io/badge/Discord-Join%20us-7289DA?logo=discord&logoColor=white)](https://discord.gg/5PWvAUNRHU)

Red is a Vim-style terminal editor. Open a file and start editing without
configuration. If you use Codex or Claude Code, you can watch edits in Red
without moving your cursor.

[Website](https://getred.dev) ·
[Install](#install) ·
[First five minutes](#first-five-minutes) ·
[Getting started](docs/GETTING_STARTED.md) ·
[Documentation](#documentation) ·
[Community](https://discord.gg/5PWvAUNRHU)

<!-- current-release: 0.17.0 -->
The current documented release is
[v0.17.0](https://github.com/codersauce/red/releases/tag/v0.17.0).

![Red editing its Rust rendering pipeline with the project tree open](docs/images/editor-overview.jpg)

**Desktop preview** — [Download Revide](https://github.com/codersauce/red/releases/latest)
for macOS (Apple Silicon or Intel), Windows x64 or Linux x86_64. Revide opens Red
in a native window and runs without a separate Red installation.
[Choose a workspace and configure Revide](crates/revide/README.md#choose-a-workspace).

## Install

[Download a release](https://github.com/codersauce/red/releases/latest) or
choose an installer below. Red bundles its default settings, plugins and themes.

<details>
<summary>Homebrew, Nix or Scoop</summary>

### Homebrew

```shell
brew install codersauce/tap/red
```

### Nix

Run Red directly from this repository:

```shell
nix run github:codersauce/red
```

To install the `red-editor` command in your profile, run
`nix profile add github:codersauce/red`. The flake supports x86-64 Linux,
ARM64 Linux, and Apple Silicon macOS.

### Scoop

```powershell
scoop bucket add codersauce https://github.com/codersauce/red
scoop install codersauce/red-editor
```

Run `red-editor` to open the editor. Use `scoop update red-editor` to upgrade.

</details>

<details>
<summary>macOS and Linux installers, DEB and RPM</summary>

```shell
curl --proto '=https' --tlsv1.2 -fsSL https://getred.dev/install.sh | sh
```

The installer selects the correct macOS or x86_64 glibc Linux archive, verifies
its published SHA-256 checksum, installs to `~/.local/bin`, and runs Red's
built-in self-check.

For native x86-64 Linux packages, download the DEB or RPM from a
[Red release](https://github.com/codersauce/red/releases) that includes it,
then install the downloaded file with the command for your distribution:

```shell
sudo apt install ./red-editor_*_amd64.deb
# Fedora
sudo dnf install ./red-editor-*.x86_64.rpm
```

Both packages provide the `red-editor` command.

To pin a release or choose another directory:

```shell
RED_VERSION=0.17.0 RED_INSTALL_DIR="$HOME/bin" \
  sh -c "$(curl --proto '=https' --tlsv1.2 -fsSL https://getred.dev/install.sh)"
```

</details>

<details>
<summary>Windows PowerShell installer</summary>

```powershell
irm https://getred.dev/install.ps1 | iex
```

The PowerShell installer verifies the release checksum, installs to
`%LOCALAPPDATA%\Programs\Red\bin`, and adds that directory to your user PATH.

</details>

<details>
<summary>Shell completions</summary>

`red completions` prints a completion script for bash, zsh, fish, PowerShell,
or Elvish. The script completes the `red` command.

```shell
# bash, with the bash-completion package installed
mkdir -p ~/.local/share/bash-completion/completions
red completions bash > ~/.local/share/bash-completion/completions/red

# zsh. Add ~/.zfunc to fpath before compinit.
mkdir -p ~/.zfunc
red completions zsh > ~/.zfunc/_red

# fish loads this file on its own
mkdir -p ~/.config/fish/completions
red completions fish > ~/.config/fish/completions/red.fish
```

```powershell
red completions powershell > $HOME\Documents\PowerShell\red-completions.ps1
# In your PowerShell profile:
# . $HOME\Documents\PowerShell\red-completions.ps1
```

```shell
mkdir -p ~/.config/elvish/lib
red completions elvish > ~/.config/elvish/lib/red-completions.elv
# Then, in Elvish: use red-completions
```

</details>

Standalone installs update in the background by default. Restart Red to use
the new version. For package manager installs, use your package manager.
See [Updating Red](docs/UPDATING.md) or [build from source](#development).

## First five minutes

Open a file with `red path/to/file` (`red-editor` for Scoop, Nix profiles, DEB and RPM).
Press `Esc` to leave the welcome screen if it appears.

Try the guided tour in a disposable buffer with `:tutorial`. To edit your
file, press `i`, type, press `Esc`, then enter `:w` to save or `:wq` to save and quit.

| Key | Action |
| --- | --- |
| `Space ?` | Discover commands and their effective keymaps |
| `Space m` | Browse notifications and recent messages |
| `Ctrl-p` | Find a file with fuzzy search and live preview |
| `Ctrl-e`, then `/` | Open the file tree and search files or directories |
| `Space G` | Open the Git status workspace |
| `Space A` | Ask the agent with editor context |
| `Space i` | Review, explain, or refactor the enclosing function or exact selection |
| `Space t` | Browse themes with live preview |

See [Getting started](docs/GETTING_STARTED.md) for editing, navigation,
configuration, language servers, Git, CLI, and troubleshooting guidance. The
[Vim compatibility matrix](docs/VIM_COMPATIBILITY.md) is the precise,
versioned behavior contract.

## Agents that understand your editor

![Red preparing a contextual agent prompt over the active source file](docs/images/agent-workflow.jpg)

| What you want | Start here | What gets saved |
| --- | --- | --- |
| Change a selection or function | `Space i` with Codex | Inline edits stay unsaved. Press `u` to undo. |
| Work across files | `Space A` with Codex or Claude Code | Red saves edits to clean files and asks before saving your unsaved work. |
| Run tests | Ask the Agent after saving | Commands see files on disk. Native writes bypass Red’s undo history. |

**Watch an edit** with `Alt-f`. Your cursor stays put. **Changes** opens the
edited lines. Use `:AgentHistory` to review or revert edits made through Red.

**Set up the Agent** with `codex login` or [Claude Code](docs/AGENT_WORKFLOW.md#claude-code).
Run `red --agent-check` to check the selected CLI. Inline assist and commit
messages require Codex.

Red asks before trusting a workspace for native Codex commands. Once trusted,
your Codex policy may let commands run without another prompt. For editor tools
only, launch `red -c agent.native_codex=false` with Codex.

See [Agent workflow](docs/AGENT_WORKFLOW.md) for approvals, inline review and recovery.

## What Red ships today

The current release includes:

- Normal, Insert, Visual, Visual Line, Visual Block, and Command modes with
  expanding Vim motion and editing compatibility
- optional [Helix editing](#helix-editing), built in and off by default
- tree-sitter highlighting for Rust, Python, Blood, Markdown, JavaScript, TypeScript/TSX,
  JSON, TOML, YAML, HTML, Bash, Fish, PowerShell, Lua, and Husk
- a first-party Husk language server plus built-in LSP defaults for Rust,
  Python, Blood, Fish, TypeScript/JavaScript, Markdown, JSON, TOML, YAML, and Lua
- command and keymap discovery, fuzzy files, buffer navigation, symbols,
  references, project search, and diagnostics
- native Git gutter signs, hunk actions, and a full-screen workspace for
  staging, commits, Codex-generated commit messages, branches, remotes,
  stashes, logs, and rebases
- a persistent full Agent workspace and bounded inline assistance with
  source-anchored comments, retained history, and reviewable local edits
- an embedded Lua 5.5 runtime with bundled file tree, search, Git, progress,
  inlay-hint, symbol, theme, and agent plugins
- a branded startup splash, the Red theme, accessible selection and cursor
  contrast, and optimized rendering hot paths
- atomic crash recovery on every platform and detachable sessions on macOS and
  Linux

See the [latest release notes](https://github.com/codersauce/red/releases/latest)
or the [complete changelog](CHANGELOG.md) for details.

After installing a new version, Red opens a themed **What’s new** panel once.
Reopen it whenever you like with `:whats-new`, `:changelog`, or the command
palette. Release notes are bundled for offline use and refreshed from the exact
matching GitHub release in the background.

## Helix editing

Red can edit documents with Helix keys instead of Vim keys. Helix editing is
built into every release and is off by default. To turn it on, add this to
`~/.config/red/config.toml` and restart Red:

```toml
editing_model = "helix"
```

Or try it for one session with `red -c editing_model=helix`.

Document windows then follow Helix 25.07.1: select first, then act, with
multiple selections, `m` matching and text objects, `g` goto, `Space` pickers
and clipboard commands, and `Ctrl-w` window commands. Red's own pickers, file
tree, Git workspace, and Agent pane keep working, and the Space menu opens
them. Red checks this behavior against a pinned Helix build in CI. The editing
model applies to every window and changes only after a restart.

Building from source with `cargo build --no-default-features` leaves Helix out.
That build reports an error if the configuration selects Helix, instead of
falling back to Vim.

## Configuration

Red layers your settings over embedded defaults, so a configuration file can
contain only the values you want to change:

```toml
# ~/.config/red/config.toml
theme = "red.json"
scrolloff = 8
# Disable the automatic release panel or its optional GitHub refresh:
# show_whats_new = false
# fetch_release_notes = false

[updates]
# "auto" installs new stable releases in the background, "notify" only announces
# them, and "off" disables the daily check.
mode = "auto"

[search]
ignorecase = true
smartcase = true

[keys.normal]
"Ctrl-s" = "Save"
```

The commented [`default_config.toml`](default_config.toml) documents every
setting that ships with Red. Red's own theme comes in two versions: `red.json`
(dark, the default) and `red-light.json`. Custom themes go in `~/.config/red/themes/`, and
custom Lua plugins go in `~/.config/red/plugins/`. Run `red --runtime-files`
to see every visible runtime asset and its source.

Override settings for a single launch with repeatable `-c` or `--config`
flags. The key is a dotted path. The value is TOML, and a value that is not
valid TOML is used as a plain string, so ordinary words do not need quotes.
Later flags win. `--config-override` is the same flag and still accepts a
TOML document.

```shell
red -c theme=onedark.json -c languages.rust.indent_width=2 src/main.rs
red -c 'disabled_plugins=["indent_guides"]' -c 'search={ignorecase=true}'
red --print-config -c scrolloff=8
```

Precedence, from lowest to highest:

1. Embedded defaults
2. `config.toml` (`$XDG_CONFIG_HOME/red/config.toml`, or `~/.config/red/config.toml`)
3. `-c` / `--config` / `--config-override`

Red does not read configuration from an environment variable. `XDG_CONFIG_HOME`
only chooses the directory that contains `config.toml`. `red --print-config`
prints the merged result, and `:config-diagnostics` lists startup overrides
next to any configuration problems. `:set relativenumber` still toggles that
option for the current session after startup.

Markdown reads like the rendered document and edits as source. In Normal
mode, pipe tables draw as aligned grids, link URLs and emphasis markers are
hidden so paragraphs wrap on the words you see, and a line holding only an
image shows the picture in the buffer, at full resolution in Kitty,
Ghostty, WezTerm, iTerm2, and Sixel terminals. Move onto a line and its raw
Markdown comes back. `gx` follows links to files, headings, and `file:line`
references, `Ctrl-w x` keeps the document open beside what it links to, and
`gT` toggles a task. See the [Markdown guide](docs/MARKDOWN.md).

Python files and type stubs work out of the box. Red uses Pyright when
`pyright-langserver` is on `PATH`. See [Python support](docs/LANGUAGES.md#python)
for optional Black formatting and migration from the old pack.

Add new highlighting, exact filenames, comment syntax, indentation, and language
servers through a unified `[languages.<id>]` configuration or an installable
language pack. External native Tree-sitter grammars require explicit digest-bound trust.
`:languages reload` applies validated changes without restarting the editor.
See the [language extensions guide](docs/LANGUAGES.md).

## Husk language

The source tree contains the extracted Husk embedding API, standalone CLI, local
package resolver, and portable WebAssembly Component extension runtime. Start
with the [language and embedding guide](docs/HUSK_LANGUAGE_GUIDE.md). The
[research and implementation plan](docs/HUSK_LANGUAGE_EXTRACTION_PLAN.md) and
[card-by-card status](docs/HUSK_IMPLEMENTATION_STATUS.md) explain the dynamic
Rust-crate design, completed work, and remaining release-hardening tasks.

## Plugins and themes

Bundled plugins and themes are embedded in the binary and upgrade with Red.
All 13 bundled plugins use Lua. Red ships a version-matched author SDK,
fixture runner, LuaLS types and agent skills. Run a draft in a disposable editor.

```fish
red plugin new jump-buffer --template picker
red plugin test jump-buffer
red plugin try jump-buffer JumpBuffer --fixture jump-buffer/tests/two-buffers.json
red plugin skill show author
```

Use `red plugin install --path ./jump-buffer` to load your package in Red.
Existing Husk plugins have a [migration path](docs/HUSK_TO_LUA.md).

You can disable bundled plugins, configure them in `config.toml`, or eject a
copy for customization:

```shell
red --eject plugins/fidget.lua
red --eject themes/red.json
```

An ejected asset shadows the bundled copy until you delete it. See the
[plugin system guide](docs/PLUGIN_SYSTEM.md), [host API](docs/PLUGIN_API.md),
and [bundled plugin source](plugins/) for details and examples.

## Sessions

On macOS and Linux:

```shell
red --detach path/to/file
red --detach=work path/to/project
red --attach work
```

Leave a detachable session with `Ctrl-\`. Read
[Detachable sessions](docs/DETACH.md) and
[Session recovery](docs/SESSION_RECOVERY.md) for lifecycle, recovery, and
platform details.

## Documentation

| Guide | Covers |
| --- | --- |
| [Getting started](docs/GETTING_STARTED.md) | Editing, keymaps, LSP, Git, CLI, and troubleshooting |
| [Markdown](docs/MARKDOWN.md) | Rendered tables, hidden markup, inline images, links, and tasks |
| [Code explore](docs/EXPLORE.md) | Reading mode: symbol follow, sidebar, skeleton dimming, review trail |
| [Husk language server](docs/HUSK_LSP.md) | Husk editor features, external crates, configuration, and safety boundaries |
| [Language extensions](docs/LANGUAGES.md) | Automatic filetype detection, syntax, trusted grammars, language packs, LSP settings and live reload |
| [Vim compatibility](docs/VIM_COMPATIBILITY.md) | Supported behavior and intentional differences |
| [Agent workflow](docs/AGENT_WORKFLOW.md) | Codex and Claude Code setup, commands, and edit safety |
| [Plugin system](docs/PLUGIN_SYSTEM.md) | Lua authoring, fixtures, runtime and agent skills |
| [Plugin API](docs/PLUGIN_API.md) | Versioned host API for plugin authors |
| [Detach and attach](docs/DETACH.md) | Persistent Unix sessions |
| [Session recovery](docs/SESSION_RECOVERY.md) | Atomic recovery and dirty-buffer restoration |
| [Performance](docs/performance.md) | Measurement, budgets, and regression process |
| [Debugging](docs/DEBUGGING.md) | Invariant owners, logs, diagnostic commands, and tracing paths |
| [Releasing](docs/RELEASING.md) | Release preparation, publication, and verification |

## Status and community

Red is an early, pre-1.0 release and is evolving quickly. Bring curiosity and
keep backups for critical work.

- Follow development on the
  [CoderSauce YouTube channel](https://youtube.com/@CoderSauce).
- Join the [Discord community](https://discord.gg/5PWvAUNRHU).
- Report bugs and request features in
  [GitHub Issues](https://github.com/codersauce/red/issues).

## Development

Red requires a recent stable Rust toolchain and Git:

```shell
git clone https://github.com/codersauce/red.git
cd red
cargo build
cargo test --all-targets --all-features
cargo clippy --all-targets --all-features -- -D warnings  # Zig 0.17 on Linux and Windows
```

Use narrower commands while iterating on a specific crate or test:

```shell
cargo test -p red --lib agent_follow
cargo test --workspace --exclude red --all-features --tests
python3 scripts/doctest_packages.py --no-default-features
```

`cargo test` is the default runner because Red's many short tests complete
faster in shared test-binary processes. Install `cargo-nextest` when per-test
isolation, timing, retries, or JUnit reports are useful, then compare both
runners with `python3 scripts/test_performance.py --runner both --timings`.
Add `--package husk-lexer` for a short, focused comparison.
The manual **Rust Test Performance** GitHub Actions workflow provides the same
comparison on Linux, macOS, or Windows and can optionally enable `sccache` or
the Linux `mold` linker.

Use `RED_RUNTIME=.` while iterating on bundled plugins or themes without
rebuilding the executable:

```shell
RED_RUNTIME=. cargo run -- path/to/file
```

Contributions are welcome. For major changes, open an issue before investing in
an implementation. Release maintainers should follow
[`docs/RELEASING.md`](docs/RELEASING.md).

## License

Red is available under the [MIT License](LICENSE).

Built with love for the Rust community and inspired by Vim, Neovim, and Helix.
