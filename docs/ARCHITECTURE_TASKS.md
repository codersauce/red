# Architecture task pool

Use the [system map](../almanac/architecture/system-map.md) to locate owners. Completed changes and test evidence go in the [progress log](ARCHITECTURE_PROGRESS.md).

## Outcome of the last scan

The [progress log](ARCHITECTURE_PROGRESS.md) records the migrations, deleted implementations, regressions and verification. The final pass inspected the leading matches across 7,190 production function bodies. For each new candidate, identify the state owner and reproduce a divergence or measure the maintenance cost before changing its interface.

| Similar code | Why the responsibilities differ |
| --- | --- |
| History, messages, prompts and hover event handlers | Each surface owns its keyboard, mouse, cancellation and acceptance policy. Shared geometry and frame rendering supply the common operations. |
| Markdown word wrapping and verbatim layout | Prose collapses whitespace at word boundaries. Code and terminal content preserve literal spacing. |
| Detach peer identification | Apple and Linux expose different peer credentials. Their platform implementations satisfy one endpoint contract. |
| Direct, bundled and fenced highlighting | Grammar origin, query predicates, fence boundaries and capture coverage have separate eligibility rules. Shifting and publishing share one implementation. |
| Native and legacy execution | Released plugin code depends on its coercions, permissive signatures and host behavior. Embedding defaults to native semantics. Its builder also exposes profile and type-check options. Both use the shared compiler and runtime. |
| Type spelling and descriptor identity | Source requires parseable spelling, including tuple commas. WIT and digest inputs describe a published component ABI. |
| Heap tracing and accounting | Reachability follows captured cells through shared containers once. Reference counts charge bytes on first acquisition and last release. |
| Wasm argument and result conversion | Resource ownership, transfer direction and error restoration depend on which runtime owns the value. |
| Expression precedence and statement parsing | Assignment is right-associative, ranges have restricted chaining, and arithmetic and casts have their own precedence. Braced member recovery and common signatures are shared. |
| Search and file identity | Search membership, open document identity and directory-entry mutation have different alias semantics. Hard links share a live document identity and represent separate names for removal. |
| Persistent stores | Preferences, snapshots, approvals and publication journals have different ownership and recovery lifetimes. Private record I/O and writer claims share primitives. |
| Example programs, smoke fixtures and release checks | Standalone consumers test published APIs and artifact contents. Their external checks also exercise older tags. |

## Scoped limitations and follow-up criteria

| Area | Current boundary | Evidence needed for the next change |
| --- | --- | --- |
| Husk navigation | Local rename uses declaration identity. Nonlocal navigation retains name recovery. The hierarchy indexes named calls and uses a unique name when semantic identity is unavailable. Such a name can belong to another module. | Establish cross-module symbol identities across exports, imports, generics and dependency stubs. Test ambiguous sites, indirect calls, rename and completion through the protocol. |
| Conditional compilation | Flags choose native top-level declarations and reachable modules from the physical graph. The resolver still opens every declared source. Unsaved overlays change exports within that graph. | Decide how missing disabled modules, nested member attributes and brand-new unsaved modules should behave. Compare CLI, compiler and workspace analysis. |
| Custom conversions and callbacks | Built-in numeric methods use the same static conversions and registered array aliases share inference. Some invalid callback types or argument counts are detected during execution. | Specify user-defined trait dispatch and diverging closure results before applying stricter checking to legacy programs. |
| JavaScript blocks | The lexer preserves opaque block boundaries for historical syntax. Regular expressions and nested template expressions need a complete JavaScript grammar for full parsing. | Tie any additional grammar support to an actual supported legacy caller. |
| File publication | Claims serialize cooperating writers. The package journal attempts rollback and retains recoverable on-disk backups. A failed restoration can lose originals held in memory. Filesystem operations reconcile known removals. | A crash-atomic multi-file journal, full descriptor pinning during recursive operations, and all-or-nothing creation or trash would need new recovery policies. A multi-file create can leave earlier files after an I/O failure. |
| Storage representation | Hidden sibling claims coordinate config, snapshot and trust-store updates. An atomic config replacement gives a previously hard-linked path its own inode. Grammar approval keys use the historical lossy UTF-8 spelling. | Design a migration for non-UTF-8 approval paths and specify how hard-linked config aliases should be updated if those are supported inputs. |
| Further module boundaries | The checked graph uses top-level owners. Nested operations within the editor remain organized under the single interactive writer. | Use new feature work and the graph checks to identify boundaries with independent state or service lifetimes. |
| Benchmarks | Current checks exercise real document and frame output and retain each historical percentile definition. | Establish a common baseline before changing historical timing formulas. |

## Approved migrations

### Window cursor and viewport

1. Open the same buffer in two splits. Move and scroll each split, switch focus, and assert both positions before a redraw. Check that plugin queries and session snapshots see those positions.
2. Route motion and scrolling to the focused window. Have rendering, plugins and snapshot writers read each window’s view directly. Preserve the buffer’s fallback for reopening and the existing snapshot format.
3. Remove the editor’s duplicate live fields after migrating their readers and writers. Verify edits and undo across splits, resize, wrapped lines and detach/reattach. [Ownership decision](adr/0010-subsystem-dependencies.md#window-ownership)

### Husk plugin host

1. Exercise the existing command-and-picker fixture through a public `NativeModule` and `Instance`. Support retaining a function passed into a native call and releasing it when its registration ends. Keep the handle bound to the originating plugin generation.
2. Reload with a picker open. A successful replacement must reject the old callback and accept the new one. A failed replacement must leave the original picker and command usable and discard the replacement’s staged effects.
3. Migrate the remaining Red host calls and lifecycle hooks, verify bundled and external plugins, and retire the direct VM integration once its callers use the public API. [Ownership decision](adr/0010-subsystem-dependencies.md#husk-plugin-hosting) · [Husk migration details](HUSK_IMPLEMENTATION_STATUS.md#r1--finish-the-red-compatibility-layer-migration)

## Decisions requiring confirmation

[ADR 0010](adr/0010-subsystem-dependencies.md) records confirmed decisions.

| Question | Why it needs a decision |
| --- | --- |
| Should deprecated JavaScript examples, types and harness be retired? | Their historical status is documented and external links may depend on their paths. [Examples](../examples/README.md) |
| Should escaped closures have distinct storage for bindings in separate sibling blocks? | Existing slots are interned by resolved name and executable frame depth. Per-declaration slots would change heap budgets and observable legacy aliasing. |
| Should legacy language profiles adopt native validation, arithmetic and conditional-compilation rules? | Released plugin code can rely on loose typing and floating-point coercions. Native changes follow the accepted [value semantics](adr/0008-husk-value-semantics.md). |
