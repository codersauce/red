# Porting a Red plugin from Husk to Lua

The first Lua-capable train uses host API 0.23.0. Bundled plugins have Lua
entries. Existing custom Husk files and packages can keep running during the
compatibility window. The editor resolves a stock `name.hk` reference to the
migrated default. An ejected `name.hk` in a higher layer takes precedence over
the bundled Lua entry. An explicit custom path selects that file. Inspect
`red --runtime-files` and `:plugin-status` before changing a user override.

1. **Capture the old behavior.** Record command names, scope, aliases,
   keymaps, activation events, resources and storage keys. Save representative
   responses and a copy of any persisted state. The [pre-migration sources](https://github.com/codersauce/red/tree/8a53255d6c601417cf1254b0b85e354e189d1085/plugins)
   provide references for the bundled ports.
2. **Keep the package ID.** Replace `husk_manifest` with `entry = "init.lua"`
   and set `red_api = "^0.23.0"` in `red-plugin.toml`. Import local source
   with `require("module")`. Declare commands next to handlers.
3. **Look up each operation.** `red plugin api describe GetEditorInfo`
   prints its Lua equivalent. For a request with an existing callback, move
   the callback to the last argument. For sequential work, use the return
   value and handle `nil, err`. A simple picker returns nil on Escape.
4. **Review data assumptions.** Lua tables have reference identity. Copy a
   record before changing a retained snapshot. A missing field is nil and
   explicit JSON null is `red.json.null`. Zero and empty strings are truthy.
   Array indexing starts at one. Use explicit units for editor positions.
5. **Exercise both versions.** Compare results in separate workspaces.
   Include cancellation, delayed responses, resource cleanup and an old saved
   session. Reload a broken module and verify the last working command.
   Restore the old build against a copy of the resulting storage.
6. **Switch one entry.** Run `red plugin check`, `red plugin test` and a
   `red plugin try` fixture. Change the configured path after verifying
   behavior. Keep the original source and package revision for rollback.
   `red plugin skill show port` gives agents the same workflow.

| Husk | Lua |
| --- | --- |
| `#[red::command(...)]` | `red.command { name = "Hello", run = function(ctx) ... end }` |
| `#[red::on("file:saved")]` | `red.on("file:saved", function(ctx, event) ... end)` |
| `#[red::config("cwd")]` | `red.configure("cwd", function(ctx, response) ... end)` |
| `red::execute("Print", text)` | `ctx.ui.message(text)` |
| `red::request("GetEditorInfo", done)` | `local info, err = ctx.editor.info()` or `ctx.editor.info(done)` |
| `red::state_patch(...)` | Assign to a local record or `red.state.field`. |
| `#[red::lifecycle("before_exit")]` | `red.lifecycle("before_exit", function(ctx, snapshot) ... end)` |
| `SetStorage` and `GetStorage` | `ctx.storage.set(key, value)` and `ctx.storage.get(key)` |

Removing the embedded Husk loader requires a separate compatibility decision
after a stable release with Lua defaults and an announcement to external
authors. Keep old helper bridges available to ejected Git and Neo-tree
plugins during this window. The standalone Husk language and JSON-RPC packages
have independent release contracts. [Plugin guide](PLUGIN_SYSTEM.md) · [Version policy](PLUGIN_API.md)
