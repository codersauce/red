# ADR 0010 — Dependency direction in Red

## Decision

Keep the editor as the single writer of interactive state. Domain modules own the data and algorithms used by the editor and by other hosts. Services send typed results to the owner. Translate between external representations at the boundary where units, policy or lifetime change.

Move shared policy to its narrowest existing owner together with every production caller. Keep public paths through re-exports when moving Rust definitions. Delete the replaced implementation in the same change. A shared algorithm should save its callers from implementing a rule themselves.

## Alternatives considered

- A workspace crate can isolate a capability at compile time while shipping on Red’s release schedule. Workspace search already serves both Red and its parity tool this way. An independent release also needs its own version and compatibility policy.
- A single shared utilities module makes imports simple at the cost of hiding which subsystem owns the rule. Reserve path utilities for path operations and locate document, wire and rendering conventions with their respective consumers.
- A list of allowed edges would freeze incidental relationships. Prefer enforcing dependency direction and behavior at stable boundaries. Inspect each cycle before deciding whether to move a contract, remove a dependency, or keep mutually dependent operations in one owner.

## Compatibility and evidence

The shipped baseline is Red v0.12.0 with plugin host API 0.22.0. The branch begins with pending API 0.23.0, detach protocol 5 and session schema 2. Changes to the shape, meaning or compatibility of these contracts require their own decision. Public Rust imports, config precedence, command encodings, saved snapshots, process lifetimes and bounded terminal output also have real callers.

At `8a53255d`, Cargo reports 20 local members and an acyclic normal dependency graph. A scan of explicit Rust paths grouped by top-level library module found 57 modules, 213 directed edges and one strongly connected group of 34 modules. A separate scan of compiler-resolved paths on macOS found the same group. Members of such a group can all reach one another through dependencies. A graph of module imports measures structural coupling. The [system map](../../almanac/architecture/system-map.md) describes runtime ownership.

Record batch decisions and measured results in the [progress log](../ARCHITECTURE_PROGRESS.md) and unresolved tradeoffs in the [task pool](../ARCHITECTURE_TASKS.md).

## Enforcement

The package graph uses Cargo metadata, including optional and target-specific declarations. The module check follows Rust declarations from `src/lib.rs` with Syn and counts dependencies between their top-level owners. It examines explicit imports, qualified paths, named root re-exports and paths in macro input. It skips test-only modules and includes all platform branches. A cycle fails the test with the names of the connected modules. The public editor import paths survive through re-exports. Internal consumers import from the defining subsystem.

The source check measures explicit paths. Macro expansion, implicit trait calls, complex aliases, root globs and paths in strings can require a compiler pass. For this migration, a separate scan of rustc's resolved local definition references in a macOS library build confirmed the same initial cycle group and the acyclic graph after the migrations. The test also checks production library references to the two raw replacement methods. The scalar-range mutation primitive is private to the buffer. The edit pipeline and real editor tests exercise the side effects that imports alone cannot verify.

Case-specific designs follow the same boundary. The registry owns activation and the editor consumes requests. Common dialogs accept borrowed surface and picker projections, with adapters for unique host state. Pure decision types live below their producers and executor. The intermediate design with a constructor wrapper for every surface duplicated each public signature and required 497 lines of adapters. Two reusable view sources supported existing calls while allowing five test fixtures to dispense with editor initialization.

## Editor packaging

The editor runtime and its public Rust API ship in the `red` crate on Red’s release schedule. Interactive and detached sessions use the same editor. The architecture tests enforce dependency direction inside the library.

Revisit extracting a specific capability into a private workspace crate when a second consumer needs it. Consider independent versioning when a consumer needs to upgrade that capability on its own schedule.

## Window ownership

Each window owns its live cursor and viewport, including the preferred column for vertical motion and the scroll offset within a wrapped line. The editor routes input to the focused window. Splits showing the same buffer share text and undo history. A buffer remembers its position when its view closes. Snapshots preserve each split and use the focused position for the document fallback.

