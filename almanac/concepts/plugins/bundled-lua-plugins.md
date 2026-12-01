---
title: "Bundled Lua Plugins"
summary: "Red ships Lua source and private modules for each bundled plugin."
topics: [concepts, plugins, lua, runtime-assets]
sources:
  - id: plugins-dir
    type: file
    path: plugins/
  - id: git-plugin
    type: file
    path: plugins/git.lua
  - id: neotree-plugin
    type: file
    path: plugins/neotree.lua
  - id: git-core
    type: file
    path: plugins/git/
  - id: neotree-core
    type: file
    path: plugins/neotree/
  - id: default-config
    type: file
    path: default_config.toml
  - id: assets
    type: file
    path: src/assets.rs
  - id: runtime
    type: file
    path: src/plugin/runtime.rs
  - id: tree-model
    type: file
    path: src/plugin/tree.rs
  - id: git-workspace
    type: file
    path: almanac/architecture/plugins/git-workspace.md
---

Red embeds 13 Lua entrypoints in its binary and selects them by stable plugin ID in the default configuration [@plugins-dir] [@default-config]. Run `red --runtime-files` to inspect the selected layer. User overrides take precedence over development assets and bundled files, including legacy ejected Husk versions [@assets].

## Where the behavior lives

A plugin owns its commands and tasks. Rust owns editor documents, the application of requested effects, permission checks and resource lifetimes [@runtime]. The Git workspace organizes its handlers by workflow and keeps status parsing, patch processing and argument construction in private Lua modules [@git-plugin] [@git-core] [@git-workspace]. Neo-tree uses its path module for navigation and the native tree renderer for the visible rows [@neotree-plugin] [@neotree-core] [@tree-model].

## Inspecting a bundle

Run `red plugin check @git` for declarations, `red plugin example @git/commit` for one module and `red plugin test @git` for its bundled cases. `red --self-check` exercises the full corpus. Ejecting a Lua entry copies its modules and tests alongside it [@assets].
