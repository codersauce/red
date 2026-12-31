# Getting started with Red

For installation, see the [README](../README.md#install).

## First launch

Open one or more files:

```shell
red src/main.rs
red src/main.rs src/lib.rs
```

Set an explicit workspace root with `-r`:

```shell
red -r path/to/project src/main.rs
```

The first interactive launch opens a keyboard-first welcome screen inside the
editor. Start its guided tour, press `i` for a shorter tour, view release
highlights, or press `Esc` to begin editing immediately. Use `:welcome` to
reopen it later.

The guided tour uses an unnamed practice buffer and simulated Git and agent
previews; it never saves the practice buffer, changes your repository, or
starts Codex. The full tour covers modal editing, command discovery, fuzzy
navigation, completion, Git, a safe local Agent demonstration, and themes.
Start or control it at any time:

```text
:tutorial          # start the full guided tour
:tutorial quick    # start the shorter experienced-user tour
:tutorial resume   # continue an unfinished tour
:tutorial next     # skip the current lesson
:tutorial quit     # exit and restore your original editor layout
```

A starter configuration at `~/.config/red/config.toml` remains optional. Press
`c` on the welcome screen to create one without overwriting existing settings.
Embedded configuration, themes, and plugins work when the file is absent.

For one launch, repeat `-c` or `--config` to override a dotted key. The value
is TOML, or a plain string when it is not valid TOML. These flags win over
both the config file and the embedded defaults:

```shell
red -c theme=onedark.json -c languages.rust.indent_width=2 src/main.rs
red --print-config          # effective config, then the resolved theme
```

## Updating Red

See [Updating Red](UPDATING.md) for automatic updates, manual checks,
package manager commands and migration from older installations.

## Editor model

Red uses Vim-inspired modes. `Esc` returns to Normal mode.

| Mode | Enter with | Purpose |
| --- | --- | --- |
| Normal | `Esc` | Navigate and issue editing commands |
| Insert | `i`, `a`, `o`, and variants | Enter text |
| Visual | `v` | Select by character |
| Visual Line | `V` | Select whole lines |
| Visual Block | `Ctrl-v` | Select a rectangle |
| Command | `:` | Run named commands |

The [Vim compatibility matrix](VIM_COMPATIBILITY.md) records supported behavior
and intentional differences precisely.

## Moving around

- `h/j/k/l` or the arrow keys move left, down, up, and right.
- `w/b/e/ge` move by word; `B/E/gE` use whitespace-delimited WORDs.
- `f{char}`/`t{char}` and `F{char}`/`T{char}` find or move until a character.
  `,` repeats in the opposite direction.
- `0`, `^`, and `$` move to the beginning, first non-blank, and end of a line.
- `gg` and `G` move to the first and last line.
- `Ctrl-b`/`Ctrl-f` page up and down. `Ctrl-u`/`Ctrl-d` scroll half a window.
  A count, as in `5 Ctrl-d`, sets that window's scroll distance so the next
  plain `Ctrl-d` or `Ctrl-u` reuses it. The cursor moves the same number of
  lines and keeps its screen row until the start or end of the file.
- `Ctrl-y` scrolls the view up one line and `Alt-e` scrolls it down, without
  moving the cursor until it would leave the screen. Both take a count.
  `Ctrl-e` still toggles the file tree. Remap either action in `[keys.normal]`
  as `ScrollLineUp` or `ScrollLineDown`.
- `zz` centers the current line.
- `%` jumps to a matching bracket. `g%`, `[%`, and `]%` provide related
  matching-bracket motions.
- `Ctrl-o` and `Ctrl-i` (or `Tab`) move backward and forward through the current window's jump list.
- `gj` and `gk` move by screen line when wrapping is enabled.

## Editing

- `i`/`a`, `I`/`A`, and `o`/`O` enter Insert mode at common positions.
- `x`/`X` delete a character; `dd` deletes a line; `dw` deletes a word.
- `D`, `C`, and `Y` operate from the cursor to the end of the line.
- `s` and `S` substitute characters or the current line.
- `Ctrl-a` adds one to the number under or after the cursor on this line.
  `Ctrl-x` subtracts one. Use a count like `10 Ctrl-a` to add ten.
- In Visual, Visual Line, or Visual Block mode, these keys change the first
  selected number on each line. Prefix either key with `g` to increase the
  step on each match. For example, `2g Ctrl-a` adds 2, 4, then 6.
- `J` and `gJ` join lines with normalized or preserved whitespace.
- `~`, `gu{motion}`, `gU{motion}`, and `g~{motion}` change case.
- `u` undoes; `Ctrl-r` or `U` redoes.
- In Insert mode, `Ctrl-w` deletes the word before the cursor and `Ctrl-u` the
  text before it on the line. Both stop once where you started typing, and `u`
  brings back what they delete. `Ctrl-r` and the name of a register, such as `"`
  or `a`, insert that register unchanged. `Ctrl-c` leaves Insert mode like `Esc`.
- `p` and `P` paste after or before the cursor.
- `>>` and `<<` indent or unindent the current line.

Counts work with supported actions and motions.

## Selecting

Use `v`, `V`, or `Ctrl-v` for character, line, or block selections. In a
selection:

- `y` copies, `x` deletes, and `p` replaces with pasted text.
- `r{char}` replaces selected characters.
- `u`, `U`, and `~` change case.
- `I` in Visual Block mode inserts on every selected line.

Text objects include `iw` for a word and `i(`/`a(`, `i[`/`a[`, `i{`/`a{`,
`i<`/`a<`, and quoted equivalents for delimited text. `a%` selects a matchit
pair.

## Multi-cursor editing

Red supports built-in, Vim-style multi-cursor editing without an extra plugin.
In Normal mode:

| Key | Action |
| --- | --- |
| `Ctrl-n` | Select the word under the cursor, then add the next occurrence |
| `Ctrl-Up` / `Ctrl-Down` | Add a cursor on the previous or next suitable line |
| `n` / `N` | Move forward or backward through matching selections |
| `q` / `Q` | Skip the current occurrence or remove its selection |
| `Tab` | Enter extend mode; press again to collapse to each selection head |
| `Shift-Left` / `Shift-Right` | Extend each selection by a grapheme |
| `h`, `l`, `w`, `e`, `0`, `$` | Extend with Vim motions while extend mode is active |
| `o` | Swap the anchor and head of every extended selection |
| `c`, `i`, `a` | Replace, insert before, or append after every selection |
| `d`, `x`, `y`, `p`, `P` | Delete, yank, or paste across the selected ranges |
| `Esc` | Finish an insertion or clear the active multi-cursor session |

From characterwise Visual mode, `Ctrl-n` uses the exact selected text as the
seed, adds its next literal occurrence, and enters Normal-mode multi-cursor
selection. The seed must stay on one line; multiline, Visual Line, and Visual
Block selections remain unchanged.

For example, press `Ctrl-n` twice over `foo`, type `cbar`, and press `Esc` to
replace both selected occurrences with `bar`. One `u` undoes the entire edit.
Selections respect complete Unicode graphemes, and vertical cursors preserve
display columns across tabs and spaces.

## Searching

- `/` and `?` search forward and backward with live preview.
- In either search prompt, Up/Down or Ctrl-p/Ctrl-n recall submitted searches,
  filtered by what you have typed. Down past the newest match restores your
  draft. Both directions share a history that persists across restarts.
- `n` and `N` repeat in the same or opposite direction.
- `*` searches for the word under the cursor.
- `:noh` clears highlights.

Patterns use Rust regular-expression syntax. `incsearch`, `hlsearch`,
`wrapscan`, `ignorecase`, and `smartcase` are configurable. The bundled
`cool_search` plugin clears stale highlights as you continue editing.

## Language intelligence

| Key | Action |
| --- | --- |
| `K` | Preview documentation. Press `K` again to focus the hover. |
| `gd` | Go to definition |
| `Ctrl-Space` | Trigger completion in Insert mode |
| `Ctrl-k` | Show signature help in Insert mode; cycle available overloads |
| `Ctrl-t` | Find document symbols |
| `Space w` | Find workspace symbols |
| `Space k` | Find references |
| `Space f` | Format the current document |
| `Space .` | Show code actions and quick fixes |
| `Space r` | Rename the current symbol |

Ordinary completion and Copilot can be enabled independently. By default, the
completion menu takes priority over Copilot ghost text. To try coordinated
previews, add the following to your configuration.

```toml
[completion]
inline_mode = "coordinated"
```

When Copilot can extend the selected plain-text completion, both stay visible.
Up/Down changes the selected item, Tab or Enter accepts that item first, and a
second Tab accepts the remaining AI text. Ctrl-l accepts the whole AI suggestion
at once. Snippets and completions with additional edits keep the default
popup-first behavior. Ctrl-e closes the menu; Alt-\ requests Copilot on its own.
Set `inline_mode = "popup_first"` to restore the default.

For Copilot only, set `enabled = false` under `[completion]`. This also disables
Ctrl-Space and language-server trigger characters. To stop only identifier-prefix
popups, use `auto_trigger = false` instead; Ctrl-Space and language-server trigger
characters remain available. Neither setting enables or disables Copilot.

With rust-analyzer, a hover can include links to the types in a signature.
Press `K` twice, select a target with `j`/`k` or `Tab`/`Shift-Tab`, and press
`Enter` to jump. `Ctrl-o` returns to the original position. Number keys
`1`–`9` open a target directly. Use `Ctrl-d`/`Ctrl-u` to scroll the focused
documentation and `Esc` or `q` to close it. Moving in the source dismisses
an unfocused preview.

If the hover has no navigation links, focusing it asks the language server
for type definitions when supported. Each distinct destination appears once.
You can still read and scroll the documentation if no definitions are available.

Supported documents are formatted on save by default, and pasted ranges are
formatted when the active language server supports range formatting. Red
prefers a configured external formatter for whole-document formatting and
otherwise uses LSP. Disable either behavior
in `~/.config/red/config.toml`:

```toml
[formatting]
on_save = false
on_paste = false
```

`Space f` still formats explicitly. The same section accepts
`provider = "auto"`, `"external"`, or `"lsp"`. The legacy
`lsp.format_on_save` setting remains supported; `formatting.on_save` wins if
both are present in the same config layer.

When a language server supports signature help, Red shows a small popup while
you enter call arguments. The current parameter is highlighted, and typing,
completion, and cursor movement continue normally. `Ctrl-k` reopens the popup
or cycles through overloads. Leaving Insert mode closes it.

Use `[signature_help]` in `config.toml` to set `auto_trigger = false`, adjust
`debounce_ms` (120 by default), or hide the extra documentation line with
`show_documentation = false`. Manual `Ctrl-k` remains available when automatic
help is disabled.

Husk's first-party server is included and starts for `.hk` and `.husk` files.
Built-in defaults also cover Rust, Fish, Python, Blood, TypeScript/JavaScript,
Markdown, JSON, TOML, YAML, and Lua. Install those external servers separately and make them
available on `PATH`. Servers start only after a matching file is opened.
See the [Husk language-server guide](HUSK_LSP.md) for its complete feature and
external-crate contract.

Open a `.py`, `.pyw`, or `.pyi` file to use Python highlighting, indentation,
comments, and syntax-aware motions. Red also recognizes Python shebangs.
See [Python support](LANGUAGES.md#python) to configure Black or retire an
existing language pack.

Open a `.blood` file to use Blood highlighting, indentation and comments. With
the `blood` toolchain on `PATH`, Red also starts `blood lsp`. See
[Blood support](LANGUAGES.md#blood).

Completion combines two sources. Matching words from all open buffers provide
fast text completion even when no language server is installed. When a server
is available, its type-aware candidates are merged in and ranked ahead of
buffer words. `Ctrl-Space` requests both sources explicitly; typing an
identifier prefix requests them automatically. Language-server trigger
characters such as `.` also request completion immediately. While the menu is
open, use `Ctrl-n`/`Ctrl-p` or the arrow keys to select a candidate, `Tab` or
`Enter` to accept the selected item, and `Ctrl-e` to dismiss the menu. `Enter`
inserts a newline only when no completion is selected.

Tune or disable either behavior in `config.toml`:

```toml
[completion]
auto_trigger = true
min_prefix_length = 1
debounce_ms = 0
buffer_words = true
max_buffer_words = 100
```

For type-aware Python completion, signatures, and import suggestions, install
Pyright and make `pyright-langserver` available on `PATH`. Run `:languages reload`
to detect it in an open session. Buffer-word completion works without Pyright.

Add or override a server in `config.toml`:

```toml
[lsp.servers.go]
command = "gopls"
language_id = "go"
file_extensions = ["go"]
root_markers = ["go.mod", ".git"]
```

## Finding files, buffers, and commands

Open a directory in an editor window with `red .`, `red path/to/dir`,
`:e path/to/dir`, or `:vs path/to/dir`. Use normal movement and search
keys to navigate, Enter to open the entry under the cursor, `-` or `../` to
go up, and `./`, `R` (or `:e!`) to refresh. Listings include hidden and ignored entries;
directories end in `/`. They appear in the buffer list and can be revisited
like any other buffer. Directory headers show the path and navigation help;
listings omit line numbers, including relative numbers. Listings are read-only.
Use Neo-tree for file operations.

| Key | Action |
| --- | --- |
| `F1`, `:keys`, `:help`, `:h` | Contextual keyboard-shortcut explorer |
| `Space ?`, `Alt-x`, `Ctrl-Shift-p` | Command palette |
| `Ctrl-p` | File picker |
| `Ctrl-p`, then `>` | Switch from files to commands |
| `Ctrl-e` | Toggle hidden and ignored files in the file picker; open the tree otherwise |
| `F6` | Reset filters in the file picker or Find in Files |
| `Ctrl-j` or `Space b` | Buffer picker |
| `Space g` | Find in Files |
| `Space t` | Theme browser |

Press `Alt-p` or `F4` in the file, buffer, or project-search picker to hide or
restore its preview. The query and selected result stay in place, and hiding
the preview gives long result paths more room.

Press `Space g` to search file contents with Red’s bundled FFF index. Find in
Files works out of the box. Existing `plugin_config.project_search.backend`
settings can be removed.

Find in Files and the file picker each remember their own filters across
restarts. Settings are shared across folders in the same Git checkout, with
separate settings for linked worktrees. Outside Git, settings follow the search
folder. Click **Reset filters** or press `F6` to restore the current picker's
defaults and refresh the current query.

In the file picker, append `:<line>` to a fuzzy filename query to open the
selected file at that line. For example, `sona:123` opens `source_name.rs` at line 123.

Press `F1` or click **F1 shortcuts** in an action strip to open keyboard help
without closing the current pane or dialog. `Tab` switches between the current
context and all Red keys; `/` searches by action or binding. `Esc` returns to
exactly where you were. The **Keyboard shortcuts** command, `:keys`, `:help`, and
`:h` open the same explorer. Add a topic to search every Red shortcut: `:h split`
lists the ones that mention "split". User keymap overrides are reflected in the list.

The command palette includes descriptions, effective keymaps, and accepted
`:Command` invocations. Pause after a configured prefix such as `Space`,
`Ctrl-w`, or `g` to display available continuations.

### Searching the file tree

Run `:NeoTreeFileWorkspace` to reveal the active file in its own workspace.
Run it again to close the sidebar. If the session tree is already open,
the first invocation switches to the file's workspace.
Red looks for the nearest Git checkout, then a language-server workspace
containing the file, then the file's parent directory. An unnamed buffer opens
the session tree. The command leaves the working directory unchanged and tree
file operations remain confined to the session workspace.

To bind the command to `Space .` in Vim mode, add this to your config.
With this binding, `Space .` also works in the focused sidebar. Use `Enter`
to open a file or toggle a folder there. Code Actions remain on `Space c a`.

```toml
[keys.normal." "]
"." = { PluginCommand = "NeoTreeFileWorkspace" }
```

Press `Ctrl-e` to open the Neo-tree sidebar, then `/` to search files and
directories recursively. Results appear directly in the tree, including entries
inside collapsed folders. Queries match complete workspace-relative paths, so
`ui pick` can find `src/ui/file_picker.rs`; matching filename characters are
highlighted.

Use Up/Down or `Ctrl-p`/`Ctrl-n` to move between results and Enter to open a
file or reveal a directory. `Ctrl-Enter` reveals the selected result without
opening it, and Escape restores the tree as it appeared before the search.
Press `D` instead of `/` to search directories only. Press `f` to apply a
persistent filter, or `Shift-Enter` to keep an ordinary search visible; use
`Ctrl-x` to clear either filter.

Search respects the tree's Git ignore settings, includes its visible dotfiles,
and never traverses `.git` metadata. It runs in the background without requiring
`fd`, `find`, or additional plugin process permissions.

## Asking the editor

`Alt-g` opens Flare, also from a terminal. Say what you want, in your own words:

- "open a terminal next to my file"
- "comment out the main function"
- "put @shell on the right"
- "where is the status line?"

Flare does it, shows it, or tells you the key.

It cannot type into a terminal or read one, but the agent can. Ask for that and press
`Tab`: your request is waiting in the agent window, and nothing is sent until you send it.

| Keys | Action |
| --- | --- |
| `Enter` | Ask |
| `u` | Take back everything the last request did. If Flare is still answering, stop that too |
| `1` to `9` | Choose one of the offers |
| `Tab` | Continue in the agent window |
| `Ctrl-c` | Stop the answer |
| `Esc` | Close Flare. You are back where you were |

It asks before it saves, deletes, quits, follows a link out of Red or runs a plugin's
command. `y` agrees to a save. For a command that throws something away or comes from a
plugin, move to it and press `Enter`. If you go on typing in your file, Flare waits with its
remaining steps until you are back.

Flare uses the agent you [configured](#agent-workflow): the current Sonnet with Claude Code,
the current Sol with Codex, or the current oh-my-pi model. To choose another model, set `flare_model` in your
`config.toml` and restart Red:

```toml
[agent]
backend = "claude"
flare_model = "haiku" # or "opus", or a full model name
```

```toml
[agent]
backend = "codex"
flare_model = "luna" # a family, or a full model name
```

Flare asks for the lowest reasoning effort. If your agent doesn't know the model, Flare says
so and does not take another one.

With your question it sends:

- the layout of your windows and panels, the mode, and whether a menu is open
- names of files and terminals, and the name of your shell, such as `fish`
- the commands and their shortcuts, with the titles and descriptions that your plugins give
  theirs
- these settings: `theme`, `editing_model`, `wrap`, `relative_line_numbers`,
  `mouse_scroll_lines`, `scrolloff`, `wrap_window_navigation`, `show_diagnostics`, and
  `prefix` and `scrollback_lines` under `[terminal]`
- what the last request did, with the line and the file it went to
- after a restart of its process, the question and answer before this one

It never sends what is in your files or terminals. It leaves out names such as `.env` and
`id_rsa`, unless `allow_sensitive_paths = true` under `[agent]`.

`disable_ai = true` turns Flare off, and `reduced_motion = true` under `[agent]` keeps its
colors but not its movement.

## Windows and buffers

- `Ctrl-w s` splits horizontally (top/bottom); `Ctrl-w v` or `Ctrl-w d` splits
  vertically (side by side). Both windows keep the cursor.
- `Ctrl-w h/j/k/l` move focus between editor windows and docked panes.
- `Ctrl-w H/J/K/L` move the focused editor window or pane to the left, bottom,
  top, or right outer edge.
- `Ctrl-w >` and `Ctrl-w <` grow or shrink a vertical pane or editor split.
- `Ctrl-w +` and `Ctrl-w -` grow or shrink a horizontal pane or editor split.
- Prefix a resize with a count, such as `5 Ctrl-w >`, to move five cells.
- Drag a pane or editor-split divider with the mouse to resize it directly. The
  captured divider highlights immediately, follows the mouse, and returns to its
  normal appearance when released. Press `Esc` to cancel the drag.
- `Ctrl-w w` selects the next window.
- `Ctrl-w c` closes a window.
- `Ctrl-w =` balances editor splits or restores a focused pane's original size.
- `Ctrl-w _` and `Ctrl-w o` maximize or keep only the current window.
- `Ctrl-w z` maximizes the focused window or docked pane; press it again to
  restore the layout. Moving focus or changing the layout restores it first.
  The same chord zooms the focused file-list or diff pane in Git workspaces.
- `Space Space` toggles between your two most recently used buffers.
- `Space n` and `Space p` move through the buffer list in order.

## Terminal windows

Release downloads include terminals. To build them from source, use
`cargo build --features terminal`. That needs Zig 0.17, except on macOS.

`Ctrl-w t` opens a shell in a window, and jumps between it and where you were
from then on. In Helix mode the key is `Ctrl-w T`. `:terminal {command}` runs one command and keeps its output.

A focused terminal is live: every key goes to the program, except `Ctrl-w`.

| Keys | Action |
| --- | --- |
| `Ctrl-w` and a window key | Run that window command, such as `Ctrl-w k` or `Ctrl-w z` |
| `Ctrl-w Ctrl-w` or `Ctrl-w .` | Send `Ctrl-w` to the program |
| `Ctrl-w [` | Freeze the output to move through it, search and yank |
| `i`, `a`, `q` or `Enter` | Return from frozen output to the program |
| `Ctrl-w :` | Enter Command mode |

The mouse wheel scrolls back, and typing returns to the prompt. Dragging selects
output. Hold `Shift` to do either when a program uses the mouse itself.

A new terminal opens below the current window. If that is too small, it opens next
to the terminal with the most space. Without room for another split, it takes the
window of a finished command, or covers the terminal you used last. That one keeps
running, and `Ctrl-w Tab` shows it again.

`:q` hides a terminal and leaves its program running. `:bd!` ends the program,
and `:qa` quits Red. Red asks for `:qa!` before quitting while a terminal is
running something. Programs in terminals end with Red, and terminals are not part
of the workspace it restores.

The statusline shows a name such as `@shell`. Use it in a message to
[share the terminal with an agent](AGENT_WORKFLOW.md#share-your-own-terminal).

```toml
[terminal]
prefix = "Ctrl-w"        # the one key a terminal keeps
shell = "/bin/zsh"       # defaults to $SHELL
scrollback_lines = 10000
```

With Vim keys, bind `ToggleTerminal` to a key with a modifier, such as `"Ctrl-t"`
under `[keys.normal]`, to jump in and out with a single key.

## Command mode

Enter Command mode with `:`. By default, `;` repeats the previous character
search, as in Vim; it can be remapped explicitly in your configuration.

| Command | Action |
| --- | --- |
| `:w [file]` | Save, optionally under another name |
| `:w! [file]` | Explicitly overwrite a changed file or existing destination |
| `:wa` / `:wall` | Save every modified file buffer |
| `:wq` | Save and quit |
| `:x` | Save if modified, then quit |
| `:wqa` / `:xa` | Save every modified buffer, then quit (`!` overwrites files changed on disk) |
| `:q` / `:q!` | Quit, or quit while discarding changes (`:qa` / `:qa!` work too) |
| `:e <file>` / `:e!` | Open a file or discard local edits and reload from disk |
| `:diffdisk` | Compare a locally edited file with its changed disk version |
| `:<number>` / `:$` | Jump to a line or the last line |
| `:bn` / `:bd` | Select the next buffer or delete a buffer |
| `:bufdo {command}` | Run a non-interactive Ex command in every open buffer |
| `:!{command}` / `:!!` | Run a shell command or repeat the previous one |
| `:%!{command}` / `:2,5!{command}` | Filter the whole buffer or selected lines through a command |
| `:'<,'>!{command}` | Filter the lines from the last Visual selection |
| `:sp [file]` / `:vs [file]` | Open a horizontal or vertical split |
| `:terminal [command]` | Open a shell, or run a command, in a [terminal window](#terminal-windows) |
| `:close` / `:only` | Close the window or keep only the current window |
| `:wrap` / `:nowrap` | Enable or disable wrapping |
| `:syntax [language]` / `:syn [language]` / `:ft [language]` | Choose buffer-local syntax; use `auto` to reset or `off` to disable |
| `:languages reload` | Reload custom language definitions, trusted grammars, and changed language servers |
| `:join [count]` / `:join! [count]` | Join with normalized or preserved spacing |
| `:commands` | Open the command palette |
| `:messages` | Browse active notifications and recent messages |

When format-on-save is pending, `:wq` waits for the save to finish before
exiting. If the save fails or the buffer changes during formatting, Red stays
open so you can resolve it.

Shell commands run asynchronously in Red's working directory using `$SHELL -c`
on Unix or `COMSPEC /C` on Windows. Output streams into the Messages view while
the editor, language servers, and detached sessions remain responsive. Press
`Ctrl-c` in the selected running command to cancel it, or `Esc` to return to
editing while it continues. `%` expands to the current file, `#` to the
alternate file, and `!` to the previous shell command; prefix those characters
with `\` when they should remain literal. Ordinary `:!` jobs do not provide
interactive stdin. Range filters such as `:%!sort` pipe the selected text into
the command and replace it with stdout as one undoable edit; Visual `:` already
prefills the `'<,'>` range. Failed, cancelled, or outdated filters leave the
buffer unchanged, and stderr remains visible in Messages.

The bottom line shows the current notification. Routine feedback such as saves
and copies fades away without leaving a badge. The badge counts warnings or
errors needing acknowledgment, meaningful messages you may have missed, and
concurrent running operations. Informational messages count as seen after about
one second on the focused message line; every message remains in history. Open
the history with `Space m`, `:messages`, or a click on the message line. Use
`j`/`k` to browse, `/` to search full message text, `f` to switch between all,
active, needs-attention, and warning/error filters,
`Enter` to acknowledge, `y` to copy, and `Esc` to return. `Ctrl-d`/`Ctrl-u`
scroll long details; `D` clears inactive history. Messages are retained for
the current Red session, subject to the history limit.

### Missing rust-analyzer

If rustup reports that the project's toolchain lacks rust-analyzer, open
`:messages` and select the issue. Press `i` to review the rustup command,
then `Y` to install the component and retry failed servers. `Esc` cancels
the prompt. To install manually, press `y` on the issue to copy the command,
run it in your terminal, then use `:languages reload` in Red.

## Files changed outside Red

Red watches open files and protects your work when another editor, formatter,
Git operation, or agent changes them on disk. A clean buffer reloads
automatically. A dirty buffer remains unchanged, and Red marks the conflict
instead of overwriting either version. Deleted files stay
open and receive their own conflict indicator.

Run `:diffdisk` to compare the disk and buffer versions in a unified diff.
Its **Overwrite** button replaces only the version that the diff shows. If the
file changed again meanwhile, Red shows the new difference instead of writing.
The default choice keeps your local edits and leaves the disk
untouched. Use `:e!` to discard your edits and reload, `:w <file>` to save
them elsewhere, or `:w!` to overwrite the changed disk version deliberately.
Ordinary `:w` and `:wall` never silently overwrite an external change.

## Git workspace

The bundled Git plugin provides gutter signs and a full-screen status
workspace. Open it with `Space G`.

- `[h` and `]h` move between hunks.
- `Space h s`, `Space h u`, and `Space h r` stage, unstage, or reset a hunk.
- `Space c c` submits a commit message; `Space c q` cancels it.
- The commit editor shows branch and working-tree status followed by the staged diff.
  `:w` or `:wq` submits the message and returns to the workspace; `:q` cancels.

The commit menu also offers **Generate message**. With Codex installed and
authenticated, Red drafts a message from the staged diff while using recent
commit messages only as style examples; you can edit the draft before committing.

The workspace covers staged, unstaged, untracked, and conflicted files with an
adaptive diff pane. It also exposes synchronization, branch, remote, tag,
stash, worktree, log, reset, and interactive-rebase actions. Authentication
uses your existing SSH agent or Git credential helper.

The diff pane wraps long lines by default. Press `Tab` or `Ctrl-w w` to move
between the file list and diff; `Ctrl-w h` and `Ctrl-w l` focus a pane
directly. Wide terminals show the panes side by side; narrower terminals stack
the file list above the full-width diff, falling back to one focused pane only
when there is not enough height for both. In the diff, `j`/`k`,
`Ctrl-u`/`Ctrl-d`, `Ctrl-b`/`Ctrl-f`, and
`[h`/`]h` provide line, page, and hunk navigation. `W` toggles wrapping; when
wrapping is off, `h`/`l`, the arrow keys, and `0`/`$` scroll horizontally.

The bottom action strip follows the focused pane and selection. Press `?` or
`F1` for the complete, actionable list. In the file pane, `/` filters paths;
`Enter` applies the filter and `Esc` clears it. `C` or `Enter` on a section
heading collapses that section. Drag the vertical divider, or use `Ctrl-w <`
and `Ctrl-w >`, to resize the file pane; `Ctrl-w o` hides or restores it.
The chosen width is retained while the editor remains open.

The diff header keeps the file, staged state, change counts, and current hunk
visible. `M` toggles raw patch metadata, and `L` opens the complete patch in a
scratch buffer when the bounded preview is not enough. Line colors and exact
changed-word highlights use the active theme without replacing syntax colors.

Use `v` to select changed lines. Lowercase `s`, `u`, and `x` stage, unstage,
or discard the current changed line or selection; uppercase `S`, `U`, and `X`
apply the same operation to the current hunk. Destructive actions remain
confirmation-gated.

`:GitDiff <range>` opens this workspace on a commit range. `cached` and
`staged` show the index. `working` shows unstaged changes. A revision such as
`HEAD~2` or `main..feature`, or two revisions, selects that comparison. Paths
follow `--`, as in `:GitDiff HEAD~2 -- src/lib.rs`. `q` returns to the
working-tree list. In a range, `v` toggles old and new columns and `h` / `l`
move between them. `p` opens the focused side in a read-only split. `:q`
from either window returns to the diff.

## Agent workflow

The Agent pane uses Codex CLI 0.144.1 or newer with a completed `codex login`,
Claude Code 2.1.322 or newer with a completed `claude auth login` and
`agent.backend = "claude"`, or oh-my-pi 19.8.16 or newer with
`agent.backend = "omp"`. The first oh-my-pi session asks you to trust the workspace. Native tools then follow your oh-my-pi approval settings, and the default `yolo` runs commands without asking. Inline assist and commit messages require Codex.
Run `red --agent-check` for an offline prerequisite report, or use
`red --agent-check --strict` to return a non-zero status when setup is incomplete.

### Ask inline

Press `Space i` to review, explain, or refactor code beside the current source.
In Normal mode, Red targets the enclosing function when syntax information is
available, falling back to the current line. In Visual or Visual Line mode, it
targets exactly your selection. Visual-block targets are rejected. Enter a
request such as `extract the condition into a named boolean` or `review this
function for edge cases`.

Inline code changes are one **unsaved, undoable editor transaction**. Comments
and explanations never modify source. Exact foreground results apply
immediately by default; set `[agent] auto_apply_inline_edits = false` to review
them first. Background results and wider same-file edits always require
explicit approval. In a review
diff, `a` approves, `d` declines, and `Enter` does not apply the change.

Use `u` to undo an applied result, `r` to refine it, `Space H` to inspect retained
inline history, or `A` to prepare a full Agent follow-up. The follow-up remains
an unsent draft until you submit it yourself.

### Open the full Agent workspace

Press `Space A` from Normal or Visual mode. Red sends a bounded source excerpt,
selection, relevant diagnostics, and authoritative unsaved buffer contents.
Red checks the file revision before editing through its tools. Ordinary
edits save to disk. If the buffer contains unsaved work, you can keep the
edit unsaved, save both changes or decline.

Red 0.14.0 defaults to **Native** Codex.
Red asks for trust before the first Native session in each workspace and
remembers your approval locally. Cancel leaves your prompt unsent. Codex
may also remember trust across worktrees of the same Git repository.

Save the files you want to test, ask Codex to run `cargo test`, then check
the exit status above the reply. Codex's sandbox and approval policy govern
native commands and patches. Some can run without a prompt. To disable
them, set `native_codex = false` under `[agent]` in your Red configuration.

Click **Follow** or press `Alt-f` in the pane to preview editor edits.
Follow leaves permissions and your cursor alone. Use **Changes** or
`:AgentChanges` to jump to an edited line. `:AgentHistory` lets you review
and revert editor transactions. Native disk changes fall outside that history.

Ask the Agent to explain a subsystem and follow links in its answer directly
to source-anchored annotations. Click the model in the Agent header, press
`Alt+m`, or run `:AgentModel` to choose the model and reasoning effort for this
conversation without modifying global Codex
configuration.

See the [agent workflow and safety contract](AGENT_WORKFLOW.md) for the full
interaction model, commands, path boundaries, and failure behavior.

## Configuration

Red layers your configuration over embedded defaults:

```toml
# ~/.config/red/config.toml
theme = "red.json"
scrolloff = 8

[search]
ignorecase = true
smartcase = true

[keys.normal]
"Ctrl-s" = "Save"
```

Every mode has its own key table. A binding can name an action, list a sequence
of actions, define a nested chord, or invoke a plugin command:

```toml
[keys.normal]
"u" = "Undo"
"a" = [{ EnterMode = "Insert" }, "MoveRight"]
"g" = { "d" = "GoToDefinition" }
"Ctrl-j" = { PluginCommand = "BufferPicker" }
```

To make `j` and `k` move through wrapped text like `gj` and `gk`,
add this to your configuration:

```toml
[keys.normal]
j = "MoveScreenLineDown"
k = "MoveScreenLineUp"
```

If you already have a `[keys.normal]` section, add just the two assignments to
it. Counts follow screen lines too: `5j` moves like `5gj`. Visual modes
inherit these bindings unless you override them; operators such as `dj` and
`dk` still act on logical lines.

Bindings to `EnterMode = "Command"` also work in panel navigation and modal
workspaces. Normal-mode command bindings are inherited by visual modes; an
explicit visual-mode binding takes precedence. Text input, searches, and
unfinished Vim commands keep their characters. For example, this makes `;`
an alternative to `:` without changing what it types in insert mode:

```toml
[keys.normal]
";" = { EnterMode = "Command" }
```

The prefix guide can be configured independently:

```toml
[key_hints]
enabled = true
delay_ms = 250
```

See [`default_config.toml`](../default_config.toml) for every supported setting.

### Light and dark themes

Open the theme picker with `Space t` to preview and select a single theme.
For separate Light and Dark themes, press `Ctrl+t` in the picker and check
**Enable automatic switching**. Red keeps your current theme in the slot
that matches its editor background. It suggests `red-light` for a missing Light
choice and `red` for a missing Dark choice.

Choose either slot to edit it. `Tab` switches between slots, `Ctrl+r` switches
between matching and all themes, and `Enter` saves the selected theme for
that slot. `Alt+/` opens contextual shortcuts. Unchecking automatic
switching keeps the theme currently in use and remembers both preferences.

The picker saves these preferences in `config.toml`.

```toml
theme = "red.json"

[appearance]
mode = "terminal"
light_theme = "red-light.json"
dark_theme = "red.json"
```

Red uses `theme` at startup and switches only after the attached terminal
reports its appearance. It keeps the last working theme if the terminal is
silent or the chosen theme cannot be loaded. The appearance report protocol
is available through Red's Unix terminal input path. Delivery through a
multiplexer or remote connection depends on the terminal and that connection.

### Blood mode

Type `:blood` to spill blood over the page and switch to the bundled Blood
theme. Type it again to send the blood back into the cursor and return to your
theme. You can keep working while it moves. Your saved theme does not change.
Pictures stay whole, and blood flows behind them. Like Red's themes, it needs a
terminal with true color.

While blood mode is on, a few moments bleed too:

- Deleted text turns red and falls off the page. Undo brings it back as usual.
- A new error drips. When you fix it, the blood returns and the wound closes.
- Saving a file makes the cursor beat twice.

Letters that you delete one by one while typing don't bleed, and errors wait
until you leave insert mode. Red skips these moments over SSH, and pauses them
for a few seconds when the terminal can't keep up.

The first `.blood` file that you open bleeds once by itself, without `:blood`. The
blood is always calm there and flows back on its own. Your theme stays. This
doesn't happen when motion is turned off, or in a terminal over SSH.

**Flashing red:** by default, blood mode flashes red quickly over large parts of
the window. That can be dangerous for people with photosensitive epilepsy. This
setting makes it calmer, in Red and in Revide, after a restart:

```toml
calm_blood = true
```

Calm blood shows fewer drops, and leaves trails that dry slowly. It flashes much
less, but it is still a lot of red and a lot of movement. For no movement, set
`reduced_motion = true` under `[agent]` or turn off animations in Revide. Then
only the theme changes. Detached sessions never show the movement.

Revide paints all of this as a glossy liquid.

## Plugins and themes

Bundled plugins are enabled by default. Disable or configure them by ID:

```toml
disabled_plugins = ["barbecue"]

[plugin_config.lsp_symbols.icons]
enabled = false
```

Settings that you leave out keep their defaults.

Plugins that spawn processes need an explicit allowlist. For example, the Git
plugin uses:

```toml
[plugin_permissions.git]
process = ["git"]
```

Run `red --runtime-files` to list every visible plugin and theme. Eject a
bundled asset to customize it:

```shell
red --eject plugins/fidget.lua
red --eject themes/red.json
```

Files in `~/.config/red/plugins/` and `~/.config/red/themes/` override embedded
assets with the same filename. An ejected copy continues to shadow future
bundled updates until it is removed. Read the
[plugin system guide](PLUGIN_SYSTEM.md) for runtime details.

A theme can inherit another theme with `extends`. Red resolves the parent
like any other theme file: a file in your config directory wins, then
`$RED_RUNTIME`, then the bundled theme. `colors` merge one key at a time.
`tokenColors` are appended, so a rule in the child overrides the same scope
from the parent. `type` is kept from the parent unless the child sets it.
Inheritance follows at most four parents. A cycle names the file chain, for
example `a.json → b.json → a.json`.

```json
{
  "name": "my-red",
  "extends": "red.json",
  "colors": { "editor.background": "#FFFFFF" }
}
```

`red --print-config` prints the effective configuration, then the resolved
theme JSON with `extends` already merged. The JSON appears as TOML comments
so you can still load the output as a configuration file.

## Command-line reference

```text
red [files...]              # open one or more files
red -r <path>               # set the working directory root
red -c 'wrap = false'       # inline TOML override; repeatable
red --version               # print the installed version
red --print-config          # print effective config and the resolved theme
red completions <shell>     # bash, zsh, fish, powershell, or elvish
red --runtime-files         # list visible plugins/themes and their sources
red --eject <asset>         # copy a bundled plugin/theme into your config dir
red --agent-check           # report Codex integration prerequisites
```

Use `red --help` for the complete generated command-line reference.

## Troubleshooting

Red logs to `red.log` in its configuration directory by default. Relative
`log_file` values are resolved from that directory; absolute paths and `~/...`
paths are also supported.

- **LSP is not working:** confirm the language server is installed and on
  `PATH`.
- **A plugin is missing:** run `red --runtime-files` and check its source and
  activation status.
- **A theme is not found:** check its filename with `red --runtime-files` and
  validate custom theme JSON.
- **A bundled asset behaves like an old version:** an ejected file may be
  shadowing it. Delete the custom copy or replace it with
  `red --eject-force <asset>`.
- **Agent setup fails:** run `red --agent-check`, then install or update Codex
  and complete `codex login`, or do the same for Claude Code with
  `claude auth login`.
- **A session needs recovery:** follow
  [Session recovery](SESSION_RECOVERY.md).

Report reproducible problems in
[GitHub Issues](https://github.com/codersauce/red/issues).
