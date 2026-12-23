# Writing Lua plugins for Red

Red ships Lua 5.5 and a version-matched SDK. A plugin can be one Lua file.
For a shareable package, start with a working command and a test that opens a
disposable editor. The same command runs from the palette, colon mode or a key binding.

## Build a picker

```fish
red plugin new jump-buffer --template picker
red plugin check ./jump-buffer
red plugin test ./jump-buffer
red plugin try ./jump-buffer JumpBuffer --fixture ./jump-buffer/tests/two-buffers.json --json
```

The fixture opens two buffers, types a filter and presses Enter. Inspect
`data.active`, `data.text`, `data.calls` and `data.screen` in the result.
The tests also exercise Escape. Try changing the label or title in `init.lua`
and rerun the fixture. When ready, link your working directory with
`red plugin install --path ./jump-buffer`, open Red and run `:JumpBuffer`.

```lua
local red = require("red")

red.command {
  name = "JumpBuffer",
  title = "Jump to an open buffer",
  run = function(ctx)
    local buffers, err = ctx.buffers.list()
    if buffers == nil then return nil, err end

    local chosen, pick_err = ctx.ui.pick(buffers, { title = "Buffers", label = "name" })
    if chosen == nil then return nil, pick_err end
    ctx.buffers.open(chosen.id)
  end,
}
```

Red runs the handler as a coroutine. Each request suspends this function while
Red continues handling input. A picker returns the original item by identity.
Escape returns nil. A failed request returns `nil, err` with a code and
message. Return that pair to surface an expected failure to the user. An
unhandled Lua error identifies the failing plugin and source location.

## Find an API or an example

```fish
red plugin api search 'pick buffer'
red plugin api describe ui.pick --example
red plugin api events cursor
red plugin api describe cursor:moved
red plugin api describe DocumentApply --json
red plugin example
red plugin example model --test
red plugin example @buffer_picker
red plugin example @git/commit
```

The catalogue accepts a Lua name or an existing Husk action name. Add
`--json` to check, test, try and API commands for a versioned envelope.
`data` holds the result. Failures have `ok = false`, a diagnostic and a
nonzero exit code. `check` reports declared commands, source lines, events,
lifecycle hooks and tests. It loads declarations and checks direct
`red.method` and `ctx.method` calls. Dynamic paths and effects need a test.

| Template | What it exercises |
| --- | --- |
| `command` | Named, typed arguments and a structured result |
| `picker` | A request followed by an interactive selection |
| `edit` | Snapshot, revision-checked Unicode edit and attributed undo |
| `debounce` | Several cursor events with a controlled clock |
| `process` | An allowlisted process and a stream of events |
| `model` | Review or discard a suggestion and ignore an older model reply |
| `agent` | A read-only command with a declared result type |

Scaffolds include LuaLS settings and an ignored `.red-sdk` library. Run
`red plugin sdk export .` to refresh it after upgrading. `sdk path` prints
the library path for an editor configured separately, and `sdk print` writes
the declarations to stdout. Red adds the installed library to LuaLS settings
for `red-plugin.toml` workspaces. The Lua interpreter is built into Red.
The separately installed `lua-language-server` provides completion, hover
and additional type diagnostics.

## Declare behavior

- Use `local red = require("red")` at load time. Import private modules
  eagerly, using `require("group.name")` for `group/name.lua`. A package
  resolves modules under its manifest root. A loose `name.lua` owns the
  adjacent `name/` directory. Return a value from each helper module.
- Declare `red.command { name, title, run }` with optional description,
  category, aliases, visibility and scope. Names are case-sensitive. Aliases
  are palette search terms. `scope = "global"` lets a normal-mode binding run
  while a plugin panel has focus. Built-in colon commands keep precedence.
- Declare `args = { count = "integer", query = "string?" }` to receive
  `run(ctx, args)`. Use `:Name count=5` or pass a typed object with
  `red plugin try . Name --args '{"count":5}'`. Supported types are string,
  boolean, integer, number, array and object. A trailing `?` means optional.
  `arguments = true` gives ports the existing positional and raw arguments.
- Subscribe with `red.on("file:saved", function(ctx, event) ... end)`.
  Cursor, viewport and buffer notifications describe current state and can
  coalesce during replay. Mode transitions retain their order.
- Use `ctx.ui.pick` for one selection. `ctx.ui.picker` gives you a handle
  with `:items`, `:status`, `:busy`, `:select` and `:close` for live updates.
  `ctx.ui.panel` owns a text view. `ctx.process.stream` and
  `ctx.workspace.watch_directory` register event handlers alongside their
  resources. A trailing callback on a request receives `(payload, request_id)`
  and the original call returns the ID immediately.
- Use `ctx.time.debounce(key, ms, fn)` for event bursts and
  `ctx.tasks.latest(key, fn)` to discard a superseded coroutine's reply.
  For edits, also validate the document identity and revision. Lua arrays
  start at one. Editor document edits use zero-based Unicode scalar positions,
  LSP uses UTF-16 and explicit file locations can use UTF-8 bytes.
