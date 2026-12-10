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

The CLI always launches with `--restricted`. Trusted native conversations
enable only Bash with manual permissions and the stdio permission handler.
Claude Code makes automatic decisions. In Ask every time, Red omits user
allows and requests a blanket Bash ask rule while retaining user denies.
Managed policy may supersede those settings.
Red matches each permission request against a live assistant tool offer
and returns a one-time decision. Red declines prompts for background execution
and sandbox overrides. Automatic decisions do not pass through this handler. Editor-only conversations disable all built-ins. Only Red's
tools are preapproved. Red checks the session, server, tool list and interrupt
capabilities in the initialization event. A forwarded call must match a tool
ID, name and arguments issued during the current acknowledged turn. The editor
still checks the turn ID, cancellation flag, file policy, revision and any
required save decision. A cancellation permanently expires outstanding calls,
even when the user can retry a rejected stop.

Restricted mode omits project and user hooks. Red forwards only the user's
model, environment, credential helper and applicable Bash rules. An organization can enforce managed
settings and hooks. Users must trust the installed executable, their own
credential helper and managed policy. Editor-tool restrictions do not sandbox
those programs.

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
Native conversations use the `red-native` entrypoint and a separate
continuity directory. Editor-only conversations retain `red`.
Claude registers the current tools again on resume.

Both the stream protocol and Claude's local transcript format can change.
Red requires Claude Code 2.1.322 or later. The initial verification used
2.1.322 and 2.1.335 with a local mock Messages API. Bash permission
routing was checked with 2.1.340 against a local mock. CI replays the protocol
without a CLI installation or account. Unexpected tools, missing interrupt
capabilities or unrecognized history prevent the affected operation.

[Agent setup and recovery](../AGENT_WORKFLOW.md#claude-code) describes how to
choose and verify the provider.
