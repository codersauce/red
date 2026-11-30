# Architecture task pool

Use the [system map](../almanac/architecture/system-map.md) to locate owners. Completed changes and test evidence go in the [progress log](ARCHITECTURE_PROGRESS.md).

## Remaining candidates

| Area | Evidence | Approach to verify |
| --- | --- | --- |
| Language server | Local names are reused across functions. The occurrence map uses a VM spelling for workspace-wide identity. | Reproduce a cross-function rename with identical parameters, then use declaration ranges for local identity. |
| Native lowering | Trait defaults lack width metadata and conditional declarations can reach lowering after semantic filtering. | Share effective method and item selection. Exercise source, package and CLI profiles. |
| CLI packages | Platform build steps duplicate preparation and monitoring. Multi-file publication can strand a lockfile and has nested rollback. | Capture pre-build selection, verify the artifact, then publish through a journal of successful mutations. |
| Multi-cursor editing | Coincident selections lose active identity. Overlaps delete outside their union. | Drive actual key events through selection, paste, delete and undo. |
| UI surfaces | Dialog frames and widgets each clone a full theme. Theme changes can grow diagnostic bounds. | Borrow one theme and share geometry between reflow, paint and pointer input. |
| Highlighting | Three incremental paths shift styles and publish cache entries separately. | Compare incremental results with fresh parses and retain language-specific eligibility. |
| Inline state | Two marker generators repeat reconciliation and invalidate the same layout caches. | Reconcile ordered origins once, retaining stable IDs and anchors. |
| Editor views | Prepared LSP edits and agent rename repeat transaction application and temporary view selection. | Share attributed edits and restore by buffer identity. |
| Agent metadata | Discovery, preview and model callbacks maintain separate request bookkeeping and bridge cleanup. | One request owner with typed response policies, verified against the mock backend. |

## Decisions requiring confirmation

| Question | Why it needs a decision |
| --- | --- |
| Should the editor runtime or its public library be split into independently versioned crates? | This changes packaging, compilation and third-party import contracts. Measure remaining coupling after local migrations. |
| Should a window exclusively own cursor and viewport during all editor operations? | Active-window projections, detached rendering, persisted layouts and public fields would all need a coordinated migration. |
| Should Red replace its Husk VM host integration with the public Engine/Instance API? | Callback handles, legacy language profiles, plugin generations and rollback need an explicit compatibility plan. [Husk status](HUSK_IMPLEMENTATION_STATUS.md) |
| Should deprecated JavaScript examples, types and harness be retired? | Their historical status is documented and external links may depend on their paths. [Examples](../examples/README.md) |
| May the two public Rust detach prototype symbols be retired? | Only test harnesses in this repository call HeadlessOwner and serve_connection. The production CLI uses DetachedEditorCore. The in-memory tests can exercise the production owner, but deleting the legacy symbols needs an API decision. |
| Should escaped closures have distinct storage for bindings in separate sibling blocks? | Existing slots are interned by resolved name and executable frame depth. Per-declaration slots would change heap budgets and observable legacy aliasing. |
| Should legacy language profiles adopt native validation, arithmetic and conditional-compilation rules? | Released plugin code can rely on loose typing and floating-point coercions. Native changes follow the accepted [value semantics](adr/0008-husk-value-semantics.md). |
