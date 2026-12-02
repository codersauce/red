---
name: red-plugin-author
description: Build, test or debug a Lua plugin for the Red text editor, including commands, pickers, decorations, document edits and model suggestions.
---

Use the Red binary that will load the plugin. In a Red source checkout, use the build from that checkout. In Red's agent pane, use the plugin help and fixture tools when available. A shell-capable agent can use the commands below.

- Start from the requested editor behavior. Search with `red plugin api search 'pick buffer' --json`, then inspect one signature with `red plugin api describe ui.pick --example`. The response describes the phase, suspension, callback form and grants. Use `red plugin example picker` for a complete recipe and `red plugin example @buffer_picker` for a production example.
- For a new package, run `red plugin new jump-buffer --template picker`. Other recipes cover commands, edits with undo, debounced events, model suggestions and read-only agent commands. For an existing package, first run `red plugin check PATH --json` to see declarations and their source lines.
- Declare commands and event listeners while the file loads. Perform host effects inside their handlers. For a simple selection, call `ctx.ui.pick(items, { title = "Choose", label = "name" })` and handle a nil result. For changing queries and previews, inspect `ui.open_picker`. Read a document revision before editing it. Wrap replaceable work in `ctx.tasks.latest(key, fn)` and retain document identity when a reply can outlive a buffer switch.
- Write a `red.test` under `tests/`. Use `t:run` to assert active file, text, revision, returned result, dialog or rendered screen. Use `defer` and indexed `reply` steps to deliver stale results, `advance_ms` for timers and Escape for cancellation. `red plugin example model --test` shows two replies arriving out of order.
- Run `red plugin check PATH --json` and `red plugin test PATH`. For a picker, run `red plugin try ./jump-buffer JumpBuffer --fixture ./jump-buffer/tests/two-buffers.json --json`. Trace each failure from the source location to the last observed effect. If the live editor rejects a save, inspect `:plugin-status` and correct the reported file. The previous generation can still be active.
- Hand back the command to invoke and the observed result. Installing affects the user's plugin set. Once requested, use `red plugin install --path PATH` for a linked development install. Refresh a scaffold's editor types with `red plugin sdk export PATH` after upgrading Red.
