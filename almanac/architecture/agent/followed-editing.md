---
title: "Followed Editing"
summary: "Follow previews editor transactions independently of agent execution."
topics: [architecture, agent, codex, agent-edits, safety]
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
  - id: preview
    type: file
    path: src/editor/agent_follow.rs
  - id: tools
    type: file
    path: src/agent_tools.rs
---

Follow is off by default. It previews editor transactions without changing permissions. In trusted workspaces, Native Codex can also run commands under its own policy. Set `agent.native_codex = false` to disable native execution. Native writes go directly to disk, outside the preview and Red's undo history [@workflow] [@codex].

## Tool Entry Points

The full agent's non-LSP tools include `list_files`, `search_files`, `read_file`, `write_file`, `create_directory`, `get_editor_state`, `open_file`, `select_text`, `apply_edits`, `add_annotations`, `dismiss_annotations`, and `run_editor_action` [@workflow] [@codex]. The same editor-tool surface also exposes LSP status, diagnostics, rename preview, and apply-edit plan tools; [Dynamic Tools And Editor Tools](dynamic-tools-and-editor-tools) is the full inventory [@tools]. `list_files` and `read_file` are paged and report continuation or truncation metadata. `read_file` returns current editor-visible contents and revision, including unsaved buffer contents; a later page can be a fresh read, while a same-snapshot continuation must present the first page's revision [@codex] [@tools]. `write_file`, `apply_edits`, and `add_annotations` reuse the revision from the read they are based on [@codex] [@tools].

The tool host is a bounded channel from the Codex worker into the editor loop. `EditorToolHost` packages each read, write, navigation, selection, or editor action as an `EditorToolRequest`, waits for the editor owner to answer, and times out if the dispatcher stalls [@tools]. The Codex worker rejects tool calls for unknown sessions, inactive turns, cancelled turns, commit-message sessions, and oversized arguments before it forwards a request [@codex].

## Independent preview

The editor owner serializes requests in `service_background`. An applied write records the buffer identity, revision, changed line ranges and save outcome. The rendered preview uses a separate viewport while the pane has focus. It expires on revision mismatch. The animation clock has no effect on dispatch or reply delivery. The header and Alt-f toggle the preview. Alt-j and Alt-k move between hunks, Alt-q prepares a question, and explicit navigation still opens files [@workflow] [@editor] [@preview].

Path resolution stays fail-closed. Agent tool paths must be non-empty, remain under the active workspace root after lexical normalization, avoid symlink components, and avoid ignored workspace paths. Secret-like filenames require the explicit `agent.allow_sensitive_paths` grant [@editor]. `list_files` and `search_files` apply the same policy, avoid symlink-following workspace walks, and use bounded safe reads for content search on Unix [@codex] [@workflow].

## Mutation And Saving

`write_file` replaces a complete file, while `apply_edits` computes a complete replacement by applying up to 128 non-overlapping UTF-16 edits to the current buffer contents [@tools] [@editor]. Both paths call `apply_agent_contents`, which opens or creates the target buffer, checks the expected revision against the current buffer revision, and rejects NUL bytes before any transaction starts [@editor]. It also refuses to overwrite a dirty buffer unless the replacement preserves the unsaved editor changes, and it records a detected external file change before returning a non-applied result that tells Codex to reread the file [@editor].

After those preflight checks pass, `apply_agent_contents` starts an agent-origin transaction with the active session and turn id, replaces the buffer contents, commits the transaction, notifies change consumers, renders, and saves through `save_current_agent_buffer` [@editor].

The save step is part of the full-agent contract. On Unix, Red writes through the secure workspace writer, marks the buffer saved on success, and emits `file:saved`; on other platforms it uses the buffer save path [@editor]. The tool result reports whether the edit was applied, whether the save succeeded, the new revision, and any persistence or notification error [@editor].

## Inline Assist Boundary

Inline assist is intentionally narrower. `Space i` starts an ephemeral Codex thread with bounded read-only project tools and one result-submission call; Codex cannot choose a mutation target or call the full editor-tool surface [@workflow] [@codex]. Red verifies the active buffer, window, revision, and original target text before applying a replacement as an agent-origin transaction. Exact-scope foreground edits auto-apply by default, while background, stale, and expanded-scope results wait for review. Inline edits remain unsaved and undoable [@workflow] [@editor].

Use [Agent-attributed edits](../../concepts/agent-attributed-edits) for the user-facing edit model and [Inspect agent history](../../guides/agent/inspect-agent-history) for the operational path after full-agent or inline edits have entered undo history.