Rendering, plugin queries, detached frames and session snapshots read the window’s position. An edit moves sibling views through the same ordered scalar replacements as history. The view tracker refines large replacements around unchanged text and uses a bounded diff for smaller changed lines. [Window behavior](../../almanac/architecture/editor/buffers-and-windows.md)

## Husk plugin hosting

Red uses the public embedding model in [ADR 0005](0005-husk-engine-ownership.md). The `Engine` registers the Red host module and compiles plugins. Each loaded plugin generation gets its own `Instance`. Red owns command registration, event routing and the transaction that publishes a replacement after activation and state import succeed.

Each script call borrows Red’s mutable host. A registered closure keeps its captured cells alive until the last reference drops. A failed replacement discards its registrations and effects and leaves the previous heap usable. [Verification](../ARCHITECTURE_PROGRESS.md#public-host-migration)

## Plugin language profile

Existing Husk plugins use the legacy profile until their authors explicitly select native Husk. A manifest selects the profile for validation, arithmetic and conditional compilation, including language-server diagnostics. The plugin host API version describes which editor capabilities a plugin requires. It can evolve independently of the language profile.

Red ships all 13 default plugins in Lua and uses Lua for its authoring SDK.
Ejected Husk sources resolve through the same registry. Each entry selects
its interpreter by the resolved filename. The [external Husk picker](../../examples/husk-plugin/buffers.hk)
uses a sibling manifest to opt in to native. Its installation and reload tests
cover the public host, callbacks and generation ownership.

The registry observes the source, manifest and imported file paths for both
languages. Each replacement publishes its registrations after activation and
state import succeed. Lua supervises its tasks and Husk retains its callables
for the lifetime of a registration. [Rebase verification](../ARCHITECTURE_PROGRESS.md#integration-with-the-lua-sdk)

## Decisions applied during migration

| Boundary | Chosen design | Tradeoff |
| --- | --- | --- |
| Plugin examples | Ship Lua authoring templates, a native Husk example and JSON-RPC examples. Authors writing JavaScript can use the Node.js RPC example. | The Deno examples, mock host and TypeScript package are retired. Links to their former paths should point to the pinned Deno revision in the [examples guide](../../examples/README.md#plugins). |
| Editing | The buffer records each mutation and replays its scalar preimage and postimage. The editor applies window, anchor and observer effects. | File and embedded hosts retain their own interaction policies. An extraction of the complete editor would change public type identities. |
| UI | Widgets consume read-only projections. Frames borrow the active theme. The editor provides context-specific adapters. | Common public constructors accept a generic view source. Typed constructor pointers, nested references, Box and Rc calls were exercised. Unconstrained type inference may need an annotation. |
| Files | Config and private stores publish complete files with claims scoped to their ownership. Package installers share a reversible journal. | Extra lock records represent claims across atomic replacement. A process failure during a directory swap has different recovery requirements from an ordinary error. |
| Language services | Source spans and passive package descriptors sit below both analysis and execution. Tooling and execution identify locals by declaration. | Two closures that retain separate declarations can consume two cells even when the names match. Ordinary sibling blocks recycle uncaptured cells at scope exit. [Value semantics](0008-husk-value-semantics.md) |
| Release health | The existing registry owns dependency ordering and supports eager activation for self-check. Build and smoke jobs share the release target matrix. | Normal startup can defer lazy plugins. Release artifacts exercise every configured bundled plugin. |
| Detached sessions | The user approved retirement of the public Rust prototype after caller inspection. Production `DetachedEditorCore` and `serve_editor_session` own editing and transport. Tests drive the production handler using duplex streams and Unix sockets. | Downstream users of `red::headless::HeadlessOwner` and `red::headless::serve_connection` must migrate. The former server accepted an arbitrary stream. Its public production counterpart accepts a bound Unix session, and its duplex handler is private. The authenticated detach protocol is version 5. [Detach design](0002-detachable-core.md) |

The checked-in graph test reports 67 top-level owners and 271 edges after
integrating the Lua SDK. All owners satisfy the dependency check.
[Integration verification](../ARCHITECTURE_PROGRESS.md#verification-after-the-rebase) · [Remaining decisions](../ARCHITECTURE_TASKS.md)
