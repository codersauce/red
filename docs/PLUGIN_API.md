# Plugin compatibility

Red host API version `0.26.0` is defined by
[`src/plugin/host_api.json`](../src/plugin/host_api.json). That file is the canonical,
machine-readable list of execute actions, request actions, signatures, and introduction
versions. Runtime dispatch and the bundled-plugin corpus are checked against it in tests.

Plugin packages may declare a semver range in `red_api_version`. Red checks that range
before activation. A malformed or incompatible range quarantines that plugin and reports
the source path, stage, current API version, and this migration guide; editor startup and
unrelated plugins continue. While Red is pre-1.0:

- patch API releases fix behavior without intentionally changing signatures;
- minor API releases may add calls and fields, and may deprecate calls;
- removing or incompatibly changing a call requires a host-API minor bump, a change
  manifest entry, and a migration note.

Load runs parse, name resolution, and type checking against Red's host declarations
before activation. Diagnostics retain source spans and use stable families:
`HUSK-P0001` for parsing, `HUSK-T0001` for semantic/type errors, and `HUSK-A0001` for a
literal host call absent from the canonical schema. Literal host calls also check
required/optional arity (`HUSK-A0002`) and obvious literal argument types
(`HUSK-A0003`) against the machine-readable signature. Invalid static plugin
annotations use `HUSK-A0004`. `--no-typecheck` is an unsupported development
escape hatch; compatibility guarantees do not apply while it is enabled.

Host API `0.26.0` retains the complete `0.4.0`, `0.6.0`, `0.7.0`,
`0.8.0`, `0.9.0`,
`0.10.0`, `0.11.0`, `0.12.0`, `0.14.0`, `0.16.0`, `0.17.0`, `0.18.0`, `0.19.0`,
`0.20.0`, `0.21.0`, `0.22.0`, `0.23.0`, `0.24.0`, and `0.25.0` contracts, so existing packages that declare those minors
continue to load. Packages using the theme browser action should target `"red_api_version": "^0.23.0"`.

## Host API 0.26.0

