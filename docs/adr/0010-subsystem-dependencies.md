# ADR 0010 — Dependency direction in Red

## Decision

Keep the editor as the single writer of interactive state. Domain modules own the data and algorithms used by the editor and by other hosts. Services send typed results to the owner. Translate between external representations at the boundary where units, policy or lifetime change.

Move shared policy to its narrowest existing owner together with every production caller. Keep public paths through re-exports when moving Rust definitions. Delete the replaced implementation in the same change. A shared algorithm should save its callers from implementing a rule themselves.

## Alternatives considered

- Independent crates give compiler-enforced isolation and independent release surfaces. Use the existing Husk and workspace-search crates where those boundaries already exist. An editor crate split would involve public type identities, feature flags and the build matrix. Record it for a separate decision.
- A single shared utilities module makes imports simple at the cost of hiding which subsystem owns the rule. Reserve path utilities for path operations and locate document, wire and rendering conventions with their respective consumers.
- A list of allowed edges would freeze incidental relationships. Prefer enforcing dependency direction and behavior at stable boundaries. Inspect each cycle before deciding whether to move a contract, remove a dependency, or keep mutually dependent operations in one owner.

## Compatibility and evidence

The shipped baseline is Red v0.12.0 with plugin host API 0.22.0. The branch begins with pending API 0.23.0, detach protocol 5 and session schema 2. Changes to the shape, meaning or compatibility of these contracts require their own decision. Public Rust imports, config precedence, command encodings, saved snapshots, process lifetimes and bounded terminal output also have real callers.

At `8a53255d`, Cargo reports 20 local members and an acyclic normal dependency graph. A scan of explicit Rust paths grouped by top-level library module found 57 modules, 213 directed edges and one strongly connected group of 34 modules. A separate scan of compiler-resolved paths on macOS found the same group. Members of such a group can all reach one another through dependencies. A graph of module imports measures structural coupling. The [system map](../../almanac/architecture/system-map.md) describes runtime ownership.

Record batch decisions and measured results in the [progress log](../ARCHITECTURE_PROGRESS.md) and unresolved tradeoffs in the [task pool](../ARCHITECTURE_TASKS.md).
