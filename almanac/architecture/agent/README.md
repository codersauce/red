---
title: "Agent Architecture"
summary: "Agent architecture routes readers through the direct Codex app-server workflow, dynamic tools, followed editing, agent-attributed edits, and history operations."
topics: [architecture, agent, codex, agent-edits]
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
  - id: manager
    type: file
    path: src/editor/agent_manager.rs
  - id: tools
    type: file
    path: src/agent_tools.rs
  - id: inline-assist
    type: file
    path: almanac/architecture/agent/inline-assist.md
  - id: agent-plugin
    type: file
    path: plugins/agent.lua
  - id: copilot-guide
    type: file
    path: almanac/guides/agent/copilot-completion.md
---

# Agent Architecture

Red supports Codex and Claude Code in the Agent pane. Both use revision-checked editor tools. Native Codex is the default after workspace approval and uses the installed Codex sandbox and approval policy. Set `agent.native_codex = false` for editor-only sessions [@workflow] [@codex].

## Reading Order

Start with [Codex App-Server Workflow](codex-app-server-workflow) for process launch, app-server initialization, account checks, turn dispatch, conversation-scoped model selection, activity presentation, event polling, and fail-closed behavior. It is the runtime path that turns `Space A` or `:Agent` into a Codex thread and streamed assistant updates [@workflow] [@codex].

Read [Dynamic Tools And Editor Tools](dynamic-tools-and-editor-tools) when work touches the tool surface Codex can call. That page covers the app-server tool definitions, strict editor-tool schemas, UTF-16 editor coordinates, directory creation, allow-listed editor actions, LSP tools, and the bounded channel that routes editor tools back through Red [@codex] [@tools].

Use [Followed Editing](followed-editing) for the full-agent write path: Red reveals the target file, checks the visible revision, applies an agent-attributed editor transaction, and saves through the editor [@workflow] [@editor].

[Agent-Attributed Edits](../../concepts/agent-attributed-edits) is the safety model behind the architecture. Read it before changing whether Codex can inspect state, edit text, or cross the editor transaction boundary [@workflow] [@editor].

Use [Inline Assist](inline-assist) when work starts from `Space i`, source-anchored annotations, exact-target replacements, wider same-file proposals, retained inline history, or the handoff from an inline discussion into the full Agent panel [@inline-assist].

For task-oriented operation, use [Inspect Agent History](../../guides/agent/inspect-agent-history). For inline AI suggestions that run beside language-server completion rather than through Codex turns, use [Copilot Inline Completion](../../guides/agent/copilot-completion) [@copilot-guide]. For prerequisites and offline readiness checks, use [Agent Check](../../reference/agent/agent-check). For the accepted integration decision, use [Direct Codex App-Server](../../decisions/agent/direct-codex-app-server).

Keep that Copilot route out of the Codex app-server reading path. Copilot is a completion provider with opt-in source transmission and ghost-text acceptance semantics, while this architecture hub covers Codex threads, dynamic tools, followed edits, and agent-attributed history [@copilot-guide] [@workflow] [@codex].

## Boundaries To Preserve

The Codex worker handles the app-server protocol and tool dispatch [@codex]. `AgentManager` owns sessions and editor-tool channels [@manager]. Red attributes editor transactions to a session and turn. Native disk writes happen outside that history [@workflow] [@editor]. The bundled Lua plugin displays the conversation, tool activity and editor receipts [@agent-plugin].
