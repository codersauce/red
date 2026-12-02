---
name: red-plugin-port
description: Migrate an existing Red editor plugin from Husk to Lua while preserving commands, editor effects, storage and reload behavior.
---

Start with the source and manifest. Record command names, aliases, scope, arguments, default keymaps, lifecycle hooks, subscriptions, request callbacks, grants and storage keys. Dynamic process and watch events may be assembled in the handler. Exercise the existing plugin against one representative input before translating it.

- Look up each host action by its original name, for example `red plugin api describe DocumentApply --json`. A request can suspend the current Lua handler. For a multi-stage port, its callback form takes the function last and returns the request ID. Keep correlation checks until an out-of-order fixture proves the new behavior.
- Give the package a Lua `entry` in `red-plugin.toml` and a host API range supporting Lua. Retain the package ID and stored keys. Put pure modules under the package root, import them while loading, and move their tests to `tests/`. A loose `name.lua` resolves helpers under `name/`.
- Lua arrays start at one. Editor positions retain the host's units. Document edits use zero-based Unicode scalars, LSP positions use UTF-16, and byte positions need explicit conversion. Lua tables share identity across assignments. Copy a record before modifying a stored snapshot. Use `red.array()` for an empty JSON list and `red.json.null` for explicit null.
- Reuse Red's host-owned UI and transactional edits. Translate each static event to `red.on(name, function(ctx, event) ... end)`. Verify registration of every alias and every event when the Husk function had several attributes. Put durable state in `ctx.storage`. Export only data through the reload hooks.
- Compare old and new commands in disposable editors. Run `red plugin check PATH --json`, `red plugin test PATH` and a `red plugin try` fixture. Include an old storage value, a cancelled picker, a late reply and a failed reload wherever relevant. Compare ordered host effects and the final focus, text or screen. For Git, inspect actual index and patch bytes. For an agent, distinguish a scripted stream from a live turn.
- Switch the default when the behavioral checks pass. Verify `red --runtime-files` and `red --self-check` from the installed binary. Check an old ejected override and rehearse rollback on copied data. Report any differences with their reproduction commands.