- Use Lua locals or `red.state` for transient state. Read configuration via
  `ctx.config.get(key)` and store durable data with `ctx.storage.get(key)` and
  `ctx.storage.set(key, value)`. An empty table represents an object.
  `red.array()` creates an empty list, and `red.json.null` represents explicit
  null. Use `red.util.present` when accepting optional JSON fields.

## Test against a disposable editor

`red plugin test PATH` discovers `red.test` declarations in the entrypoint
and in Lua files directly under `tests/`. Test files can require package
modules. Each call to `t:run` creates a new headless editor with the target
plugin, in-memory preferences, and the provided buffers.

```lua
local red = require("red")
red.test("cancel preserves focus", function(t)
    local result = t:run {
        command = "JumpBuffer",
        buffers = { { name = "a.lua" }, { name = "b.lua" } },
        steps = { { key = "Escape" } },
    }
    assert(result.active == "a.lua")
    assert(result.finished and not result.dialog)
end)
```

A step can invoke a command, send an event and payload, type a dialog key,
advance the clock with `advance_ms`, or reload the plugin. List request names
under `defer` and use `{ reply = "lsp.references", index = 2, value = ... }`
to resolve the second outstanding request before the first. List simulated
commands under `processes` and deliver events with `{ process = "git",
value = { type = "exit", code = 0 } }`. The runner reports effects,
pending requests, timers, returned data, active text, revision and rendered
rows. Use `red plugin example NAME --test` for complete scenarios.

Check, test and try execute in a child of the current Red binary with a
15-second parent deadline and a scratch working directory. Fixtures use
controlled process, model and timer services. Run live service and rendering
checks in a disposable real workspace when a behavior depends on actual Git,
an LSP server or model output.

## Skills and agent access

```fish
red plugin skill show author
red plugin skill show port
red plugin skill show use
red plugin skill setup
red plugin skill status
red plugin skill remove
```

Setup writes launcher skills under `~/.agents/skills`, and also under Claude
Code's `skills` directory when Claude Code is set up (`$CLAUDE_CONFIG_DIR`
or `~/.claude`). Pass `--dir PATH` to write to one directory instead. The installed binary supplies the guide each
time the skill runs. Setup and removal recognize a user-edited launcher as
custom. The built-in agent can use `plugin_help` for guides and signatures,
and `plugin_check` for tests against workspace source including open buffer
revisions. These tools also work when the agent has no shell.

To grant a plugin command to the built-in agent, declare `agent = true`
and a `result` type, then enable exactly that owner and command in your
configuration. For a package created with `red plugin new count-buffers
--template agent`, use the following after installation.

```toml
[agent]
plugin_commands = ["count-buffers/CountBuffers"]
```

`plugin_command` lists granted commands in active plugins. Each invocation
runs a fresh copy of the last successfully loaded source and its modules in
a supervised worker. It receives a filtered `ctx.snapshot.info()` and can use
pure helpers. The host verifies named arguments and result type. It rejects
editor mutations, processes, prompts and requests for extra services. The
result identifies the loaded generation. Reload invalidates an outstanding
result. An ordinary user invocation still runs with its normal editor context.

## Lifecycle and trust

`red.lifecycle("activate", fn)` runs after declarations have been registered.
A lifecycle hook can start a request with a callback. Operations that wait for
a reply belong in commands or events. `before_exit` receives `(ctx, snapshot)`.
The host stages a new VM on changes to the entry, manifest or a required
module. Use a pure `state_export` and a validating `state_import` for state
that should survive a swap. Export data, including a version where relevant.
Changes to Lua locals from an export hook are visible in the old instance, so
keep export observational. Failed preparation, activation or import leaves
the last working generation active. Successful replacement invalidates
continuations and releases owned resources. `:plugin-status` shows failures.

Installed plugins run in the editor process with a 64 MiB Lua heap per VM
and an instruction limit for each turn, which includes the work done by
`string.find`, `match`, `gmatch` and `gsub`. Red provides tables, strings, math,
UTF-8 and selected base functions. Use Red APIs for files and processes.
Native modules, unrestricted I/O, debug and bytecode loaders are excluded.
VM instructions and native host work have different costs. Install code from
sources you trust. The external process protocol has its own lifecycle and
permission model. [External packages](EXTERNAL_PLUGINS.md) · [JSON-RPC protocol](RPC_PLUGIN_PROTOCOL.md)

## Bundled plugins and compatibility

All 13 defaults run on Lua. The editor owns rendering and transactions.
The Git and Neo-tree pure helpers live in their plugin-local modules. The agent
plugin handles presentation while Rust owns the Codex thread and its edits.
Use `red --self-check` to activate the embedded corpus, `red --runtime-files`
to inspect overrides, and `red --eject plugins/git.lua` to copy a plugin
and its modules for customization. `red plugin test @git` and
`red plugin test @neotree` run the embedded helper tests outside the checkout.

For an existing plugin, follow the [Husk migration guide](HUSK_TO_LUA.md).
The [host API](PLUGIN_API.md) documents versioned editor behavior and the
[canonical schema](../src/plugin/host_api.json) maps host calls to Lua names.
[Language packages](LANGUAGES.md) can contribute language definitions independently.
