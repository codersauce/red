---
title: "Write A Husk Plugin"
summary: "This guide shows how to add or update a Red Husk plugin with metadata, host API calls, resources, permissions, and validation."
topics: [guides, plugins, husk, host-api]
sources:
  - id: example-source
    type: file
    path: docs/PLUGIN_API.md
  - id: external-example
    type: file
    path: examples/external-hello-plugin/red-plugin.toml
  - id: package-code
    type: file
    path: src/plugin/package.rs
  - id: system-doc
    type: file
    path: docs/PLUGIN_SYSTEM.md
  - id: external-doc
    type: file
    path: docs/EXTERNAL_PLUGINS.md
  - id: api-doc
    type: file
    path: docs/PLUGIN_API.md
  - id: schema
    type: file
    path: src/plugin/host_api.json
  - id: registry
    type: file
    path: src/plugin/registry.rs
---

This guide describes the legacy Husk authoring model. For new plugins, use the Lua SDK described in `docs/PLUGIN_SYSTEM.md`. The example packages ship Lua code as of host API 0.23.0. Historical examples in this guide refer to the corpus at `8a53255d`.

Use this guide when adding or revising a Red plugin written in Husk. A complete plugin has Husk source that declares commands or events, optional `red-plugin.toml` package metadata that declares compatibility, host calls that match the current Red API, and any process permissions needed by its runtime behavior [@system-doc] [@external-doc] [@schema]. By the end, the plugin should load through Red's plugin lifecycle, expose only the resources it needs, and pass the same validation commands used for bundled plugin work.

## Start From A Minimal Source File

Create or update the plugin's `.hk` entry file first. The example plugin declares `ExampleCommand` with `#[red::command]`, subscribes to `editor:ready` with `#[red::on]`, and implements handlers that call `red::execute("Print", ...)` and `red::log(...)` [@example-source]. That shape matches the current plugin-system guide, which prefers declaration-local attributes for fixed commands, events, state, configuration, and lifecycle behavior while keeping imperative registration and conventionally named lifecycle functions compatible [@system-doc].

Keep the first version small enough to prove the lifecycle. Register one command, one event subscription, or one request callback, then expand. Direct `:Name` invocation requires the exact, case-sensitive registered command name, and built-in commands take precedence over plugin commands with the same name [@system-doc].

## Add Metadata And API Compatibility

Add a `red-plugin.toml` at the package root when the plugin should be installed, updated, managed, or distributed as an external package. The package manifest has `schema_version`, a `[plugin]` table with `id`, `name`, `version`, `red_api`, and either `husk_manifest` or `entry`, plus optional activation, keymaps, companion, language, and migration sections [@package-code] [@external-doc]. The external hello fixture points `husk_manifest` at `Husk.toml`, declares `HelloPanel` as an activation command, and contributes a normal-mode keymap [@external-example].

Red loads `red-plugin.toml` with `PluginPackageManifest::load`, rejects unknown fields, unsupported schema versions, missing entrypoint or language declarations, unsafe package paths, and unsupported host API ranges, then adapts the package into the legacy metadata view used by the registry [@package-code] [@registry]. Adjacent `package.json` metadata remains a fallback for older filesystem plugins, but new installable packages should use `red-plugin.toml` so package lifecycle, language definitions, companion artifacts, and migration declarations share one schema [@registry] [@package-code].

For this codebase, target the current host API unless there is a clear compatibility reason not to. `src/plugin/host_api.json` declares the current schema version, and the registry keeps the supported compatibility targets for existing packages [@schema] [@registry]. New metadata should use the current version range from [Plugin host API](../../reference/plugins/host-api) unless it intentionally needs to stay compatible with an older Red host API; choose an older supported minor only when the plugin avoids newer calls listed in that reference. Use [Red host API](../../architecture/plugins/red-host-api) for how validation and dispatch work.

Language-only packages can omit Husk code, but they still use the same package manifest. If a language package contributes indentation queries under `languages.<id>.grammar.indents`, the package validator requires `red_api = "^0.12.0"` or later [@package-code]. If an installed pack fails with an `unknown field` error for a manifest key that current source accepts, first verify the binary under test in [Build, Test, And Validate](../development/build-test-and-validate) before changing the package.

## Choose Host Calls Deliberately

Use `red::execute` for fire-and-forget host actions and `red::request` for actions that return a value through a callback [@system-doc]. The compatibility guide is the author-facing behavior reference, but the machine-readable schema is the exact list of action names, request names, signatures, and introduction versions [@schema] [@api-doc].

Prefer callback-scoped dialogs for new picker and composer work. `OpenPicker`, `OpenComposer`, `OpenInput`, and `OpenConfirm` store callback handles with the owning plugin and avoid global synthetic event names [@api-doc]. Use panels, text panels, workspaces, overlays, window bars, decorations, and gutter signs when the plugin needs persistent UI resources; those surfaces are editor-owned resources keyed by IDs or namespaces, as described in [Plugin resource ownership](../../architecture/plugins/resource-ownership).

## Add Process Or Filesystem Access Only When Needed

If the plugin launches external commands, add a narrow process allowlist under `[plugin_permissions.<plugin>]` in configuration. Process permissions match the requested command exactly, and Red does not invoke a shell [@api-doc]. Plugin subprocess output, stdin, and pending process events are bounded, and only allowlisted environment overrides are accepted [@api-doc].

Use `FileOperation` for project-tree mutation instead of inventing ad hoc file access. It supports structured create, rename, move, copy, delete, trash, restore, undo trash, and stat operations inside the active workspace [@api-doc]. Mutation paths must be workspace-relative, and the host rejects absolute paths, parent traversal, workspace-root mutation, symlink escapes, self or descendant copies, and implicit overwrites [@api-doc]. The runtime boundary is detailed in [Plugin process and filesystem boundaries](../../architecture/plugins/process-and-filesystem-boundaries).

## Preserve Reload Safety

Design reload behavior before adding long-lived state. Red reloads filesystem plugins transactionally: a replacement VM is parsed, typechecked, activated, and migrated before it replaces the live program, and a bad save leaves the previous program active with an `active_with_reload_error` status [@api-doc]. If a plugin needs state to survive a successful reload, implement `state_export()` and `state_import(saved: Json)` and validate or migrate the saved payload there [@api-doc].

Do not spawn or kill processes from reload-time `activate`, `state_import`, or `deactivate`. Red rejects process starts and kills during staged reload so a failed replacement cannot leak or terminate a subprocess [@api-doc]. Use a command callback, event callback, or request callback after activation for process management.

## Validate The Plugin

Run the validation commands that match the plugin's location and risk. The plugin system guide lists the broad project checks:

```shell
cargo test --workspace
cargo run -- plugin test @git
cargo run -- plugin test @neotree
cargo clippy --all-targets --all-features -- -D warnings
cargo run -- --self-check
cargo run -- --runtime-files
```

`red --self-check` reports bundled plugin status, and `red --runtime-files` should list `.hk` plugins only [@system-doc]. For a new user plugin, also open Red with the plugin configured, run the registered command, exercise any event or UI surface, and check that incompatible metadata or source errors quarantine only that plugin as described in [Plugin lifecycle and reload](../../architecture/plugins/lifecycle-and-reload).
