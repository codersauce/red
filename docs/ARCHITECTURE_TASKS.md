# Architecture task pool

Use the [system map](../almanac/architecture/system-map.md) to locate owners. Completed changes and test evidence go in the [progress log](ARCHITECTURE_PROGRESS.md).

## Candidates from the initial scan

| Area | Repeated rule or dependency | Preferred direction |
| --- | --- | --- |
| Recovery | Startup and snapshot restore separately identify aliases. Three platforms repeat the bounded read and identity recheck. | Share file identity and read policy, preserve platform-specific opening. |
| Documents | File and embedded editors extract undo history for replay. The buffer refers to LSP types. | Put transactional edits and replay on the document, protocol conversion at the adapter. |
| UI | Editor and picker project captures independently. Partial and full renders compose the same row differently. Severity roles and picker styles repeat. | Share capture ordering, row painting and role selection at the existing owners. |
| Editor dependencies | Window, highlighter, textarea, renderer, services and plugins reach back into the editor for data types or instrumentation. | Move each contract to the domain using it and keep old public paths. |
| Workspace access | Agent, inline context and LSP share path checks, platform aliases and trusted reads. | Separate shared mechanics from caller-specific read and write grants. |
| Protocols | UTF-16 offsets, LSP enumeration values, content-length frames and bounded lines have multiple implementations. | Share exact wire rules while preserving individual errors, EOF and retry semantics. |
| Configuration | Theme loading and persistence diverge across startup, browser and plugin actions. Installed manifests are loaded repeatedly. | Resolve one effective asset and one validated package inventory per operation. |
| Path cache | The global workspace path index can republish an invalidated scan. | Make the cache editor-owned and retire pending builds on invalidation. |
| Persistence | Agent continuity and diagnostic cache use similar private JSON stores. | Share the file primitive only where limits, permissions and recovery semantics agree. |
| Plugins | Source, package, startup and reload repeat activation and rollback. Host schema and feature gates have independent checks. | One activation transaction, one validated source path, one command-feature analysis. |
| Husk | Tooling imports execution for source declarations. Disk/embedded module discovery, format parsing, semantic checks and value rendering repeat. | Reuse the package and frontend owners while preserving distinct host encodings. |
| Detach | A prototype owner and server have only test callers. Production protocol types share a module with server lifecycle. | Move behavioral coverage to the production owner, isolate transport data and inspect public compatibility. |
| Validation | Deletions can evade the changed-path filter. Cargo's root selection omits independent crates. | Test changes in every affected subsystem, enforce dependency direction in ordinary CI. |

## Decisions requiring confirmation

| Question | Why it needs a decision |
| --- | --- |
| Should the editor runtime or its public library be split into independently versioned crates? | This changes packaging, compilation and third-party import contracts. Measure remaining coupling after local migrations. |
| Should a window exclusively own cursor and viewport during all editor operations? | Active-window projections, detached rendering, persisted layouts and public fields would all need a coordinated migration. |
| Should Red replace its Husk VM host integration with the public Engine/Instance API? | Callback handles, legacy language profiles, plugin generations and rollback need an explicit compatibility plan. [Husk status](HUSK_IMPLEMENTATION_STATUS.md) |
| Should deprecated JavaScript examples, types and harness be retired? | Their historical status is documented and external links may depend on their paths. [Examples](../examples/README.md) |