`agent:pane_state` can report `omp` as its `backend`, and says what to call the agent and
which lists of sessions it has. See [Agent pane lifecycle](#agent-pane-lifecycle).

## Host API 0.25.0

`agent:activity` names a picture that the agent opened or made. See
[Agent event fields](#agent-event-fields).

## Host API 0.24.0

Plugins can mark a confirmation as [destructive](#destructive-confirmations).

## Host API 0.23.0

Plugins can open a [read-only split preview](#read-only-split-preview) and
display paired columns in a workspace diff.

Agent plugins can now read `session_id` when a conversation is restored and
`update.activity` and `update.phase` during a turn. See
[Agent event fields](#agent-event-fields) for compatibility with earlier hosts.

This release added the [theme browser](#theme-browser) and [Lua packages](#lua-plugins), along with explicit
[native Husk plugin profiles](EXTERNAL_PLUGINS.md#husk-language-profile).
A native plugin can use `HostValue {}` to create a dictionary for arbitrary
host data. A script-defined record keeps its nominal identity.

`red.snapshot.viewport()` and `red.editor.viewport()` expose
`indentation.shift_stops` when indentation levels follow variable widths.
The array contains positive display columns measured from the start of the
line. With `shiftwidth = 0` and `vartabstop = [4, 8]`, it contains
`{4, 12}`. The final interval repeats, placing the next stop at column 20.
For uniform levels, use `indentation.shift_width`.

## Lua plugins

Host API 0.23.0 includes Lua source entrypoints in external packages.
Each existing host call retains its introduction version and has a Lua
binding in the same schema. Use `red plugin api describe NAME` to look up
the Lua method by the existing action name. The schema also describes
common observed fields for the listed events. See the [author guide](PLUGIN_SYSTEM.md)
and [Husk port guide](HUSK_TO_LUA.md) for lifecycle, fixture and compatibility
details. The Husk examples in this reference describe the compatibility adapter.

## Theme browser

`red::execute("OpenThemeBrowser")` opens Red’s compact theme picker using the
current appearance preferences and returns an owned picker handle. The owner
can close it with `ClosePicker`, which restores the working theme if a preview
is open. Introduced in host API `0.23.0`.

## Standalone JSON-RPC packages

Host API `0.19.0` introduces the complete version 1 `[rpc]` contract for
standalone plugins written in any language. Its bounded, owner-scoped surfaces
cover commands, snapshots and transactions, editable documents, watches,
pickers, configuration, storage, statusline contributions, clipboard writes,
foreground messages, and text panels. Text panels support code highlighting, keyboard and F1 action
discovery, and action updates that preserve panel content and UI state. Red
validates package metadata and initialization before dispatch, starts a process
on first invocation, and cleans up connection-owned resources on exit. See the
[JSON-RPC plugin protocol](RPC_PLUGIN_PROTOCOL.md) for transport and method
contracts.

## Native tree panels

Host API `0.18.0` adds `UpdateTreePanel(id, tree: TreePanelSpec)` for panels
created with `CreatePanel`. A tree has a `root: PanelRow`, a `children` array of
`TreePanelChildren { parent: String, rows: [PanelRow] }`, and an `expanded`
array of node IDs. IDs are unique, opaque strings; the `notice:` prefix is
reserved for loading rows. `path` remains optional.
Each child listing names a directory node and preserves the caller's row order.
An empty listing represents a loaded, empty directory. An expanded directory
without a listing shows `Loading…` until the caller supplies its children.

Callers supply row labels, icons, semantic styles, and right-hand decorations.
Rust indexes the hierarchy and adds ancestry guides only when a row is displayed.
The panel retains selection by node ID across updates and uses the existing
keyboard, mouse, inline-search, and `panel:event:<id>` action handling. Callers
respond to expand/collapse actions by updating `expanded` and supplying any
newly loaded children. Duplicate node IDs, duplicate listings, and invalid
parents are rejected before replacing the displayed model.

Rust callers can construct `TreePanelModel::new(TreePanelSpec { ... })` and
pass it to `PanelManager::update_tree_panel`. Neo-tree's filesystem adapter
uses the same Rust layout for browsing and search, including match highlights;
tree row construction no longer executes in the Husk interpreter.

## Monotonic timing

Host API `0.17.0` adds `red::execute("MonotonicTime")`, returning an `i64`
millisecond count from an arbitrary process-local monotonic origin. Subtract two
readings to measure elapsed time; never persist a reading or compare it across
editor processes. Wall-clock changes do not affect it.

The bundled Git plugin uses this clock to schedule idle status polls after each
scan finishes. It waits at least five seconds and nine times the scan duration,
targeting a 10% background scan duty cycle. Unchanged results and failures also
back off the minimum delay up to 60 seconds. Explicit refreshes bypass the idle
cooldown, but requests received during a scan coalesce into one follow-up rather
than cancelling work. Failed scans retain the last successful status.
Working-tree diff statistics run only for staged or unstaged sections that
contain tracked changes.

## Messages

`Print(message)` displays transient informational status without retaining an
inbox entry. Use
`PrintWarning(message)` for a recoverable condition that needs transient warning
styling, such as reaching the end of a navigation sequence.

## Buffer selection

`GetEditorInfo` includes a stable process-local `id` on every buffer summary.
Use `OpenBufferById(id: i32)` to select that exact live buffer, including multiple
unnamed buffers that all have the display name `[No Name]`. Buffer IDs survive
buffer-list compaction but are not persistent across editor processes. The older
`OpenBuffer(name: String)` call remains available for unambiguous buffer names.

## Document-symbol breadcrumbs

Host API `0.13.0` adds `document_id` to `GetWindows` entries and successful
`DocumentSymbols` results, and to `file:saved` events. This identifies one live
buffer and survives buffer-index changes. Cache symbols by this ID and `revision`, not by the display or navigation
path. The optional argument to `DocumentSymbols` remains a buffer index. Responses
for closed, renamed, or changed documents return an error.

`GetWindows.breadcrumb_components` contains display-only path labels: relative to
the working directory when possible, otherwise home-abbreviated with `~`, otherwise
absolute. Native roots, drive letters, and UNC shares are preserved. Never use these
labels for file access or LSP requests.

`red::document_symbol_chain(symbols, position, file)` returns the containing symbol
ancestry from normalized document symbols. `position` uses zero-based UTF-16 LSP
coordinates; `file` is the response's navigation path. The native lookup preserves
the original records and works beyond the bundled plugin's former 512-symbol limit.

## Language-pack indentation

Host API `0.12.0` adds `languages.<id>.grammar.indents`, an ordered list of
package-relative query files. Packs using it must require `^0.12.0` or later.
See [the indentation query contract](LANGUAGES.md#indentation-queries) for captures,
fallback behavior, and portable fixtures. Older packs remain supported.

## Command arguments and completion

Host API `0.11.0` adds opt-in arguments to plugin commands:

```husk
#[red::command(
    name = "Service",
    arguments = true,
    completions = [["enable", "disable", "status"], ["local", "workspace"]],
)]
fn service(command: CommandInvocation) {
    red::execute("Print", command.raw_args);
}
```

`CommandInvocation` contains the exact registered `name`, whitespace-separated
`args: [String]`, and unexpanded `raw_args: String`. A callback may also accept
`Json` when it does not need the typed record. A palette or keymap invocation
without arguments receives an empty argument list. Existing commands continue to
take no parameters unless they opt in. The same `arguments` and `completions`
fields are accepted by `red::add_command` metadata.

Each inner completion array describes one argument position. Choices must be
nonempty strings without whitespace; an empty array leaves that position without
suggestions. Choices are hints, not validation: the callback must validate its
arguments. `Tab` and `Shift-Tab` cycle matching choices without invoking the
callback. Hidden commands stay out of completion, and built-in colon commands
retain precedence. There is no shell quoting, expansion, or completion callback.
Packages using these fields must target `^0.11.0` or later.

## Language-pack formatters

Host API `0.10.0` adds an optional `formatter` table to each language definition:

```toml
[languages.python.formatter]
name = "Black"
command = "black"
args = ["--quiet", "--stdin-filename", "{file}", "-"]
root_markers = ["pyproject.toml", ".git"]
```

Red launches the command directly, sends the document on standard input, and replaces
the document with UTF-8 standard output. `{file}` and `{workspace}` placeholders are
expanded in arguments and environment values. Project-local executables under
`node_modules/.bin`, `.venv/bin`, `venv/bin`, and `vendor/bin` take precedence over
`PATH`.

The global `[formatting]` table supports `on_save` (default `true`),
`trim_trailing_whitespace` (default `true`), and a `provider` of `auto`, `external`,
or `lsp`. Save-time formatting removes trailing spaces and tabs before invoking the
formatter, except for language ids in `trim_trailing_whitespace_exclude` (default
`["gitcommit", "markdown"]`). `auto` prefers an installed language-pack formatter and
falls back to LSP when the formatter is absent; a formatter that starts and fails does
not silently switch engines. Set `formatting.on_save = false` to disable automatic
formatting and its whitespace cleanup without disabling the explicit Format Document
action. The legacy
`lsp.format_on_save` flag remains accepted as an alias for either boolean value.
The modern key wins when both appear in the same config layer; later command-line
overrides still take precedence.

## Scratch-buffer workflows

`OpenScratchBuffer(callback, name, text, commands?)` accepts an optional `syntax`
language name plus optional `submit` and `cancel` plugin command names. The syntax
selection is local to the scratch buffer and falls back to automatic filename
detection when omitted or unknown. In a managed scratch buffer, `:w` and `:wq` invoke
the submit command without writing the display name to disk, while `:q` and `:q!`
invoke the cancel command without quitting Red. `Save`, `Quit`, and configured key
bindings follow the same routing. The options were added in host API `0.8.0`; calls
using the original three required arguments remain compatible.

The callback receives `buffer_index`. `CloseScratchBuffer(buffer_index)` closes the
active buffer without asking about changes. It does nothing unless that buffer is a
scratch buffer that the same plugin opened and got this number for. Closing buffers
frees their numbers, so a plugin that keeps the number should also remember the `id` of
the active buffer from `GetEditorInfo` and check it before it uses the active buffer.

## Read-only split preview

Inside a Lua handler, call `red.buffers.readonly_split(preview)`. The
request returns a result or a Red error. A callback can also be passed last.
The underlying host request is `OpenReadonlySplit(callback, preview)`.

```lua
local result, err = red.buffers.readonly_split {
    key = "base:main.rs",
    name = "Base revision",
    syntax = "main.rs",
    text = "fn main() {}\n",
    line = 0,
}
if err then red.ui.warn(err.message) end
```

| Field | Meaning |
| --- | --- |
| `key` | Stable key within the plugin. Repeating it updates the same preview. |
| `name` | Display label. The preview has no backing file. |
| `text` | Buffer contents. |
| `line` | Zero-based line to reveal. |
| `syntax` | Path used only to choose a highlighter. |
| `side` | Caller label, returned on the callback as `side`. |

The callback receives `buffer_index`, `reused`, and `side`.
`markdown_link_split_focus` chooses which pane keeps focus. Opening the preview
suspends an active workspace so the split is visible. `:q` from the source
or preview window closes the preview and resumes the workspace. Insert,
replace, and save are refused. The request, `WorkspaceModel.paired_columns`, and
the workspace event fields `detail_layout` (`unified` or `paired`) and
`detail_side` (`before` or `after`) were introduced in host API `0.23.0`.
`0.22.0` remains accepted. Omitted `paired_columns` defaults to false.

## External package primitives

`CompanionCall(callback, method, params, timeout_ms?)` lazily starts the calling
package's declared native companion and exchanges bounded JSON-lines RPC
messages. Red owns the process, matches responses to requests, enforces the
timeout, and stops the process when the package or editor shuts down.

`DocumentSnapshot(callback, path?)` returns the current text and revision for an
open document. `DocumentApply(callback, options)` atomically applies non-overlapping
edits after checking the expected revision and optional preimages. The result
contains an attributed transaction ID. `DocumentUndo(callback, options)` reverts
that exact transaction only while it is still the most recent transaction from
the same plugin. Red remains responsible for buffer state, dirty tracking, LSP
notifications, and undo history.

Plugin-owned storage is captured as an opaque namespaced extension in Red session
snapshots. Unknown extensions survive load/save cycles, allowing a package to
restore its workflow without Red understanding the payload.

These calls were introduced in host API `0.6.0`.

## Row-panel search and workspace path discovery

Host API `0.16.0` adds `CancelGitStatus` and `SetPanelStatus`.
`GetGitStatus(callback, path)` runs repository discovery, Git, and status
indexing in the background. Git is stopped after 30 seconds; failures arrive in
the result's `error` field. `CancelGitStatus(request_id)` cancels the calling
plugin's request and discards its callback. The ID returned by `red::request`
is also supplied as the callback's optional second argument, so plugins can
reject responses from an earlier panel session. Background Git does not write
the optional index refresh.

`SetPanelStatus(id, status)` displays nonselectable footer text independently of
row contents and the search prompt. An empty string clears it. Neo-tree uses
this for slow Git refreshes and errors; `R` retries, and existing decorations
remain visible but are labelled stale after a failed refresh. Directory watcher
events are debounced, with at most one Neo-tree Git scan in flight and one
follow-up refresh queued.

Host API `0.15.0` supports an inline search prompt owned by an existing row
panel. `OpenPanelSearch(id, initial, prefix)` focuses that prompt,
`UpdatePanelSearch(id, status)` replaces its compact result indicator,
`KeepPanelSearch(id)` preserves the query while returning focus to row
navigation, and `ClosePanelSearch(id)` removes it.

Input emits ordinary `panel:event:<id>` events with actions `search_query`,
`search_move`, `search_submit`, `search_reveal`, `search_keep`, and
`search_cancel`. The current query is provided in `text`, while `row` identifies
the current selection. Up/Down and `Ctrl-p`/`Ctrl-n` move the selection; Enter
submits, `Ctrl-Enter` requests reveal, `Shift-Enter` keeps the prompt, and
Escape cancels.

`SearchWorkspacePaths(callback, path, query, directories_only)` performs a
bounded, asynchronous, ignore-aware recursive filesystem search. Its result
contains the original `query`, `directories_only`, ranked `matches`, synthetic
directory `children`, expanded ancestor paths, the total match count,
`truncated`, and an optional `error`. Paths are normalized relative to the
requested workspace root. `InvalidateWorkspacePaths(path)` drops its cached
index after filesystem changes. Neither call grants subprocess permissions.

## Workspace content search

`SearchWorkspaceContent(callback, options)` searches files on disk under the
editor's current directory, captured when the host accepts the request. Supply
`pattern` (string) and `regex` (boolean). Optional booleans `hidden`, `ignored`,
and `follow` default to false. Following links may reach files outside the
workspace. `preview` defaults to true and `generation` defaults to zero.

When a file matches, the requesting plugin receives one `workspace_search:first_match`
event with `request_id` and `item`. The final callback includes that row. Check the
request ID before applying either update to a picker.

The callback receives the result and request ID. The result includes `root`,
`generation`, `items`, `total`, `truncated`, and `error` (empty on success).
Each picker item includes an absolute location, zero-based line, UTF-8 byte
column and preview ranges, plus character ranges relative to its displayed
detail. Results contain up to 500 matching lines and 2 MiB of item JSON.
`total` counts collected rows before payload or plugin heap trimming. Compare it
with the delivered row count when indicating truncation. An error may accompany
partial results if the worker could not read a path.

`CancelWorkspaceSearch(request_id)` cancels the calling plugin's request and
suppresses its callback. Both calls were introduced in host API `0.22.0`.

## Workspace file operations

`FileOperation(callback: fn(Json), operation: Json)` applies a structured filesystem
operation inside the active workspace. Supported `kind` values are `create`,
`create_file`, `create_directory`, `rename`, `move`, `copy`, `delete`, `trash`,
`restore`, `undo_trash`, and `stat`. Mutation paths must be workspace-relative; the host
rejects absolute paths, parent traversal, workspace-root mutation, symlink escapes,
self/descendant copies, and implicit overwrites.

Create requests accept `path`; `create` treats a trailing slash as a directory and
supports bounded Bash-style list and range brace expansion. Rename, move, and copy
accept `source` and `destination`. Delete, trash, restore, and undo accept `paths:
[String]`. Results contain `ok`, an optional `error`, and operation-specific path data.
Trash restoration is available only on platforms whose system trash API exposes stable
item identities.

`FileOperation` was introduced in host API `0.4.0`.

## Compact plugin dialogs

`OpenInput(title: String, initial: String, handlers: ComposerHandlers)` opens the same
compact, single-line input used by LSP rename. It submits through
`ComposerHandlers.submitted` and cancels through `ComposerHandlers.cancelled`.

`OpenConfirm(title: String, message: String, handlers: PickerHandlers, options?: Json)`
opens a compact Accept/Cancel dialog. Cancel is selected by default; Left or `y` selects
Accept, Right or `n` selects Cancel, Enter confirms the selection, and Escape cancels.
Accept invokes `PickerHandlers.selected` with an item whose `id` is `accept`;
cancellation invokes `PickerHandlers.cancelled`.

Both calls were introduced in host API `0.4.0`, and their callback handles remain owned
and released by the calling plugin.

## Rich confirmations and busy overlays

The optional `OpenConfirm` options object accepts `accept_label`, `cancel_label`, and
`rows`. Each row is an array of `{ text, style }` segments, allowing a plugin to present
bounded, theme-aware details while retaining the host dialog's safe default and input
behavior. Calls without options keep the original compact presentation.

`UpdateOverlayBusy(id: String, busy: bool)` adds host-driven spinner animation before
the first visible line of an existing overlay. The host owns frame timing and redraws;
plugins only toggle busy state and replace the overlay content when work completes.

These additions were introduced in host API `0.9.0`.

## Destructive confirmations

Set `destructive = true` in the `OpenConfirm` options when accepting loses work or data.
Red draws the accept button in the theme's error color. The keys and the default choice
stay the same. In Lua, `ui.confirm` accepts the same field:

```lua
local agreed = ctx.ui.confirm {
  title = "Delete draft",
  message = "This cannot be undone.",
  destructive = true,
}
```

Introduced in host API `0.24.0`. Earlier hosts reject the field in `OpenConfirm` options,
so a package that uses it needs `red_api = "^0.24.0"`.

## Declarative plugin authoring

Top-level functions can declare commands, event listeners, state, configuration,
and lifecycle hooks directly:

```husk
struct SymbolsState {
    request: i32,
    enabled: bool,
}

#[red::state]
fn initial_state() -> SymbolsState {
    return SymbolsState { request: -1, enabled: true };
}

#[red::config("plugin_config")]
fn configuration_loaded(event: Json) {
    red::state_patch(SymbolsState {
        enabled: event.value.symbols.enabled,
    });
}

#[red::command(
    name = "LspDocumentSymbols",
    title = "Show document symbols",
    category = "LSP",
    description = "Find symbols in the current document",
    aliases = ["outline", "symbols"],
    scope = "global",
)]
fn document_symbols() {
    red::request("DocumentSymbols", show_document_symbols);
}

#[red::on("timeout:callback")]
fn symbol_batch_timeout(event: TimerEvent) {
    // Handle a host-owned timer notification.
}

#[red::lifecycle("deactivate")]
fn stop_background_work() {
    // Cancel timers or release plugin-owned resources.
}
```

`#[red::command]` requires a nonempty `name`, a zero-argument function by default, and
optional string `title`, `category`, and `description` fields plus an optional
string-array `aliases` field. `visible = false` hides a command from the command
palette and colon completion without disabling direct invocation or keymaps.
The optional `scope` is `"editor"` by default. Set it to `"global"` only for
commands that are safe and meaningful when a plugin panel owns focus, such as
workspace pickers or pane toggles. Packages using command scope must declare
`"red_api_version": "^0.7.0"`.
`#[red::on]` takes exactly one nonempty event-name string and requires a
one-argument function. A function may subscribe to multiple distinct events by
repeating `#[red::on(...)]`.

`#[red::state]` marks one zero-argument initializer with an explicit named record
return type. Red runs it after static registration and before activation, stores
its concrete record privately for that plugin, and makes it available through
`red::state()`. Update individual named fields with a sparse record literal:

```husk
red::state_patch(SymbolsState { enabled: false });
```

Patches retain every omitted field and reject unknown fields or records that do
not belong to the current plugin. They avoid rebuilding unrelated collections,
which makes them preferable for state containing picker results, transcript
blocks, or other larger values. Use `red::state_set(state)` only when replacing
the complete record intentionally. Existing `red::state("key")` and
`red::state_set("key", value)` calls remain supported and independent of the
typed record; reserve them for explicit compatibility or high-volume payload
boundaries that cannot safely live inside the typed state snapshot.

`#[red::config("key")]` binds a one-argument callback to an initial `GetConfig`
request. `#[red::config]` requests the complete configuration. Configuration
requests are staged and delivered only after state initialization and activation
succeed. Each key may be bound once per plugin.

`#[red::lifecycle("hook")]` binds a function to `activate`, `deactivate`,
`before_exit`, `state_export`, or `state_import`; activation, deactivation, and
export callbacks take no arguments, while exit and import callbacks take one.
An explicitly annotated hook takes precedence over a conventionally named
function, which remains supported for compatibility.

Red validates these annotations before activation, retains source diagnostics,
and registers their generation-safe callbacks in source order. State
initialization, activation, configuration requests, and lifecycle registration
participate in the same transactional reload as imperative commands and
listeners: failed validation, ownership conflicts, initializer failures, or
activation failures cannot replace or leak the previous plugin's wiring.
Annotations are supported on top-level functions only, including functions in
package source modules. Other attribute namespaces are ignored by Red.

`red::add_command(name, callback[, metadata])` accepts an optional `Json` object
with `title`, `category`, `description`, `aliases: [String]`, `visible: bool`,
and `scope`. Red uses visible commands to populate the command palette; aliases
are search terms and do not create alternate colon commands. The palette shows
the exact, case-sensitive `:Name` invocation when it is available and resolves
keymaps from the user's effective configuration.

The optional scope is `"editor"` by default. Set it to `"global"` only for
commands that are safe and meaningful when a plugin panel owns focus, such as
workspace pickers or pane toggles. Global commands use the configured
normal-mode binding from focused panels, subject to keys reserved by that
panel's own input handling. Existing two-argument registrations and metadata
without a scope continue to work. Imperative `red::add_command` and `red::on`
remain supported for dynamic or conditional registrations, including
process-specific and filesystem-watch-specific event names.

## Callback-scoped pickers

New pickers should use
`OpenPicker(title: String, items: [PickerItem], options: PickerOptions, handlers: PickerHandlers)`.
The host returns an opaque integer handle that may be passed to `UpdatePickerItems`,
`UpdatePickerQuery`, `UpdatePickerSelection`, `UpdatePickerStatus`, `UpdatePickerBadges`,
and `ClosePicker`. Plugins must not assign or interpret this handle.

```husk
red::execute("OpenPicker", "Themes", items, PickerOptions {
    placeholder: "Filter themes",
}, PickerHandlers {
    changed: theme_changed,
    cancelled: theme_cancelled,
    selected: theme_selected,
});
```

`PickerHandlers` accepts `selected`, `cancelled`, `changed`, `query`, and `action`
callbacks; unused handlers may be omitted. `changed`, `query`, and `action` can run
repeatedly. Selection and cancellation are terminal: the host consumes every handler for
that picker before invoking the terminal callback. Closing or replacing the dialog,
reloading its plugin, or unloading its plugin also releases the handlers. Stale handles
are ignored.

Callbacks are retained by the runtime and delivered only to the plugin that opened the
picker. They do not use global `picker:*:<id>` subscriptions. Picker items and callback
payloads use the declared `PickerItem`, `PickerCancelled`, and `PickerActionEvent` records;
the `PickerItem.data` field remains `Json` so a plugin can attach its own payload.

`PickerOptions.badges: [String]` labels active filters at the start of the footer divider,
in the theme's warning color, while `status` keeps its place at the end. Use them for state
that changes what the picker covers, such as `+hidden` or `+ignored`, and leave them empty
for defaults so a badge always marks a departure from them.
`UpdatePickerBadges(id: i32, badges: [String])` replaces the list; send it whenever that
state changes, including before the user has typed a query. When the divider is too narrow,
trailing badges are dropped whole rather than truncated. Both were introduced in host API
`0.22.0`.

`OpenPicker` was added in host API `0.3.0`. New plugins targeting this Red release should
declare `"red_api_version": "^0.7.0"`. The numeric-ID `OpenDynamicPicker` API remains
available for compatibility, but new plugins should not use it.

## Agent composer

Plugins that collect a multiline request should call `OpenComposer(title: String, query: String, history: [String], handlers: ComposerHandlers)`. `submitted` receives the complete prompt as a `String`; `cancelled` receives a `ComposerCancelled` record. Both are terminal one-shot callbacks scoped to the plugin that opened the composer, so plugins do not allocate IDs or register synthetic event names.

```husk
red::execute("OpenComposer", "Agent prompt", draft, history, ComposerHandlers {
    submitted: prompt_submitted,
    cancelled: prompt_cancelled,
});
```

The host owns multiline editing, wrapping, cursor movement, and history navigation; it does not send a callback for each keystroke. Input is limited to 128 KiB so an escaping-heavy prompt remains within the Codex app-server frame limit; an oversized paste leaves the current draft intact and shows a validation message. The prompt starts in Insert mode. Enter or `Ctrl-Enter` submits; `Alt-Enter`, `Shift-Enter`, or `Ctrl-j` inserts a newline; Escape enters Normal mode. Normal mode uses the same Unicode-aware word motions, character searches, text objects, and transactional edits as file-backed editor buffers: counts, `d`/`c`/`y` operators, `f`/`t`/`F`/`T`, `;`/`,`, Visual selections, `p`/`P`, `u`/`Ctrl-r`, dot-repeat, and local macros operate on the prompt itself. `/` and `?` search only the prompt; `:` and application commands are not exposed. In idle Normal mode, Enter submits and Escape cancels. Enter finishes an active search without submitting, and unfinished operators or visual selections never accidentally send the prompt. Escape leaves Visual or Search mode without closing the composer. `Ctrl-c` cancels from either mode. `Ctrl-p` / `Ctrl-n` moves through the supplied history while preserving the current draft. See [keyboard compatibility](KEYBOARD.md) for terminal-specific limitations and diagnostics.

`OpenComposer` was introduced in host API `0.3.0`. The numeric-ID `OpenAgentComposer` API and its `composer:submitted:<id>` / `composer:cancelled:<id>` events remain available for compatibility with `0.2.0` plugins.

`AgentArchiveSession(session_id: String)` was also introduced in host API `0.2.0`. Use it when Codex app-server has already stopped and the host must not send an interrupt to a replacement process that may reuse the same session ID. Use `AgentCloseSession(session_id: String)` for a live session that should be closed normally.

Host API `0.9.0` adds `AgentResumeSession(cwd, session_id)` for rejoining a
persisted Codex thread and `AgentForgetSession(session_id)` for an explicit new
conversation. The bundled Agent plugin renders
`agent:conversation_restore_pending` while the thread reconnects, then replaces
the cached projection from `agent:session_restored` unless it already shows that
thread; a
`agent:session_restore_failed` event converts the cached transcript to clearly
archived context.

## Edit history

`EditHistory(callback, scope?: String)` returns the attributed undo history. Without
`scope` it returns the active buffer's whole tree in node order, as before. Host API
`0.21.0` adds `"workspace"`, which covers every open file, newest first, limited to
500 entries, and `total`, the number of entries before that limit. Results carry
`scope` (`"buffer"` or `"workspace"`).

Unscoped entries keep exactly the original fields (`transaction_id`, `label`,
`origin`, `current`, `timestamp_ms`, `edits`, and the tree links). Workspace entries
keep those fields except `edits`, and add:

| Field | Meaning |
| --- | --- |
| `file` | Workspace-relative path, or the buffer name. |
| `buffer_id` | Buffer that owns the transaction. |
| `applied` | Whether the transaction is part of the current text (false once undone). |
| `age` | Short relative time such as `just now` or `5m ago`. |
| `added`, `removed` | Changed line counts. |
| `document` | A ready-to-show unified diff in the `WorkspaceModel.detail_document` shape, with hunk headers, context and line numbers. |
| `turn`, `prompt` | For agent edits: the one-based turn in the current conversation and an excerpt of the prompt that started it. |

Workspace entries leave out `edits`, whose texts are unbounded; use `document`. A
workspace result too large for the plugin heap is trimmed to its newest entries, and `total`
still counts them all.

`RevertTransaction(transaction_id)` finds the buffer that owns the transaction, so a
workspace history can revert edits in files other than the active one.

## Agent pane lifecycle

Host API `0.21.0` moves the Agent pane's conversation lifecycle into the editor
core. The core owns the Codex thread, the turn phase, the follow-up queue, cancel
intent, and transcript recaps; the bundled Agent plugin sends intents and renders
the state the core publishes.

| Call | Purpose |
| --- | --- |
| `AgentSubmit(text: String, transcript: String)` | Send a message. The core starts a thread, sends now, or queues it behind the running turn. `transcript` is the pane's visible conversation, replayed only when the message must continue in a new thread. |
| `AgentStop()` | Interrupt the running turn. The thread is kept. |
| `AgentSendQueued(transcript: String)` | Resume follow-ups held after a stop, failure, or lost app-server. |
| `AgentDiscardQueued()` | Drop follow-ups that were not sent. |
| `AgentReset(start: bool)` | Forget the current thread and queue; `start` begins the next thread right away. |

After every change the core sends `agent:pane_state` with `backend` (`codex` or
`claude` since host API 0.23.0, also `omp` for oh-my-pi since 0.26.0, default to `codex` on
earlier hosts), `backend_name` (the name to show, such as `Claude Code`) and `session_scopes`
(the values that `AgentListSessions` can tell apart for this agent: `red`, `workspace` and
`all`), both since 0.26.0, and `phase` (`idle`,
`starting`, `restoring`, `working`, or `stopping`), `session_id`, `turn_id`,
`in_flight` (the running turn's `{ id, text }` message), `queued` (unsent
messages, oldest first), `paused`, `stop_failed`, `recap_pending`,
`interrupted` and `resume_pending` (see below). Render
queued messages from `queued` and commit `in_flight` to the transcript once per
`id`; both come from the same snapshot, so a message never disappears between
the queue and the transcript. The core also resumes a persisted thread itself
after `agent:conversation_restore_pending`, so a pane using these calls must not
also call `AgentResumeSession`.

Host API `0.21.0` also adds two text-panel surfaces for conversation panes. A
`TextPanelBlock` with `kind: "queued"` draws a dimmed `You · queued` prompt card
for a message that has not been sent yet. A compact conversation pane (see
[Text panels](#text-panels)) emits `panel:event:<id>` with `action: "view"` and
`text` set to `"hidden"` or `"visible"` when it leaves or returns to the screen.

The per-session calls below remain available for other plugins and older packages.

## Agent conversation continuity

Host API `0.21.0` also lets the Agent pane continue a conversation across launches
and ask the user what to do when Codex stops in the middle of a turn.

| Call | Purpose |
| --- | --- |
| `AgentPrepare()` | The pane is about to be used: resume a saved thread now instead of on the first message. |
| `AgentResolveInterruption(choice: String, transcript: String)` | Answer an interrupted turn with `retry` (send the message again), `continue` (ask Codex to pick up where it stopped), or `dismiss` (leave it; queued follow-ups stay paused). |

`agent:conversation_resumable` carries a conversation saved by an earlier launch
in this workspace (the `agent:conversation_restore_pending` payload plus `age`,
such as `"2 hours ago"`). The core does not start Codex for it; the thread
resumes on `AgentPrepare` or the next `AgentSubmit`, and
`agent:pane_state.resume_pending` stays true until then.

When Codex stops during a turn, `agent:pane_state.interrupted` holds that turn's
`{ id, text }` message. The core still resumes the thread, but sends nothing,
queued follow-ups included, until `AgentResolveInterruption` or a new
`AgentSubmit` answers it.

`AgentPrompt` automatically attaches bounded editor context containing the active visual selection or a roughly 80-line cursor excerpt, unsaved-state metadata, cursor/range, and intersecting diagnostics. Files outside the workspace, ignored paths, common credential/secret filenames, and binary buffers are omitted. Plugins that need to inspect or explicitly override this context can call `GetAgentContext(callback)` and `AgentPromptWithContext(session_id: String, text: String, context: Json)`; the context object accepts `uri` and `text` fields and is included in the direct Codex turn.

## Text panels

`CreateTextPanel`, `UpdateTextPanel`, and `AppendTextPanel` provide a source-backed conversation surface. `TextPanelBlock` accepts an `id`, `kind` (`user`, `queued`, `agent`, `error`, or `text`; `queued`, introduced in `0.21.0`, draws a dimmed prompt card for a message that has not been sent yet), `format` (`plain`, `markdown`, or `code`), and `text`; `code` blocks may include a `language` name for syntax highlighting. Code rendering preserves indentation, repeated spaces, and logical blank lines while wrapping to the panel width. An omitted or unsupported language remains readable verbatim. The host preserves the source independently from its rendered layout. These calls were introduced in host API `0.2.0`; `code` and `language` require `0.19.0`.

Both row and text panels accept `side: "left"`, `"right"`, `"top"`, or
`"bottom"` in `PanelConfig`. `width` is measured in columns for left/right panes
and rows for top/bottom panes. Users can move a focused pane using
`Ctrl-w H/J/K/L`, resize it using `Ctrl-w <` / `>` or `Ctrl-w -` / `+`, or drag
its divider. The host remembers widths and heights independently and preserves
the pane's stable ID, source blocks, scroll state, focus, and composer draft.
While dragging, the host highlights only the captured divider. It prefers the
theme's `sash.hoverBorder`, `panelTitle.activeBorder`, or `focusBorder`, then
derives a readable accent when those colors are absent or insufficiently
contrasted. Plugins do not need to configure a border to make resizing visible.

`PanelConfig` may include `composer: Json { placeholder: String, rows: i32 }` for a persistent footer composer and `header_actions` for panel-owned actions. Existing `{ id, label, compact_label? }` declarations remain clickable header controls. Host API `0.19.0` also accepts `key`, `group`, `description`, `priority`, `enabled`, and `show_in_header`. In a panel with a composer, enabled actions with `show_in_header: false` are listed as clickable `key label` hints on a row under the composer. A focused panel dispatches enabled shortcuts only from idle Normal mode; search, Visual selection, incomplete motions, composer input, and links under Enter keep precedence. Enabled hidden actions remain searchable and executable through F1; disabled actions appear after an update makes them available. `SetTextPanelActions(id, actions)` replaces the action list without recreating the panel. Row panels can also set `surface: ThemeStyleSpec` and `border: ThemeStyleSpec` to resolve theme-aware panel foreground, background, and separator colors without affecting other panels. Actions emit `panel:event:<id>` using their configured `id`; compact labels are selected automatically on narrow panels, while priority keeps essential actions visible where possible. Focus the footer with `FocusTextPanelComposer(id)`, update its enabled/status state with `SetTextPanelComposerState(id, enabled, status?)`, replace its bounded prompt history with `SetTextPanelComposerHistory(id, history)`, and clear its draft with `ClearTextPanelComposer(id)`. `SetTextPanelComposerHistory` was introduced in host API `0.15.0`; it normalizes, deduplicates, and limits supplied entries without changing the current draft.

Host API `0.21.0` adds `EnterTextPanelContext(id, placeholder, options?)` to give
a plugin a temporary in-pane surface while retaining the panel's blocks, scroll
position, search state, status, composer draft, and composer focus. The
conversation composer is hidden and replaced by a search field at the top of an
embedded picker. Action blocks
become selectable rows; arrows and `Ctrl-j` / `Ctrl-k` move between them, `Enter`
emits `activate_block` for the selected row, and `Esc` or `Ctrl-c` emits
`filter_cancel`. Editing the search field emits `filter_input` with its complete
contents. Passing `Json { key: String, query: String }` restores the initial
query and the selection and scroll position previously remembered for that key;
if the old selection disappears, the nearest remaining row is selected instead.
The options can also hold `tabs: [Json { id, label, compact_label? }]`, the
selected `tab` id, and a `tab_shortcut` key. The host shows the tabs in a row
under the search field, using the compact labels, and then only the selected
tab, when the pane is too narrow. Clicking a tab, or pressing `Tab`,
`Shift-Tab` or the shortcut to move to the next or previous one, selects it and
emits `context_tab` with its id as `text`.
`Alt-p` emits `session_preview`; plugins can display read-only latest-turn
details with `SetTextPanelPreview(id, Json { session_id, prompt, response,
loading?, error? })`, or hide them by omitting the second argument. The host
places previews beside wide pickers and beneath narrow pickers. Request the
contents with `AgentReadSessionPreview(callback, cwd, session_id)`, which reads
persisted history without resuming the thread or changing conversation state.
`AgentListSessions(callback, cwd, scope, query, exclude_session_id,
search_contents?)` answers with `Json { sessions, more?, error? }`: at most the
200 most recently updated matches, with `more` set when older ones were left
out, which a query can still find. The `red` and `workspace` scopes list threads
started in `cwd`; `all` lists every interactive thread. A query matches every
word, ignoring case, against each thread's name and first prompt. With
`search_contents` set, it also searches conversation text, which Codex does by
scanning every saved conversation and can take many seconds, so list titles
first and search contents second. Each session has `id`, `cwd`, `label`,
`detail`, `snippet`, `source`, `time_group`, `updated_at`, `is_red`, and
`resumable`, which is set for a Red thread from `cwd`; pass it as
`AgentSwitchSession`'s `resume` argument, since any other session continues in
a new thread. In a picker context, replacing the blocks with an empty list also
selects the first row of the next update.
Call `ExitTextPanelContext(id)` to restore the retained conversation
exactly. `AgentListSessions`, `AgentReadSessionPreview`, `AgentSwitchSession`,
`EnterTextPanelContext`, `ExitTextPanelContext`, and `SetTextPanelPreview` were
introduced together in host API `0.21.0`. A second enter is ignored until the
current context exits.

A focused footer is a host-owned modal text area, not an editor file buffer. It supports Unicode-safe editing, wrapping, click-to-position cursor movement, counts, Vim word and character motions, `d`/`c`/`y` operators, inner/around text objects, Visual/Visual-line/Visual-block selections, transactional undo/redo, local yank/paste registers, dot-repeat, local macro recording, and prompt-local `/` or `?` searches. Its mode, pending operator, selection, undo tree, register, and search never alter the main editor. File writes, Ex commands, window operations, LSP requests, and plugin callbacks cannot be invoked through textarea keys.

The footer uses the same Enter policy as `OpenComposer`: Enter or `Ctrl-Enter` submits; `Alt-Enter`, `Shift-Enter`, or `Ctrl-j` inserts a newline. While the footer is focused, `Ctrl-j` edits the prompt rather than scrolling the conversation. Escape enters Normal mode. In idle Normal mode, Enter submits and Escape emits `composer_blur`; Escape from Visual or Search mode first returns to Normal. `Ctrl-p`/`Ctrl-n` navigate local prompt history. In Insert mode, Up moves within a multiline draft until the first visual row, then recalls older prompts; once history navigation starts, Up/Down browse entries and Down past the newest entry restores the exact draft and cursor. `Ctrl-r` opens an empty, editable `Search prompts:` field with matching history entries previewed separately; repeated `Ctrl-r` selects older matches, Enter loads the selected match without submitting it, and Escape or `Ctrl-g` cancels. Normal-mode `Ctrl-r` remains redo, and `/` or `?` remains prompt-local text search. `Ctrl-c` remains a pane-level shortcut that emits `interrupt` without changing the composer draft or focus. Successful submission emits `panel:event:<id>` with `action: "submit"` and the complete `text`; other footer actions include `composer_focus`, `composer_blur`, `interrupt`, `clear`, `new`, `history`, and `close`. `SetPanelVisible(id, visible)` hides or restores a panel without discarding its blocks, scroll position, or draft. Replacing text-panel blocks with an empty list resets scrolling and restores tail-following. Side panels with a footer composer are responsive: at their declared width they take at most 45% of the terminal, a width the user chose by resizing still leaves the editor 40 columns, and no conversation pane docks narrower than 32 columns. Several conversation panes dock in order while each still gets 32 columns and the editor keeps 40. A pane that does not fit stops docking: it covers the editor while it has focus and steps aside when the editor does, emitting `panel:event:<id>` with `action: "view"` and `text` `"hidden"` or `"visible"` so the plugin can announce output the user cannot see.

### Agent event fields

Host API `0.23.0` adds the following fields to Agent notifications. Red sends
both the new fields and their legacy equivalents. Plugins supporting earlier
hosts can fall back to the legacy fields. Saved conversation snapshots keep
their existing format.

| Event | Field | Values | Deprecated field |
| --- | --- | --- | --- |
| `agent:conversation_restore_pending`, `agent:session_restored`, `agent:conversation_resumable` | `session_id` | Same session ID as `thread_id` | `thread_id` |
| `agent:activity` | `update.activity` | `thought` or `tool` | `update.session_update` |
| `agent:activity` | `update.phase` | `updated` for a thought, `started` or `finished` for a tool | `update.session_update` |

Host API `0.25.0` adds `update.picture` to `agent:activity`. It is present when a
tool has opened or made an image file, and holds Markdown such as:

```markdown
![shot.png](</work/shot.png>)
```

A block of the agent's conversation with that text and `format = "markdown"` shows
the picture. Earlier hosts leave the field out.

Recovery starts with `agent:conversation_restore_pending`. The pane can accept
a draft while `AgentResumeSession` reconnects. Wait for `agent:session_restored`
before sending it to that session. Handle `agent:session_restore_failed` if
the conversation can no longer be resumed.

The legacy activity tags are `agent_thought_chunk`, `tool_call` and
`tool_call_update`. For tools, `update.kind` describes the operation (for
example, `read` or `edit`). Use `update.status` to distinguish a successful
tool call from one that failed or was cancelled.

In `agent:completed`, `stop_reason` is `completed` on success and
`interrupted` after a stop. Other provider statuses, such as `failed`, pass
through. The pane also accepts the legacy success value `end_turn`.

## Quarantine and self-check

Plugins load independently. Source, version, dependency, compile, activation, and runtime
failures quarantine only their owner. In the editor, `:plugin-status` lists every
configured plugin's state for the session (active, starting, loads on first use,
disabled, or quarantined), with the stage and full reason for each quarantine.
`red --self-check` prints every bundled plugin's status. Required plugin dependencies must be active or the dependent plugin is
quarantined with the dependency chain. A request result too large for a plugin's memory
does not quarantine it; see [Oversized request results](#oversized-request-results).

Plugin subprocesses inherit only the standard execution, locale, temporary-directory,
platform, and SSH-agent environment keys. Explicit environment overrides remain
allowlisted. Process stdin is limited to 16 MiB, raw output to 2 MiB, individual
streaming lines to 256 KiB, and pending process events to 16 (at most roughly 32 MiB
of payload); oversized output is
reported without letting an untrusted process grow editor memory indefinitely.

## Oversized request results

Each Husk plugin runs with a 64 MiB heap. Host API `0.20.0` checks each request result
against the plugin's free heap before any plugin code runs, instead of letting the
callback fail and quarantine the plugin:

- `DocumentSymbols`, `WorkspaceSymbols`, and `References` results are delivered unchanged
  when they fit in half of the free heap. Larger ones keep the leading entries of
  `symbols` or `references` that fit in that half. The other half is the plugin's room to
  work with the list, for example to build picker items from it.
- Every successful result of those three requests includes `total`, the number of
  entries before any trimming. A list shorter than `total` was trimmed. Failed results
  (`ok: false`) do not include `total`, so read it only after checking `ok`.
- Any other result is delivered unchanged when it fits in the free heap, and dropped
  when it does not. A dropped result's callback is not called, the plugin stays active,
  and Red shows a warning attributed to the plugin with the size it needed and the
  space it had.

Before `0.20.0`, these results quarantined the plugin.

## Edit notification boundaries

`buffer:changed`, `cursor:moved`, and `viewport:changed` describe the latest
editor state. Dot-repeat, macros, counted edits, and visual-block replay may
coalesce these notifications within a bounded group of source-local actions.
Do not use their delivery count as an edit log; use the buffer revision and
read the current document instead. Mode transitions remain observable in order.
Explicit plugin commands, LSP requests, saves, and document switches flush
pending changes before they execute. A long replay publishes intermediate
states and can be interrupted with Ctrl-C without dropping other queued keys.

## Dynamic JSON boundary

Event listeners and request callbacks decode host payloads according to their declared
parameter types. Named records, arrays, tuples, and nested `Option<T>` values are
decoded recursively. Both JSON `null` and omitted optional fields become `None`; a
present value becomes `Some(value)`. Existing callbacks declared as `Json` retain their
dynamic behavior, and additional object fields are preserved for compatibility.

Tagged JSON objects also decode into nominal Husk enum variants. The host recognizes
`type`, `session_update`, `kind`, and `$case` discriminators and maps snake-case wire tags to
PascalCase variants. Declare an `Unknown(Json)` case to preserve forward-compatible
payloads when the host adds a new variant. Plugin process events share this host enum:

```husk
fn process_finished(event: ProcessEvent) {
    match event {
        ProcessEvent::Exit { process_id, code, plugin_name } => {
            if let Some(exit_code) = code {
                red::execute("Print", process_id + " exited with " + exit_code);
            }
        }
        ProcessEvent::Stdout { line, process_id, plugin_name } => {}
        ProcessEvent::Stderr { line, process_id, plugin_name } => {}
        ProcessEvent::Error { message, process_id, plugin_name } => {}
    }
}
```

When typed records cross back into host actions or plugin storage, `None` serializes to
JSON `null` and `Some(value)` serializes to the value itself, including inside arrays and
nested records. `Json` remains intentional for persisted user-defined state, arbitrary
configuration, genuinely open-ended process output, and plugin-defined payloads such as
`PickerItem.data`. Prefer nominal records and enums whenever the host owns the shape.

## Transactional reload and state

User plugin files are polled with a 250 ms debounce. A replacement VM is parsed,
typechecked, statically registered, activated, and migrated before it replaces
the live program. A bad save
leaves the previous callbacks and program active and records an `active_with_reload_error`
status. Host requests, editor actions, logs, and timers produced while staging are
published only after a successful swap. Starting or killing a process from reload-time
`activate`, `state_import`, or `deactivate` is rejected so a failed reload cannot leak
or terminate a subprocess; manage processes from an event or command callback instead.

State is intentionally explicit. A plugin that wants state carried across a successful
reload implements:

```husk
fn state_export() -> Json { /* return versioned state */ }
fn state_import(saved: Json) { /* validate or migrate saved state */ }
```

If either hook fails, the replacement is discarded. Successful replacement removes old
commands, event callbacks, pending requests, and VM state before the new registry becomes
authoritative. Plugins should clean up host-owned panels, timers, watchers, and processes
from `deactivate`.


### Keyboard-shortcut discovery

Shared `UiAction` records can supply `group` and `description` for contextual
keyboard help. Use `priority: "reference"` for a supported binding that belongs
in the complete reference but not in the compact action strip. Disabled actions
are omitted. The strip and its clickable `F1 shortcuts` affordance use the same
records, including the current mode and enabled state. `F1` opens help above the
active surface; closing help does not replace that surface or its draft.

## Agent model selection

Host API `0.14.0` adds `AgentReadDefaultModel(callback)`, which returns
`{ model_info, error }` for the current workspace without creating a thread.
It reads Codex's effective configuration, falling back to the catalog default
when no model is configured. This is a preview; thread settings remain authoritative.

`AgentListModels(callback)` and
`AgentSetModel(callback, session_id, selection)`. The catalog callback returns
`{ models, error }`; model entries use Codex's `model/list` shape. Selection is
`{ model: String, effort?: String }`. An empty session ID stores the choice for
the next conversation; an existing ID updates only that conversation's next-turn
settings. The callback reports `{ accepted, error }`. No global configuration is
written. `agent:model_changed` carries `{ session_id, model_info }`, where
`model_info` contains the effective `model`, optional `provider`, and optional
`effort`. Treat that event as authoritative, and ignore foreign session IDs.
`agent:model_rerouted` reports `{ session_id, model }` for the running turn only.

For name-oriented lists, `PickerOptions.item_layout: "label_first"` reserves the
longest filtered label, then aligns annotations and descriptions in shared columns.
Secondary fields disappear before labels are shortened; the default layout is unchanged.
A row with a shortened filename or directory label can set `data.search_path` to its
complete path so filtering and match highlights still include the parent directories.
`UpdatePickerSelection(handle, item_id)` selects a currently visible item without
resetting the query. This is useful after populating a loading picker in place.

`SetTextPanelHeaderDetail(id, detail?)` updates header metadata in place. Detail
is `{ text: String, secondary?: String, compact_text?: String, action?: String, shortcut?: String }`.
The header compacts its buttons before dropping secondary text. An optional
`compact_text` preserves essential state in the shortened label. Clicking the visible
detail emits the configured panel action; the shortcut works while the panel is focused and is included in contextual
help. Omitting detail clears it. Draft, focus, scroll, and panel layout survive.

### Actionable issues

In pending host API `0.21.0`, `Print` and `PrintWarning` display transient status.
They do not create Messages entries, regardless of severity. Use these for
command results, progress, successful copies and ordinary rejected commands.

`red::execute("PublishIssue", key, message, remedy)` publishes an unresolved
condition requiring user action. `key` is a nonempty stable string (at most 128
UTF-8 bytes), scoped by the host to the calling plugin. `message` and `remedy`
are nonempty strings of at most 1024 bytes each. The remedy must explain how to
address the condition. Repeated publication with the same active key updates
one entry. Reading an issue does not resolve it; users can explicitly dismiss it.

Call `red::execute("ResolveIssue", key)` when the condition clears or the user
intentionally abandons the work. Plugins cannot resolve another plugin's issue.
Use a conversation/document/operation identity in the key when several owners
can need attention concurrently. Resolve old issues when their owner is retired.
For example:

```husk
red::execute("PublishIssue", "account", "Sign-in expired", "Run :AccountSignIn to sign in again");
// After successful sign-in:
red::execute("ResolveIssue", "account");
```

Shell and update output is available through `:jobs`, separately from Messages.
