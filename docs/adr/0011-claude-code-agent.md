# ADR 0011 — Claude Code in the Agent pane

Accepted 2026-12-03. This decision supersedes the single-provider restriction
in [ADR 0003](0003-direct-codex-app-server.md) and implements the second step
of [RFC #448](https://github.com/codersauce/red/issues/448).

## Decision

Keep Codex as the default. Use the configured provider for the Agent pane.
Inline assist and Git commit messages keep their existing, separate Codex
capabilities. Red does not silently send a full Agent prompt to a different
provider. Red still ships one executable.

## Process and tools

Red runs one installed Claude Code process per conversation. The SDK control
protocol carries user messages, model selection, interrupts and an in-process
Model Context Protocol (MCP) server on standard input and output. This avoids
a network listener, an adapter binary and another copy of the editor tools.

Conversation workers inherit Claude Code's settings, permission mode,
built-in tools, and MCP servers. Red registers its editor tools alongside
them and appends editor guidance. Red answers a tool question only for
the matching live offer. Claude evaluates its own rules. Red neither grants
blanket access to editor tools nor synthesizes a settings file.

Print mode skips workspace trust. Before starting a conversation Red checks
Claude's local trust record for the canonical directory up to the repository
root. Claude records the trust of a worktree under its main checkout, so Red
accepts that record if the main checkout's repository lists a worktree in
exactly this directory. The project's own `.git` file is not enough. A submodule
or a worktree of a bare repository needs a record of its own.

For a new workspace, Red returns the terminal to interactive Claude
Code with `/exit` to run setup without a model turn. The backend checks
the record again before starting a worker. Catalog discovery remains
restricted so opening the model picker cannot run repository hooks.

Red checks the session, editor server and interrupt capabilities during
initialization. The editor checks tool identities, revisions, cancellation
and save decisions for its own tools. Native tools operate on disk.

## Turn ownership

- A matching replay of the user UUID acknowledges the prompt. The ledger
  remembers that acknowledgment.
- An interrupt requests cancellation of queued input as well. A prompt named
  in the cancellation receipt ends immediately because it gets no result.
  For a running turn, Red waits for both the receipt and the result. A refused
  interrupt permits a retry.
- On process loss, only the affected Claude session ends. Before treating an
  unacknowledged prompt as unsent, Red checks its UUID against restored
  history. An absent UUID in complete history returns the original prompt
  to the paused queue. A recorded or uncertain delivery needs an explicit
  decision. This avoids replaying edits after a crash.

## History and compatibility

Red keeps provider-specific archives. Snapshots without a provider remain
Codex conversations. The Claude picker reads only Red-created conversations
in the current workspace. It checks session ID, working directory and origin
against Claude's local transcript and omits tool results and injected context.
Red accepts both earlier `red-native` and `red` transcripts and uses `red`
for new conversations. Claude registers the current tools again on resume.

Both the stream protocol and Claude's local transcript format can change.
Red requires Claude Code 2.1.322 or later. The initial verification used
2.1.322 and 2.1.335 with a local mock Messages API. Bash permission
routing was checked with 2.1.340 against a local mock. CI replays the protocol
without a CLI installation or account. Missing interrupt
capabilities or unrecognized history prevent the affected operation.

[Agent setup and recovery](../AGENT_WORKFLOW.md#claude-code) describes how to
choose and verify the provider.
