---
title: "Codex App-Server Workflow"
summary: "Red runs the installed Codex CLI and provides editor tools. Native sessions also use Codex execution and approval settings."
topics: [architecture, agent, codex, agent-edits, persistence]
sources:
  - id: codex
    type: file
    path: src/codex/mod.rs
  - id: codex-models
    type: file
    path: src/codex/models.rs
  - id: codex-activity
    type: file
    path: src/codex/translate.rs
  - id: editor
    type: file
    path: src/editor.rs
  - id: editor-models
    type: file
    path: src/editor/agent_callbacks.rs
  - id: manager
    type: file
    path: src/editor/agent_manager.rs
  - id: workflow
    type: file
    path: docs/AGENT_WORKFLOW.md
  - id: agent-plugin
    type: file
    path: plugins/agent.lua
---

Red starts `codex app-server --stdio`, verifies the Codex account and drives threads and turns through JSONL requests and events [@codex]. Red's editor tools can read unsaved text and apply revision-checked edits in either execution mode [@workflow]. `AgentManager` owns the bridge, session state and bounded editor-tool channel [@manager] [@editor].

## Process And Session Ownership

`CodexProcessSpec` records the executable, literal arguments, environment, working directory, and explicit Agent capability policy for one app-server worker [@codex]. The worker disables ungranted apps, connectors, plugins, remote plugins, skill MCP dependency installation, and orchestrator MCP through Codex config overrides. Thread configuration enables only MCP server names and feature categories listed under `[agent]`; inline and commit-message threads do not receive those extension grants. The worker also captures a bounded sanitized stderr tail and kills the child on drop [@codex]. After startup, Red sends `initialize`, `initialized`, and `account/read`; the worker refuses to continue without an authenticated Codex session [@codex].

The user-visible lifecycle follows the workflow document: `Space A` or `:Agent` opens the prompt, Red lazily starts the app-server, creates a thread, submits a turn, streams assistant deltas, and sends `turn/interrupt` for cancellation [@workflow]. The implementation mirrors that flow through `CodexCommand::NewSession`, `Prompt`, `PromptWithContext`, `Cancel`, and `CloseSession`; responses from `thread/start` become `SessionCreated`, responses from `turn/start` set the active turn id, assistant deltas become `Update`, and `turn/completed` becomes `Completed` [@codex].

The editor owns the bridge rather than the app-server owning the UI. When an agent session is requested, the editor creates a bounded editor-tool channel, starts Codex with `EditorToolHost`, stores the resulting bridge and task in `AgentManager`, records the workspace root, and then sends `NewSession` [@editor]. Active sessions and turn timing are tracked in `AgentManager`, which lets the editor reject stale editor-tool calls and measure completed turns without putting that state inside the Codex worker [@manager] [@editor].

## Execution policy

Native Codex is the default. Red asks for trust before a workspace's first Native session. Approval is stored locally. Cancellation leaves the prompt unsent. Codex may also remember trust for the Git repository across worktrees [@workflow].

Native sessions inherit Codex execution settings on thread start, resume and each turn. Codex policy can allow commands or patches without another prompt. When a supported request needs approval, Red offers one-time confirmation, defaults to decline and expires the request on stop. Native changes to disk bypass Red's undo history [@workflow] [@codex].

With `agent.native_codex = false`, Red requests a read-only sandbox, no execution environments and `approvalPolicy = "never"`. Red's own tools can still edit files. The two modes have separate conversation files and thread contracts. Inline assist and commit messages stay restricted [@workflow] [@codex].

## Turn And Event Flow

Prompt dispatch begins in the editor. Before sending a turn, `dispatch_agent_prompt` verifies a running bridge, rejects concurrent prompts for the same active session, emits `agent:turn_started`, marks the session active, records the user message for conversation recovery, and sends either `Prompt` or `PromptWithContext` to the Codex bridge [@editor]. `PromptWithContext` appends bounded active-editor context to the user text before the worker sends `turn/start` [@codex].

The worker keeps app-server reading, command handling, response correlation, and dynamic-tool results in one async loop [@codex]. It reads stdout frames on a separate task, uses a pending-request table keyed by JSON-RPC id, tracks sessions by Codex thread id, and drops tool results if the referenced turn is no longer active or has been cancelled [@codex]. Tool arguments, tool responses, app-server frames, tool runtime, file-list pages, workspace walks, search matches, and search bytes are bounded; there is no per-turn tool-call count ceiling [@codex] [@workflow].

