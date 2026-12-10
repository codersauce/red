---
title: "Direct Codex App-Server"
summary: "Red accepted direct Codex app-server integration and superseded its earlier ACP foundation for the agent workflow."
topics: [decisions, agent, codex, architecture]
sources:
  - id: adr-0003
    type: file
    path: docs/adr/0003-direct-codex-app-server.md
  - id: adr-0001
    type: file
    path: docs/adr/0001-acp-foundation.md
  - id: codex
    type: file
    path: src/codex/mod.rs
  - id: workflow
    type: file
    path: docs/AGENT_WORKFLOW.md
---

Red speaks directly to the installed Codex CLI through `codex app-server --stdio`. ADR 0003 removed the ACP client and companion processes. Red owns framing, session and turn lifecycle, cancellation and dynamic-tool dispatch [@adr-0003] [@codex].

## Status

This decision is accepted as of ADR 0003, dated 2026-07-19 [@adr-0003]. ADR 0001 is explicitly superseded by ADR 0003 [@adr-0003] [@adr-0001].

## Context

The original ACP foundation put Red's agent boundary behind an Agent Client Protocol client and a child adapter process [@adr-0001]. That design was careful about process lifecycle, bounded queues, filesystem callbacks, permission requests, and offline behavior, but it also discovered a concrete reviewability problem with the audited Codex ACP adapter: the candidate adapter reconstructed diff display by reading the process filesystem while Codex or app-server owned the actual file-change path, so Red could not advertise isolated reviewable edits through that adapter [@adr-0001].

ADR 0001 therefore made provider qualification a gate: Phase 2 had to either select an adapter whose edits demonstrably used ACP client filesystem methods or build a provider-specific integration that redirected every read and write into Red's proposal filesystem [@adr-0001]. ADR 0003 records that the removed Codex companion already translated ACP into app-server calls, so moving that client into core removed a process and protocol boundary while preserving persistent conversations, streaming, cancellation, editor-aware tools, and reviewable proposals [@adr-0003].

`codex exec` was rejected as an automatic fallback because its one-shot automation surface cannot provide Red's bidirectional live editor tools without a workspace mirror and post-hoc diff import [@adr-0003]. That would weaken unsaved-buffer semantics and the editor-owned edit boundary described in [Agent-Attributed Edits](../../concepts/agent-attributed-edits).

## Decision

ADR 0003 originally limited Red to Codex and denied native execution. The direct integration remains. Red now also supports Claude Code in the Agent pane [@adr-0003] [@workflow].

Native Codex is the default after workspace approval. Codex applies its configured execution policy. Set `agent.native_codex = false` to retain editor-only sessions. Only Red's editor tools participate in attributed undo history [@workflow] [@codex].

## Consequences

Release archives contain one `red` binary, while users install and authenticate Codex separately [@adr-0003]. `[agent] command` can override the Codex executable, and configured args and env remain direct process values without shell expansion [@adr-0003]. `red --agent-check` verifies executable discovery and the minimum Codex version needed for the app-server dynamic-tool contract, but authentication remains a live-session check [@adr-0003].

The architecture is simpler in process count and product surface, but tighter in protocol dependency. ADR 0003 states that Codex dynamic tools are experimental, Red requires Codex CLI 0.144.1 or newer, opts into the experimental app-server capability, and fails closed if the required contract is unavailable [@adr-0003]. The app-server implementation follows that by enabling experimental API capability during initialization and relying on direct protocol methods such as `thread/start`, `turn/start`, and app-server item notifications [@codex].

See [Codex App-Server Workflow](../../architecture/agent/codex-app-server-workflow) for the current execution policy.
