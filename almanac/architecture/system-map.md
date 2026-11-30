---
title: System map
summary: "Where to change Red, who owns live and persisted state, and which contracts cross repository boundaries."
topics: [architecture, development, validation]
sources:
  - id: workspace
    type: file
    path: Cargo.toml
  - id: root
    type: file
    path: src/lib.rs
  - id: composition
    type: file
    path: src/main.rs
  - id: owner
    type: file
    path: src/editor.rs
  - id: ci
    type: file
    path: .github/workflows/ci.yml
---

# System map

Start with the row that owns the state you need to change. The [architecture index](README.md) links to the detailed event sequences. The [decision log](../../docs/adr/0010-subsystem-dependencies.md) explains how to interpret the dependency graph.

```mermaid
flowchart TD
  main["red CLI"] --> editor["Editor task"]
  main --> detach["Session owner and attach client"]
  detach --> editor
  main --> hcli["Husk CLI"]
  hcli --> hlsp["Husk language server"]
  editor --> text["Buffers, undo, windows and Vimlet"]
  editor --> surface["Layout, highlighting and terminal output"]
  editor --> services["LSP, Copilot and Codex"]
  editor --> extensions["Plugin registry and host"]
  editor --> search["Workspace search"]
  editor --> stores["Preferences and sessions"]
  extensions --> lua["Lua plugin runtime and bundled modules"]
  main --> author["Supervised Lua author tools"]
  author --> editor
  extensions --> engine["Husk compilation and execution"]
  hcli --> engine
  engine --> frontend["Husk source, package and type analysis"]
  engine --> wasm["Component adapters"]
  hlsp --> frontend
  hlsp --> wasm
```

Arrows above show who composes or calls a subsystem. A subprocess sends replies through a channel. The editor validates their context before applying effects to live documents. A configured service, a loaded instance, a pending request and a persisted record have different lifetimes.

## State and change ownership

