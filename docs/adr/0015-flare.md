# Let the user talk to the editor

- Status: Proposed
- Date: 2026-12-24

## Context

Red has more commands than anyone remembers, and a new user often does not know what a thing is called. Alt-x and F1 help those who can name it. Someone who wants "the terminal on the other side" needs the editor to understand that, do it, and say which key does it next time.

The agent could, but it starts slowly, reads the project, and lives in a pane of its own. This is about the editor, not the code.

## Decision

`Alt-g` opens Flare, a small layer over the editor. The user says what they want, and Flare answers, does it, or points at it. The code calls it `guide`.

### Steps are lines of text

The model streams plain text. A line that starts with `>` is a step, such as `>do window.move_to_right w3`, and runs when the line is complete. A request is one model turn, where a tool call needs two. Codex and Claude Code only have to stream text, so neither needs an MCP server, tools or permissions.

### Red's own commands

Steps are entries of the Alt-x table, with the shortcuts that are really bound. The model writes `{key:window.balance}` and Red fills in the key. Other text that looks like a shortcut is removed if nothing is bound to it.

Each built-in command declares its `Effect`, and a new one does not compile without it. Windows, focus, display, cursor and text change at once. Saving, deleting, quitting, installing and everything from a plugin asks first with `ui::Confirmation`. So does a link that leaves the editor or leads to another computer. Closing a window asks only while a program runs in it. An answer counts only for the question it was given to, and if one approved command fails, the rest do not run.

A question starts with the most serious command, then lists every step in order, and can be accepted only after all of it was on the screen. It waits until the user's line in the layer is empty and they have paused. A key that was already down never answers. Pasted text arrives as quick keys in some terminals, so where no letter is offered, Enter counts only a moment after the selection moved, and the dialog says "Press Enter again". Every other dialog takes a quick arrow and Enter at once. If a file got new unsaved changes since the question was asked, accepting asks again instead. What discards something, and what a plugin does, has no letter: the user moves to it and presses Enter. The menu of commands is not opened filtered to a command that would have to ask.

An answer has at most 20 steps and opens at most three terminals.

If Red cannot read a step or does not know its command, and nothing came of the answer yet, it tells the model what was wrong and asks once more. The user only waits a little longer. A second failure is shown.

Any step that did not work holds back the changes after it, whatever its command. Otherwise "comment out `parse`" would edit whatever is under the cursor when `parse` was not found, and a move to a window that does not exist would edit the wrong file. Only a step that found everything as asked, such as wrapping that is on already, lets the next one go on. A command that moves the focus or the cursor declares that as its `Effect`, and counts as done only if the place changed. An edit after the focus went to a pane without a file has to name its window. When a question holds several steps, each acts where the one before it went. A command that returns an error is a failed step too, never an error of the main loop.

A place in the text counts only for the text that it was found in. If the length of a definition may have changed, Red looks the name up again. If someone else moved the cursor or changed the text between two steps or while a question was open, edits there stop until a step goes to a place again. `u` returns to the line that the user left, wherever it is now, and leaves the cursor alone if that is not certain. The model hears no line numbers from Red, because the next edit makes them wrong.

While a step waits for a language server, an agent can edit the same file. The step is over when its own request is answered, and only the edit of that request counts as its work. Everything else stays out of what `u` takes back.

When a step opens a menu, edits after it are withheld too, because the file or the place is the user's choice. The same goes for a menu of places that has nothing to choose. After a step that only shows a message, the next one runs. A formatter that finds nothing to change has done its work.

While the user works in the editor, the remaining steps wait until they are back in the layer. Searches through the project run in the background and end after ten seconds.

### One key takes it back

`u` undoes everything the last request did: layout, focus, display and text. Text goes back through the undo history of its buffer. What the user was typing becomes an undo step of its own first, so it is never taken back with it. `u` is not offered once the user has changed that text, after something that lasts, or when the request and then the user changed the splits. It closes only what the request opened.

In a running answer, `u` stops it and takes back its steps. It is offered there once the answer has done something, while the line is empty, no step waits for a late result and no question is due. Otherwise it is a letter. A letter that may become an undo holds back the next step until it is certain that no word follows, so that nothing starts which the undo would miss.

Red writes the lines with the check marks after comparing the editor before and after. A model writes its sentence before it can know the result.

### What it sees

The windows with their kind, position and size, the focus, the mode, the commands and shortcuts with their titles and descriptions, also those of plugins, a fixed list of harmless settings, file names, the name of the shell, and the names of the user's terminals, such as `@shell`. A terminal is named after its program and never after an assignment before it, as in `TOKEN=… npm start`. If red cannot tell which word is the program, the name is `@terminal`. File names that can be secret follow `allow_sensitive_paths`. Not file contents, titles of dialogs, terminal output or titles, full paths, the environment, or other settings. When the user names a function, Red searches for it and the model learns only the line and the file name. Red's own messages can contain paths, so they are shown to the user, and the model hears only that the step did not happen.

### Its own process

The model runs in a process of its own with no tools, no project instructions, a private directory that holds at most Red's own instructions, and nothing saved. It uses the agent the user configured, with the middle family of its models: Sonnet or Sol. Smaller ones made up commands too often. The code names only the family, so it follows new versions. `flare_model` chooses another one. A model that does not exist is an error and never replaced quietly, because the user would not notice a typo. It starts when the layer opens, is replaced after 12 requests, and ends ten minutes after the layer was closed. `disable_ai` turns it off.

### The light

Flare is one warm light instead of a box: it wakes at the cursor, travels to what changed, and cools down. It shows where in the editor something happened. It never delays a command, tints text without covering it, and paints nothing while nothing moves. A key ends any animation. Questions that ask for consent stay plain. With `[agent] reduced_motion` only the colors remain.

## Limits

Flare writes no text or code, and it neither types into a terminal nor reads one. For that it offers to continue in the agent window, and the conversation goes along as a draft. Sending a message that mentions a terminal lets the agent read it. So only the request that is handed over keeps its mentions, and earlier ones lose their `@`.

Plugins cannot say what their commands change, so even harmless ones ask.

The layer needs 22 columns and 7 rows. On a smaller screen it does not open.

## Alternatives

Simulated keys would act differently with every keymap and mode. Tool calls need a second model turn before the user sees anything. A help page answers, but leaves the work to the user.
