# Watch agent commands in a terminal

- Status: Accepted
- Date: 2026-12-24

## Context

Follow previews the files an agent edits, but the commands it runs appeared only as an Activity row with a short excerpt. Codex and Claude Code run commands themselves, under their own sandbox and approvals. Red has a terminal emulator since [ADR 0012](0012-terminal-windows.md).

## Decision

Red draws the output of these commands in a terminal screen that has no program behind it. It does not run, wrap or control them, so what an agent may do is unchanged.

The backends report a `CommandEvent` stream next to `Activity`. Activity stays bounded and goes to plugins. Command events carry raw output, stay in the editor, and print without their content in debug output. Codex streams output as it arrives, and its final item replaces a stream that was cut short. Claude Code reports output once, when the command ends.

`TerminalSession` separates the screen from the process that feeds it. An output-only screen ignores typing, mouse requests, terminal queries and clipboard writes from the program. Bare line feeds become CR LF, because piped output never passed through a PTY.

## Preview

The preview borrows the active window under the same conditions as an edit preview. It never changes the user's buffer, viewport, focus or jumps.

- A command takes over after 300 ms. Faster ones stay in Activity, except a pass right after failures.
- The latest action wins. An edit takes over from a running command, which stays in the title.
- A failure stays until the agent's next action. Other results give way to the edited file at the end of the turn.
- Time spent waiting for an approval does not count.
- When a turn ends before its command, the provider stops reporting. The preview says that the command may still be running instead of guessing.

Opening the preview moves its screen into a terminal window. The window freezes on the first motion like any other terminal, and quitting is not held back by it, since Red does not own the process.

## Effects

Each frame is a function of the command's state and the clock. The editor repaints only when that value changes, so an idle command costs one repaint for its clock and one for its mark every second or so. Effects never delay a command or change its text, a flood of output has none, and `reduced_motion` removes them while keeping every fact.

A screen is created when someone looks at the command. Until then Red keeps at most 1 MiB of its output, for the last eight commands, in memory only.

## Alternatives

Running commands in Red's own PTYs would allow typing and stopping, but needs its own sandbox and approval design. That is a separate step.
