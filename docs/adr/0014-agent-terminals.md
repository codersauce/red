# Run agent commands in terminals Red owns

- Status: Accepted
- Date: 2026-12-24

## Context

[ADR 0013](0013-watching-agent-commands.md) shows commands that an agent runs itself. The user cannot answer a question such a command asks, and a development server ends or hides with the agent's own shell. Running commands in Red's terminals solves both, but Red must not become a way around the agent's sandbox and approvals.

## Decision

An agent gets three tools for terminals of its own. `run_in_terminal` starts a command and returns when it ends, asks a question, or has run for 30 seconds. `read_terminal` and `stop_terminal` work on terminals the same conversation started. There is no tool for typing.

The editor owns the terminal, so the agent reads the text the user sees. The backend owns the process and decides whether it may start.

### Codex

Commands run through the app-server's `command/exec`, in a PTY inside Codex's sandbox with the conversation's current policy. That method does not apply approval settings, rules files or hooks, so Red never allows more than Codex would:

- A command that a rule forbids is refused.
- When Codex would ask, or Red cannot tell, Red asks. If the approval policy does not permit a question, Red refuses.
- A command that must leave the sandbox goes through Codex's own shell and its normal approval.

Rules are checked with `codex execpolicy check`. Red does not offer the tools when managed requirements exist, and it refuses commands under a permission profile of the user's own, because it cannot reproduce either.

### Claude Code

Claude Code has no equivalent of `command/exec`, so Red runs these commands itself, without a sandbox. Red asks first, with declining as the default, and remembers the answer only for the same command line and directory in the same conversation. Claude Code's own question about calling Red's terminal tools is answered automatically, because it would ask about the same command twice. Deny rules for these tools in Claude Code's settings still apply.

Claude Code compares its `Bash` rules only with its own Bash tool, and no request judges a single command. So Red asks it for the merged rules at the start of each turn and compares the commands itself, on Bash's syntax tree. It aims never to allow more than Claude Code would:

- One denied command refuses the whole line, and an `ask` rule asks every time. Both name the rule.
- Whatever Red can't compare becomes a question: syntax that can hide what runs, a `PreToolUse` hook, or an answer in a form that Red doesn't know.
- Allow rules are ignored, because the answer includes those of folders that the user doesn't trust.

### Control

The agent has control of its terminals until the user takes it. While the user has control, the agent cannot stop the terminal. It still reads everything on it, before and after, and the title says so.

An earlier version hid what happened while the user had control. That took a second screen, a rule for every way old text can come back, and another key, and it protected little: programs already hide passwords, and the agent can read files a command wrote. For something the agent should not see, the user has terminals of their own.

A command that asks a question opens with the user in control, and returning control goes back to where they were.

Control never returns on a timer.

### Reuse

A terminal has a name that the agent chooses, and it outlives its commands. The next command with that name reuses the screen, not the shell: each command is a process of its own, in a directory it names, so an approval covers all it depends on. A shell that stayed open would run later commands with variables, functions and directories that nobody approved, and Codex's sandbox has no such shell.

Red cleans up after each command, because a crash can leave the cursor hidden, the colors changed or an escape sequence unfinished. The next one starts on a clean page. A program that redraws the whole screen therefore cannot erase earlier output, and a mark at the top of the page tells which text is the command's own. The agent gets only that.

A terminal is busy while a command runs or the user has their shell in it. The agent then waits or uses another name. A conversation has at most four, and a new name takes over the one idle the longest.

### Windows

A new terminal opens in a split of its own, because a preview painted over a window hid the file or another terminal and then changed the layout when the user wanted to type. The split opens without the focus, only while the user follows the agent from its pane, and only once the command has run for a moment. The agent's terminals divide their own space before they take more from a file, and never take it from the user's own terminals. Splits stop at seven rows. Dividing further left windows of one row, and equal shares only delay that. A new terminal then takes the window of a finished one. A command that already runs in the preview does not, because that would hide how the other one ended. The same limits hold for the user's own terminals, which, asked for by name, cover the one used last when nothing has finished. A terminal the user closed does not open by itself again.

### The user's own terminals

Two more tools reach the user's terminals. `list_terminals` gives names, folders and whether they are busy, and nothing they show. `request_terminal` asks the user for one. A mention such as `@shell` in the user's message grants reading without a question, because the user typed it.

Running commands always takes a question, with declining as the default, because the shell is the user's: no sandbox, their credentials and whatever state they left in it. The question never shows the agent's own words, which could mislead. A declined terminal cannot be asked for again before the user's next message.

The agent still has no way to type. Red puts one line at an idle prompt as a paste, so the shell neither completes nor expands it, and presses Enter only when the screen shows exactly that line. Line breaks, tabs and history references such as `!!` or `^old^new` are refused, because a shell could turn them into something else. The user's keys stay out meanwhile, so both never edit one line.

Codex's rules apply to these commands as to any other. Handing the shell over stands in for Claude Code's approval of each command. In both, commands with `sudo`, `doas` or a forced `rm` ask again. That is a reminder, not a barrier: many others can do the same harm.

The end of a command comes from the shell's own marks (OSC 133). Without them Red waits until the shell has the terminal again, is quiet and shows its prompt, and says that the exit code is unknown. A prompt counts if it is the same as before, or if it ends in the same sign while the shell edits its line itself, which a plain `read` does not. When in doubt the command keeps running for the agent, because text for a prompt must never answer a question. Programs can print the same marks, so these count only from a shell that wrote them before its first command, and an end only once the shell is in front again. A shell that was replaced with `exec` is not idle, whatever it shows. Red does not install anything in the user's shell to get them.

Taking the terminal back is one key, does not stop what runs, and leaves reading. A command that is still being typed is dropped. The same key again ends that.

Programs cannot write the user's clipboard (OSC 52) from the agent's windows, nor from a shell that is handed over. After it is taken back that stays so until the user starts a command at the prompt, because something the agent's command left in the background can still print. From then on Red cannot tell the two apart. This prevents accidents. It is no barrier, since a command that runs as the user can reach the clipboard in other ways.

### Lifetime

Stopping a turn stops the command it waits for, unless the user has control. Other commands keep running between turns, are listed in the statusline message, and hold back quitting. They end with the conversation. When Red quits, programs get half a second to end before they are killed, so a server cannot keep its port. What an agent's command leaves in the background may outlive the command, but not its terminal. The user's own may, as with `nohup` in any terminal. Saved workspaces leave terminals and their windows out.

## Limits

Eight commands run at once per editor. A result has at most 2,000 lines, with its start and end kept. The tools are absent without the `terminal` feature, in editor-only sessions, in inline assist, in commit messages and on Windows.

Whatever a program prints is visible to the agent, including text the user typed that the program echoed. Sharing a terminal of the user's shows its earlier output too.

## Alternatives

Letting the agent type would allow it to answer prompts meant for the user, such as passwords and confirmations. Running Codex's commands in Red's own PTY would leave its sandbox.
