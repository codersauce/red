# ADR 0012 — Terminal windows

## Decision

A terminal is an ordinary editor window. Focus decides where keys go: a focused terminal sends every key to its program except one configurable prefix, `Ctrl-w` by default. There is no terminal mode to enter or leave.

- The prefix followed by a key runs that window command. The prefix twice sends the prefix itself, as tmux does. `Ctrl-w w` still cycles windows.
- `Ctrl-w [` *freezes* the output. It becomes a read-only buffer, so motions, search, visual selection and yank need no terminal versions. `i`, `a`, `q` or Enter return to the program, which never stopped running.
- `Ctrl-w t` jumps to the last terminal and back, opening one if needed. Helix already uses that key, so it is `Ctrl-w T` there.

No behavior depends on a timer or on guessing which program is running. A prefix that would lock the user in, such as a plain letter or the detach key `Ctrl-\`, is refused in favor of the default.

## Alternatives considered

- Neovim's terminal mode needs an insert-like mode and `Ctrl-\ Ctrl-n` to leave it. The state is easy to lose track of, which is the problem this design removes.
- Leaving on a double Escape conflicts with programs that use Escape, or needs a timeout.
- Passing `Ctrl-w` through and choosing another prefix keeps shell word deletion on one key, but gives windows two sets of commands. The prefix is a setting instead.

## Windows and buffers

Each terminal has a generated buffer and a `TerminalSession`. The buffer is empty while the terminal is live, and holds a transcript while it is frozen. Splitting, moving, zooming and focusing need no special cases. Live and frozen states share one content area without a gutter, so freezing does not move text. A terminal shown in several windows takes the smallest size.

A screen row is not a line of text. The transcript joins soft-wrapped rows, so a yank or search sees a long line whole. The frozen window wraps it again at the same column.

## Closing

| Action | Result |
| --- | --- |
| `:q`, `Ctrl-w c` | Hide the window. The program keeps running and `Ctrl-w t` brings it back. |
| `:bd` | End the terminal. Refused while a program runs, unless forced with `!`. |
| Quitting Red | Refused while a program runs, unless forced. An idle shell prompt does not count. |
| The shell exits | Close its windows, unless the shell failed as it started. |
| `:terminal {command}` finishes | Keep the output, frozen, until its window closes. |

"Running" means that another process group is in the foreground. Windows cannot tell, so any live child counts there. Ending a terminal sends SIGHUP, then SIGKILL after half a second.

## Detached sessions

The editor process owns the PTYs, and that process survives detaching. Programs therefore keep running, and reattaching shows their current screen. Terminals do not survive the editor process. A restored session shows an empty buffer in their place.

Terminal output can contain secrets, so frozen text is never written to a session snapshot. Programs can set the clipboard with OSC 52, subject to the clipboard settings, but cannot read it.

## Engine

`ghostty-vt` wraps libghostty-vt, which owns the screen, scrollback, reflow, and key, mouse and paste encoding. `portable-pty` owns the child. Threads block on reading, writing and waiting; the editor drains a bounded channel within a time budget per tick, so a noisy program slows down instead of the editor.

Ghostty handles belong to one thread, while editor futures must be `Send`. The editor never changes threads, and `fragile` turns a violation of that into a panic instead of undefined behavior.

The dependency is behind the `terminal` Cargo feature, off by default. On macOS the crate's build script downloads a prebuilt library and checks it against a pinned SHA-256, so the first build needs a network connection. Linux and Windows builds compile the library and need Zig 0.17. CI and release jobs install it, and release binaries include the feature. A plain `cargo build` and the Nix package do not. Builds without the feature keep the commands and explain what is missing. If packaging proves too costly, `alacritty_terminal` can replace the engine behind `TerminalSession`.