| Change | Owner and representation | Boundary to exercise |
| --- | --- | --- |
| Startup and shutdown | `main` selects CLI mode, loads layered configuration and runtime assets, builds the editor and restores the terminal. `cli` and `cli_style` own argument and output conventions. | [Lifecycle](startup/runtime-lifecycle.md), first-launch, config override and self-check binaries |
| Keys and commands | `keyboard` and patched Crossterm decode input. Config resolves mappings. The command catalog feeds completion, discovery and shortcuts. Editor dispatch applies an action in the active mode. | [Commands](commands/command-discovery.md), terminal protocol fixtures and event-based movement/editing tests |
| Document edits | A `Buffer` owns Ropey text, identity, revision, saved baseline and branching undo. Vimlet owns modal semantics. File and embedded hosts map commands to recorded replacements. Each window owns its cursor and viewport. The editor routes input to the focused view. | [Mutation](editor/text-mutation-boundary.md), [coordinates](../concepts/editor/coordinate-systems.md), undo, editing, textarea and split tests |
| Syntax and exploration | Language definitions and trusted grammars select tree-sitter queries. The highlighter caches source, trees and captures and publishes validated incremental changes together. Husk highlighting uses the Husk lexer. Indent, matchit, text objects and explore consume different query results. The project-index worker resolves the initiating buffer’s repository and returns progress and the completed index. | [Syntax](editor/syntax-services.md), query and grammar fixtures, structural motions and indexed exploration |
| Frame and theme | The editor computes display rows, overlays and diffs. UI primitives own clipping and interaction state. Theme import maps VS Code styles to terminal roles. Appearance detection and the theme browser choose roles. | [Rendering](editor/rendering-pipeline.md), [UI](../../docs/UI_ARCHITECTURE.md), partial/full frame, resize and theme tests |
| Prompts and guidance | Prompt buffers and text areas own draft, history and local edit state. Notification inbox, tutorial, learn, onboarding, splash and release notices have separate lifecycles. | [Learning](editor/learning-and-tutorial.md), notifications, picker, search history and modal textarea tests |
| Configuration and assets | Embedded defaults plus user TOML and ordered CLI overrides feed a validated config. Package manifests contribute language and plugin defaults. User, runtime and bundled assets have defined precedence. | [Recovery policy](configuration/layered-config-recovery.md), [assets](runtime/runtime-assets.md), check-config and plugin fixtures |
| Tools and documents | LSP manager owns process routing, outstanding requests and document versions. Buffer manager owns open buffers. LSP coordinator tracks their URIs, revisions and pending changes. Completion, diagnostics, workspace edits, formatting and Copilot preserve separate response lifetimes. | [LSP](lsp/README.md), lazy startup, save, cancellation, stale response and UTF-16 tests |
| Agent conversations | Codex bridge owns the child and correlates requests, threads and turns. Editor owns tool decisions, buffer mutations, inline jobs, annotations and outcomes. Conversation files have their own claims and compatibility checks. | [Agent](agent/README.md), app-server fixture, agent-check, inline history and annotation tests |
| Plugin effects | Registry owns activation order, status, quarantine and RPC connections. The Lua and Husk instances own their callbacks and stage effects through one host. Manifest and module probes feed the registry’s reload decision. Standalone RPC plugins and native companions have separate process lifecycles. Editor applies typed requests and commits UI changes. Catalog/package validation, filesystem and process grants precede side effects. | [Plugins](plugins/README.md), schema and reload tests, external package and RPC fixtures |
| Git and file search | The bundled Git and NeoTree Lua plugins supply workspace UI and the helper operations used by older Husk plugins. Editor and watcher reconcile changes with live buffers. Content search owns requests and cancellation. `red-workspace-search` scans and indexes. The project-search plugin owns its filters and history. Picker owns previews and selection. | [Git](plugins/git-workspace.md), buffer/watch tests, FFF parity oracle and picker tests |
| Persistence | Preferences hold best-effort history, settings and plugin data. Session store validates crash snapshots and retains a predecessor. Workspace sessions claim a canonical working directory and reopen files from disk. Diagnostics caches can be discarded. | [Preferences](preferences/preferences-store.md), [recovery](sessions/crash-recovery-snapshots.md), schema migration, lock, alias, divergence and scratchpad tests |
| Live detach and clipboard | Unix owner keeps the production editor running. Replaceable client holds terminal and clipboard capabilities. Protocol transmits bounded input, deltas and clipboard effects. | [Detach](sessions/detachable-editor-core.md), reconnect, process lifetime and paste tests |
| Diagnostics and delivery | Logger and optional performance instrumentation observe runtime work. Self-check exercises embedded assets. Update verifies release artifacts. Installers and package recipes consume the release layout. | [Validation](../reference/validation/ci-and-validation.md), [release](../guides/releases/release-red.md), installer and campaign checks |

## Workspace and shipped assets

Run `cargo test --locked --test architecture -- --nocapture --test-threads=1` to print both adjacency lists. Each line names a subsystem and its direct dependencies. The package graph covers local workspace members, and the library graph folds every declared production module under its top-level owner. [Graph definitions](../../tests/architecture.rs)