The editor polls both directions from `service_background`. It follows and executes pending editor-tool requests through the owner task, then drains Codex events; inactive-session updates are ignored, stale permission requests are denied, terminal events mark sessions inactive, and all user-facing Codex events are translated to plugin notifications such as `agent:update`, `agent:activity`, `agent:completed`, `agent:cancelled`, and `agent:error` [@editor].

## Model Selection And Activity

Agent model choice is conversation-scoped. The bundled agent plugin exposes `:AgentModel` and the Agent-pane model header, while `Editor::handle_agent_model_request` routes `AgentReadDefaultModel`, `AgentListModels`, and `AgentSetModel` callbacks through the Codex bridge without changing global Codex configuration [@workflow] [@agent-plugin] [@editor-models]. If the user chooses a model before a thread exists, the editor stores that selection as the next conversation model; otherwise the request must match the current conversation id before Red sends it to Codex [@editor-models] [@manager]. A metadata-only model request may start the app-server bridge, but bridge failure resolves the plugin callback instead of reporting a lost agent conversation [@editor-models].

The Codex worker reads default model settings with `config/read`, pages the visible model catalog with `model/list`, and updates a running conversation with `thread/settings/update` using the selected model and optional reasoning effort [@codex-models]. Catalog reads filter hidden entries, deduplicate model ids, and stop if pagination exceeds Red's page or cursor bounds, so a malformed model catalog cannot keep the worker paginating forever [@codex-models]. Confirmed `thread/settings/updated` events update the session model, and `model/rerouted` is forwarded only when it names the active turn for an agent session [@codex-models]. Starting a new conversation with an explicit selection adds the selected model and optional `model_reasoning_effort` to the `thread/start` request without changing the execution policy [@codex].

The worker turns active-turn tool and progress events into bounded Activity rows [@codex] [@codex-activity]. Native command rows show the exit status and can include output. Red file edits appear separately in Changes, with links to the affected lines and the save state at the time of the edit [@workflow] [@agent-plugin].

## Conversation UI State

The bundled agent plugin keeps three related states separate: the live Codex `session_id`, a `pending_prompt` that has not safely become part of a turn, and a persisted human-readable `transcript` [@agent-plugin]. `Space A` opens and focuses the conversation panel when a live session exists, but it also opens the panel for a restored transcript when there is no pending prompt; that avoids treating archived context as an unsent retry prompt [@agent-plugin].

The editor replays persisted transcript text to the plugin during detached-core creation and session restoration by sending `agent:transcript_restored`, while crash recovery stores restored transcript text back into agent plugin storage and reports archived context when the snapshot is not resumable [@editor]. The plugin converts restored plain transcript text back into conversation blocks and renders the panel without inventing a Codex session [@agent-plugin]. This is the UI counterpart to [Crash Recovery Snapshots](../sessions/crash-recovery-snapshots): transcript recovery preserves context, not app-server continuity.

## Failure Behavior

Red fails closed when the direct app-server contract is unavailable. The workflow documentation says Red pins a minimum tested Codex CLI version and does not fall back to `codex exec` or native edits [@workflow]. In code, missing sessions produce `Failed` events, app-server request errors become user-facing failure events, tool calls against unknown or inactive turns return errors, and a finished worker causes the editor to drop the bridge, clear active sessions and tool requests, and notify `agent:session_lost` [@codex] [@editor].

The retry path depends on the loss event payload. `dispatch_agent_prompt` includes the submitted prompt when no bridge is available or when sending the command to the bridge fails, but the generic finished-worker notification only reports that the app-server stopped [@editor]. The bundled agent UI saves and replays a prompt only when the event includes one; otherwise it tells the user to start a new session [@agent-plugin].

The readiness gate for this workflow is [Agent Check](../../reference/agent/agent-check). `red --agent-check` is offline, so it verifies executable discovery and minimum version but leaves authentication to the first live `account/read` call [@workflow]. The accepted architectural constraint behind the workflow is recorded in [Direct Codex App-Server](../../decisions/agent/direct-codex-app-server).
