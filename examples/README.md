# Red examples

[`rust-glancer.toml`](rust-glancer.toml) configures Rust Glancer as the Rust
language server. See the [setup guide](../docs/RUST_GLANCER.md) for installation
and switching back to rust-analyzer.

## Plugins

The [minimal command](example-plugin/index.lua) registers a picker-visible
command and an editor-ready handler. The [external panel](external-hello-plugin/)
is a lazy, installable Lua package. Run `red plugin example` for executable
templates, or start with the [author guide](../docs/PLUGIN_SYSTEM.md).

The [Husk buffer picker](husk-plugin/buffers.hk) shows how an external Husk
plugin opts in to native semantics and registers a selection callback.
[Installation and profile settings](../docs/EXTERNAL_PLUGINS.md#husk-language-profile)

For a JavaScript plugin, start with the [Node.js JSON-RPC example](rpc-hello-node-plugin/).
Red launches it as a separate process, so `node` must be on your `PATH`.
The [Python example](rpc-hello-plugin/) demonstrates the same host methods.
Both target host API `0.19.0`.
[`rpc-json-workbench`](rpc-json-workbench/) is a useful Python and `jq` plugin
that exercises the `0.19.0` editable-document, live-watch, selection-context,
background-mutation, panel-action, and clipboard surfaces while previewing,
exploring, applying, copying, and undoing transformations.

If you are porting a Deno plugin, the last revision before the switch to Husk
contains the Deno runtime, JavaScript and TypeScript examples, test harness,
and `types/red.d.ts` together. [Deno source at `cbe586ac`](https://github.com/codersauce/red/tree/cbe586aca3d816381c5f198297d7c65c32d3b9b3)