| Contract | Change here | Consumers |
| --- | --- | --- |
| Semantic operation and key binding | `src/action.rs` and `src/action/keys.rs` | Config, command discovery, plugin host and UI produce intents. Editor executes them. |
| Document mutation | `src/buffer/history.rs` and `src/undo.rs` | File and embedded editors consume recorded edits. History owns branch traversal. |
| Surface construction | `src/ui/view.rs` and `src/editor/surfaces.rs` | The editor projects read-only geometry, theme and picker inputs. UI owns terminal-cell storage and Markdown layout. |
| Plugin authoring | `src/plugin/author/`, `src/editor/plugin_fixture.rs`, `src/assets/lua_catalog.rs` | The CLI supplies the editor driver to the supervised worker. The Lua SDK and Husk validator read the same host API schema. |
| Plugin effects | `src/plugin_contract.rs` and `src/plugin/host.rs` | Wire values cross hosts. The runtime enqueues requests, and the editor applies them. |
| Language configuration | `src/language.rs`, `src/grammar.rs`, `src/lsp/config.rs` | Assembly consumes validated active packages. Grammar approval and server selection have their own owners. |
| Files and claims | `src/workspace_access.rs`, `src/private_storage.rs`, `src/file_io.rs`, `src/utils.rs` | Services enforce grants, stores own their schemas, and buffer loading resolves aliases. |
| Live detach | `src/session_ipc.rs` and `src/session_ipc/endpoint.rs` | The headless server, client and editor share typed frames. The updater checks endpoint liveness. |
| Package publication | `crates/husk-package/src/publication.rs`, `src/plugin/package.rs` | Red fetches packages before acquiring the publication claim. Husk install and new hold the claim while staging and validating. Both use the same rollback journal. |
| Grammar trust and downloads | `src/grammar.rs`, `src/download.rs` | Downloads enforce both declared and actual sizes. Approval binds canonical grammar path and digest, then stages verified bytes for loading. |
| Source coordinates and declarations | `crates/husk-ast/src/source.rs`, `crates/husk-ast/src/source/uri.rs` and `crates/husk-package/src/declarations.rs` | Source tools share UTF-16 and URI conventions. A package selects active files and derives descriptors for native execution and tools. |
| Language navigation | `crates/husk-semantic/src/lib.rs`, `crates/husk-analysis/src/` | Semantic checks produce local bindings and named call sites. Analysis owns unsaved user overlays and generated dependency stubs. |
| One-shot agent requests | `src/editor/agent_callbacks.rs`, `src/editor/agent_manager.rs` | Dispatch records a request only after enqueue, and normal completion or bridge teardown consumes it once. |
| Instrumentation | `src/logger.rs` and `src/perf.rs` | Startup supplies the configured logger. Components measure spans directly. |

- `Cargo.toml` and `Cargo.lock` define the build graph. Run `cargo tree --workspace --edges normal,build --depth 1 --locked` for direct dependencies or `cargo metadata --format-version 1 --no-deps --locked` for local members, targets, features and dependency kinds. Red consumes Husk and workspace search. The standalone Husk smoke workspace reconstructs the language distribution. [Husk architecture](husk/README.md)
- Husk separates tokens and source ranges (`lexer`, `ast`, `diagnostics`), syntax (`parser`), type checking (`types`, `semantic`), packages and extensions (`package`, `extension`), execution (`hir`, `stdlib`, `value`, `runtime`, optional `wasm`), tooling (`analysis`, `lsp`, `cli`) and the public `husk` facade. A compiled program can serve multiple isolated instances. [Ownership decision](../../docs/adr/0005-husk-engine-ownership.md)
- `plugins/`, `themes/`, `src/queries/` and `default_config.toml` are runtime inputs. `vendor/crossterm` is a patched upstream dependency with its own tests. `examples/` contains executable Husk and JSON-RPC plugins. Its [plugin guide](../../examples/README.md#plugins) links to the historical Deno source for authors porting older plugins.
- `tests/`, in-module tests, `scripts/`, `tools/fff-parity`, `tools/navigation-bench` and benchmark examples cover correctness and performance. `.github/workflows/` selects checks and builds artifacts. `install/`, `packaging/`, `bucket/`, `flake.nix`, `release/` and `licenses/` serve platform distribution and attribution. [Development](../guides/development/build-test-and-validate.md)
- The almanac explains ownership. `docs/adr/` records decisions. Historical plans and benchmark reports capture constraints at a specific revision. Check the implementation and contract tests when evaluating a plan. [Task pool](../../docs/ARCHITECTURE_TASKS.md)
