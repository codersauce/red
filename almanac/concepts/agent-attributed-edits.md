---
title: "Agent-Attributed Edits"
summary: "Red records editor edits with session and turn attribution. Native disk writes fall outside this history."
topics: [concepts, agent, agent-edits, safety]
sources:
  - id: workflow
    type: file
    path: docs/AGENT_WORKFLOW.md
  - id: codex
    type: file
    path: src/codex/mod.rs
  - id: editor
    type: file
    path: src/editor.rs
  - id: tools
    type: file
    path: src/agent_tools.rs
  - id: copilot
    type: file
    path: src/copilot.rs
  - id: inline-completion
    type: file
    path: src/editor/inline_completion.rs
---

Red records edits made through its own tools as ordinary editor transactions with `EditOrigin::Agent`. Undo and edit history can identify which session and turn changed the buffer [@editor]. Native Codex can also modify saved files directly under its configured policy. Set `agent.native_codex = false` to keep the Codex pane on editor tools only [@workflow] [@codex].

## Why Attribution Is The Boundary

The editor checks the revision from `read_file` before applying `write_file` or `apply_edits`. It saves clean files and asks how to handle a buffer with unsaved changes [@workflow] [@tools] [@editor].

Follow previews an applied edit without pausing execution or moving the user's cursor. Changes lists edited files and their save state. Native commands and patches act on disk and bypass editor attribution [@workflow] [@editor].

## Full Agent Versus Inline Assist

The full Agent pane opens with `Space A` or `:Agent`. Its tools support workspace discovery, annotations, navigation and language-server diagnostics and rename [@workflow] [@tools]. Directory creation produces no buffer transaction. Semantic rename leaves changed buffers unsaved [@editor].

Inline assist starts with `Space i`. Red validates the proposed edit before applying it to the source buffer. The edit is attributed to the agent and stays unsaved [@workflow] [@editor].

Copilot inline completion is a separate AI-assisted editing path, not an agent-attributed edit. Its transport starts the official GitHub Copilot language server only after opt-in configuration, while the editor owns consent, document snapshots, and text mutation [@copilot]. Accepting a visible Copilot suggestion commits an `accept Copilot completion` transaction, not a Codex app-server turn or an `EditOrigin::Agent` transaction [@inline-completion]. Use that distinction when debugging history, undo behavior, or provider setup: Codex agent and inline-assist changes belong to the agent history model, while Copilot belongs to the completion surface.

## What To Read Next

Use [Followed editing](../architecture/agent/followed-editing) for the full-agent mutation path, [Inline assist](../architecture/agent/inline-assist) for source-anchored questions and bounded same-file edits, [Dynamic tools and editor tools](../architecture/agent/dynamic-tools-and-editor-tools) for the strict tool schemas, and [Inspect agent history](../guides/agent/inspect-agent-history) when you need to review or revert agent-origin transactions. Use [Copilot inline completion](../guides/agent/copilot-completion) for opt-in ghost-text suggestions and provider setup.
