# Red examples

[`rust-glancer.toml`](rust-glancer.toml) configures Rust Glancer as the Rust
language server. See the [setup guide](../docs/RUST_GLANCER.md) for installation
and switching back to rust-analyzer.

## Plugins

The [minimal command](example-plugin/index.lua) registers a picker-visible
command and an editor-ready handler. The [external panel](external-hello-plugin/)
is a lazy, installable Lua package. Run `red plugin example` for executable
templates, or start with the [author guide](../docs/PLUGIN_SYSTEM.md).

[`rpc-hello-plugin`](rpc-hello-plugin/) and
[`rpc-hello-node-plugin`](rpc-hello-node-plugin/) demonstrate the baseline
JSON-RPC host methods in Python and Node.js while targeting host API `0.19.0`.
[`rpc-json-workbench`](rpc-json-workbench/) is a useful Python and `jq` plugin
that exercises the `0.19.0` editable-document, live-watch, selection-context,
background-mutation, panel-action, and clipboard surfaces while previewing,
exploring, applying, copying, and undoing transformations.

The `.js`, `.ts`, and JavaScript test files in this directory are historical examples
for the removed Deno plugin runtime. They are retained for migration reference, are
not loaded by Red, and should not be used as templates for new plugins.
