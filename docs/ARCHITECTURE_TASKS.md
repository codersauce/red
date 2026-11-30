# Architecture task pool

Use the [system map](../almanac/architecture/system-map.md) to locate owners. Completed changes and test evidence go in the [progress log](ARCHITECTURE_PROGRESS.md).

## Remaining candidates

| Area | Evidence | Approach to verify |
| --- | --- | --- |
| Configuration | Startup and live theme selection repeat asset resolution. Plugin theme changes use a separate text writer. | Reuse the appearance TOML writer and verify exact saved content, comments, reload and failure behavior. |
| Workspace cache | A global path index can republish an invalidated scan. | Bind each scan to an editor-owned generation and verify invalidation while a worker still owns its slot. |
| Protocols | LSP enumeration values, content-length frames and bounded lines have multiple implementations. | Exercise wire values, channel readers and malformed frames. Preserve protocol-specific error mapping. |
| Husk compiler | Formatting, trivia and declaration analysis repeat. Host value rendering duplicates interpreter logic. | Share language rules and preserve distinct host JSON, parser diagnostics and formatting results. |
| Editor services | Save and save-as repeat formatting logic. Pane transitions clone event payloads. | Trace scheduling, rollback and identifier ownership before merging paths. |

## Decisions requiring confirmation

| Question | Why it needs a decision |
| --- | --- |
| Should the editor runtime or its public library be split into independently versioned crates? | This changes packaging, compilation and third-party import contracts. Measure remaining coupling after local migrations. |
| Should a window exclusively own cursor and viewport during all editor operations? | Active-window projections, detached rendering, persisted layouts and public fields would all need a coordinated migration. |
| Should Red replace its Husk VM host integration with the public Engine/Instance API? | Callback handles, legacy language profiles, plugin generations and rollback need an explicit compatibility plan. [Husk status](HUSK_IMPLEMENTATION_STATUS.md) |
| Should deprecated JavaScript examples, types and harness be retired? | Their historical status is documented and external links may depend on their paths. [Examples](../examples/README.md) |
| May the two public Rust detach prototype symbols be retired? | Only test harnesses in this repository call HeadlessOwner and serve_connection. The production CLI uses DetachedEditorCore. The in-memory tests can exercise the production owner, but deleting the legacy symbols needs an API decision. |
