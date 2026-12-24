# Run agent commands in terminals Red owns

- Status: Accepted
- Date: 2026-12-24

## Context

[ADR 0013](0013-watching-agent-commands.md) shows commands that an agent runs itself. The user cannot answer a question such a command asks, and a development server ends or hides with the agent's own shell. Running commands in Red's terminals solves both, but Red must not become a way around the agent's sandbox and approvals.

## Decision

An agent gets three tools. `run_in_terminal` starts a command and returns when it ends, asks a question, or has run for 30 seconds. `read_terminal` and `stop_terminal` work on terminals the same conversation started. There is no tool for typing.

The editor owns the terminal, so the agent reads the text the user sees. The backend owns the process and decides whether it may start.

### Codex

Commands run through the app-server's `command/exec`, in a PTY inside Codex's sandbox with the conversation's current policy. That method does not apply approval settings, rules files or hooks, so Red never allows more than Codex would:

- A command that a rule forbids is refused.
- When Codex would ask, or Red cannot tell, Red asks. If the approval policy does not permit a question, Red refuses.
- A command that must leave the sandbox goes through Codex's own shell and its normal approval.

Rules are checked with `codex execpolicy check`. Red does not offer the tools when managed requirements exist, and it refuses commands under a permission profile of the user's own, because it cannot reproduce either.

### Claude Code

Claude Code has no equivalent of `command/exec`, so Red runs these commands itself, without a sandbox. Red asks first, with declining as the default, and remembers the answer only for the same command line and directory in the same conversation. Claude Code's own question about calling Red's terminal tools is answered automatically, because it would ask about the same command twice. Deny rules for these tools in Claude Code's settings still apply. Its `Bash` rules do not, which is why Red always asks.

### Control

The agent has control of its terminals until the user takes it. While the user has control, the agent cannot stop the terminal. It still reads everything on it, before and after, and the title says so.

An earlier version hid what happened while the user had control. That took a second screen, a rule for every way old text can come back, and another key, and it protected little: programs already hide passwords, and the agent can read files a command wrote. For something the agent should not see, the user has terminals of their own.

A command that asks a question opens with the user in control, and returning control goes back to where they were.

Control never returns on a timer.

### Lifetime

Stopping a turn stops the command it waits for, unless the user has control. Other commands keep running between turns, are listed in the statusline message, and hold back quitting. They end with the conversation.

## Limits

Eight commands run at once per editor. A result has at most 2,000 lines, with its start and end kept. The tools are absent without the `terminal` feature, in editor-only sessions, in inline assist, in commit messages and on Windows.

Whatever a program prints is visible to the agent, including text the user typed that the program echoed.

## Alternatives

Letting the agent type would allow it to answer prompts meant for the user, such as passwords and confirmations. Running Codex's commands in Red's own PTY would leave its sandbox.
