# Agent workflow and safety

The Agent pane supports Codex, Claude Code and oh-my-pi. Choose the provider at startup.
The models and conversation history belong to that provider. They use the same
Red editor tools and save decisions.

## oh-my-pi

Install oh-my-pi 19.8.16 or newer. Sign in and try it for one launch.

```sh
omp
red --agent-check --strict -c agent.backend=omp
red -c agent.backend=omp
```

To keep this choice, add the following settings to your Red `config.toml`
and restart Red.

```toml
[agent]
backend = "omp"
# omp_command = "/absolute/path/to/omp"
```

`red --agent-check` checks the selected executable and version offline.
Sign in by running `omp` and `/login`. Red starts `omp --mode rpc` and
registers its editor tools on that process. oh-my-pi keeps its own tools and
settings. Prefer the editor tools when a change should stay in Red's undo
history. Native writes see saved files and sit outside that history.

The first oh-my-pi session in a workspace asks you to trust that workspace. Red remembers the answer separately from Codex. Declining sends no prompt, and oh-my-pi is not started with the project's configuration before you accept.
Native tools then follow your own oh-my-pi approval settings. The oh-my-pi default, `yolo`, runs commands without asking. When oh-my-pi does ask, Red shows its dialog. Allow once runs that call. Decline stops it. Commands show in Follow.
Red's editor tools stay allowed, including when oh-my-pi would otherwise ask before `list_files`.
Commands in [Red's terminals](#commands-in-reds-terminals) follow
[the same settings](#oh-my-pis-approval-settings).

Inline assist and generated Git commit messages still use Codex. Flare uses
oh-my-pi when that is the configured backend.

## Claude Code

Install Claude Code 2.1.322 or newer. Sign in and try it for one launch.

```sh
claude auth login
red --agent-check --strict -c agent.backend=claude
red -c agent.backend=claude
```

To keep this choice, add the following settings to your Red `config.toml`
and restart Red.

```toml
[agent]
backend = "claude"
# claude_command = "/absolute/path/to/claude"
# flare_model = "haiku"
```

`flare_model` is the model that [Flare](GETTING_STARTED.md#asking-the-editor) asks. The Agent
pane does not use it.

`red --agent-check` checks the selected executable and version offline. Use
`claude auth status` if a prompt fails to sign in. Red uses the CLI's login
or inherited API credentials. Claude Code loads its usual settings,
tools, hooks, and MCP servers. Configure these in Claude Code. Red passes
through Claude's tool questions and does not set a permission mode. When
a project needs trust, Claude opens its own setup screen in the terminal.
Declining stops the session before Red sends the prompt. The worktrees of a
repository share the trust of its main checkout.

Follow shows edits made through Red. Native tools see saved files, and
their changes are outside Red's undo history. Save pending changes before
running tests. Expand Activity to see command results.

- Press `Space A` or use `:Agent` to send a prompt. Use `:AgentModel` or
  `Alt-m` to choose a model and reasoning effort for this conversation.
- For edits through Red in a buffer with unsaved work, you can
  apply the edit without saving, apply and save, or decline it.
- Use `Ctrl-C` to stop. You can retry a refused stop. If Claude exits and
  reconnects, `:AgentRecover` shows choices for an interrupted reply.
  `:AgentSendQueued` sends held prompts.
- `:AgentSessions` searches Red-created Claude conversations in this
  workspace. `Alt-p` previews the last exchange. Red leaves other Claude
  conversations and your Codex archive separate.

Inline assist and generated Git commit messages still use Codex. The
`command`, `args`, `env`, `native_codex`, `enabled_mcp_servers` and
`enabled_codex_features` agent settings apply to Codex only. The full pane
works without Codex installed. See [ADR 0011](adr/0011-claude-code-agent.md)
for the protocol, history limits and safety decisions.

## Codex

Red launches the installed Codex CLI as an app-server and speaks its JSONL
protocol directly. There is no ACP client, adapter, or companion executable.
Starting with Red 0.14.0, the pane defaults to **Native** Codex.
Read [Choosing execution access](#choosing-execution-access) before trusting
a project or to keep using editor tools only.

### Prerequisites

Install Codex CLI 0.144.1 or newer and authenticate it:

```shell
codex login
red --agent-check --strict
```

The check is offline. It locates `codex`, reads `codex --version`, and reports
whether the installed version supports Red's app-server contract.
For direct native Codex packages from 0.175.0 onward, Red also looks for
the matching `codex-code-mode-host` companion. Install the full distribution
if it is missing. Wrapper scripts locate their own resources, so passing the
offline check cannot guarantee their tools will start. Authentication is
verified by `account/read` when the first session starts.

## Inline assist

`Space i` is the limited-blast-radius path for code changes, explanations, and
inline reviews. In
Normal mode its target is the enclosing function when syntax information is
available, otherwise the current line. The popup identifies the chosen range.
In Visual and Visual-line mode its target is exactly the selection. Visual-block mode is intentionally
unsupported. The popup prefers the space below the target and moves above it
when needed. It remains inside the editor split where the request started and
avoids the rendered target when space permits. For a function that fills the
viewport, the popup remains usable near its source anchor. Long prompts use the
Agent composer's word-aware wrapping and grow to six rows; after that the prompt
scrolls internally to keep the cursor visible. Up/Down move through visual rows,
and clicking prompt text places the cursor there. Wrapping and resizing never
change the submitted text.

Each invocation starts an ephemeral Codex thread with a read-only sandbox, no
native tools, four bounded project-reading tools, and four submission tools.
`list_files`, `search_files`, and `read_file` inspect the same workspace without
opening files or moving focus. Unsaved buffers take precedence over disk.
`read_git_diff` compares one tracked file at `HEAD` with its current buffer,
including unsaved changes. The response identifies the exact base commit.
Reading more context does not expand the editable target. File reads are limited
to 200 lines and 32 KiB per response, and files larger than 512 KiB are omitted.
Results report truncation.
Ignored, binary, symlinked, and out-of-workspace files are excluded. Secret-like
filenames are excluded by default and can be included explicitly with
`[agent] allow_sensitive_paths = true`.
On platforms without the safe on-disk reader, open-buffer reads remain available
and other disk reads fail closed.

`submit_comments` leaves annotations
without editing code; `submit_replacement` submits a complete replacement and
optional annotations about the resulting code. `request_agent` returns an
actionable broader-scope result without editing code or replacing earlier
annotations. Exactly one submission is
accepted per turn. Comment ranges are one-based and inclusive, relative to the
supplied target or replacement, and cannot escape it. Codex cannot choose a
file. Red supplies the immutable target plus at most 20 surrounding
lines on either side and a bounded recap of the current Agent conversation
when it belongs to the same workspace. Current buffer contents remain
authoritative. Red rejects disallowed sensitive, ignored, out-of-workspace, and binary
contexts, and accepts at most a 128 KiB complete replacement, 16 comments per
result, and 4 KiB of plain text per comment. An empty comment list is a valid
no-findings result. Follow-up
refinements reuse that ephemeral thread while its job remains available.

### Wider same-file proposals

An invocation started from a cursor may use `propose_expanded_replacement`
when a local refactor needs a larger range in the same file. An explicit visual
selection remains exact, including after continuation or recovery. The proposal
must contain and extend the original target, identify the editor revision, and
include the exact original text. It cannot choose another file. Red verifies
the source and retains at most 64 KiB of original text and a 128 KiB replacement.

A wider proposal is never applied automatically, even with its popup open.
The source marker says **Review wider edit**. Enter or `v` opens the full diff,
with the original target, proposed range, and reason. `a` in that review
approves one unsaved, undoable editor transaction. Enter does not approve. `d` in the review or result popup
declines the proposal; Esc hides it. Both keep the discussion in InlineHistory.
Changed source disables approval and requires a recheck. Rechecking an
unapproved proposal starts from the original target, not the proposed range.
Pending proposals survive normal recovery, but must still pass exact-source
checks and explicit review. Multi-file work continues through Agent.
The review renders explanatory Markdown separately from the exact source diff.
Added and removed rows use Red's Git diff colors; code uses the file's installed
language highlighter. The applied-change view uses the same rendering, including
verbatim indentation and readable wrapping in narrow windows.

### Applying inline results

Before applying a response, Red verifies the active buffer identity, revision,
range, and original text. A stale response fails without changing the buffer.
By default, a code-changing result confined to the exact requested target
applies immediately when its original popup is still in the foreground. Set
`[agent] auto_apply_inline_edits = false` to require review for those results.
Background, stale, and wider-scope results always wait for review. Enter opens a
staged diff; `a` applies that reviewed request, `d` declines it, and Esc returns
or hides it. Enter in the diff does not apply it. Successful output is applied
only after a completed turn and full validation.
Code changes use one agent-attributed editor transaction and are deliberately
not saved. Comment-only results do not alter dirty state or text undo history.
After a code edit, Red retains an editor-generated **Applied** summary even when
the assistant supplied no comments. It shows the number of changed locations and
whether the buffer is unsaved. Click it, use `Space v`, or open the request in
InlineHistory to see that edit's exact before/after diff. `[` and `]` move between
changed locations while the retained source still matches. `u` undoes the edit
only when its transaction is still the latest change; later work is never silently
discarded. `Space x` hides the summary, and `p` in InlineHistory restores it.
Applying and declining also produce actionable bottom-line notices. Completed
edits remain available after recovery; no provider session is needed.

The result controls are Esc to close (Enter/`k` are compatibility aliases), `u` to undo the latest inline edit
and dismiss its comments (or just dismiss a comment-only result), `r` to
refine, `v` to read the full answer or applied diff, `p` to pin its annotations,
and `A` to prepare a full Agent
draft containing the latest request, source location, and earlier inline
discussion. Nothing is sent automatically; replacing an unsent Agent draft
requires confirmation and is undoable. Refinement replaces only that
invocation's visible annotation group. Earlier turns remain in Inline History.
Clicking away or pressing Esc closes an empty inline prompt immediately. If it
contains text, choose Delete (the default), Edit, or Save draft. Edit returns to
the same prompt; Delete affects only unsent text, not earlier results. Closing a
working popup still hides it without cancelling the job. A source-anchored activity marker shows
an animated working spinner, ready, or stopped status. Click it, or use `Space v` on its source line,
to reopen. `Ctrl-c` opens the same draft choices or cancels a running
request. Several requests can run independently. Explanations and comment-only
results appear automatically when their source still matches, without changing
source or focus. Proposed code edits completed while hidden are retained as
**ready**; reopen, use Enter or `v` to inspect, and `a` in the diff to apply. Changed source disables application and offers a
fresh recheck or Agent handoff. Kept comments remain until hidden or resolved.

`Space H` opens the unified bottom-docked InlineHistory panel. It includes
running jobs, ready edits, saved drafts, and completed discussions. Unsubmitted
drafts live for this editor session; submitted questions and completed results
use normal history recovery. `:InlineActivity` remains a compatibility alias
for `:InlineHistory`; there is no separate activity picker.

When a hidden request finishes, the bottom message line shows its outcome and
a clickable file/range. Click that location, press `Space N` in normal mode,
or run `:InlineLast` to reopen it. The notice lasts 12 seconds once shown; the shortcut
still opens the latest completion afterward. Existing errors and command input
take precedence. Notifications never move focus or apply a proposed edit.

Use `Space ] c` and `Space [ c` to navigate comments across the file,
`Space v` to read the full message, `Space x` to dismiss
one, and `Space X` to clear the current buffer. Overlapping annotations are
retained and collapsed into a group. `‹ 2/4 ›` means the second of four
overlapping items is current, not a progress count; `✓ Done` is that request's
completion status. Click `‹` / `›`, or use `[ i` / `] i`, to cycle
only that group. Click the count to choose from the group's titles. Clicking
ordinary card text focuses a compact action view; Enter expands it and Esc
returns to the editor. Left/Right or `h`/`l` cycle that location's items in the
focused card, full viewer, or result popup; `[` / `]` remain aliases. These keys
remain ordinary text/cursor input while composing a reply. `i` asks a new inline
question about that exact comment, `A` asks Agent, `r` refines its discussion,
`x` dismisses the comment, and `d` resolves its discussion. Each pane remembers
its current item separately, highlights its card and connector, and advances
to the next overlapping item after dismissal. Hovering does not change it.
Opening an item from History makes its annotations current. Comments
follow edits above them and are marked outdated when their referenced source
changes. They are never written into source files. Hiding or clearing comments
does not delete the question or answer.

### Inline history

Run `:InlineHistory` or press `Space H` for retained questions, answers, edits,
and outcomes. The panel starts with the workspace; `w` switches to the current
file. Running jobs and ready edits come first, with live status and answer
updates. Rows include their file/range and a source snippet. `j`/`k` or the
mouse previews items, `l` expands earlier turns, `h` collapses them, and `/`
fuzzy-searches their text. Enter reopens the conversation or draft; `g` keeps
the selected source location without opening a dialog. Esc restores the original
location and comment visibility. Browsing never applies an edit.
The embedded detail pane renders Markdown, syntax-highlighted source, and the
same colored diffs as the full review popup. `v` cycles Conversation, Reviewed
code, Before, Compare, and Changes. Applied/unsaved/source-state labels use
semantic colors. Click the underlined workspace-relative location (or use `g`)
to jump to its tracked range; detached ranges are not presented as live links.
File references in the answer are also clickable. The mouse wheel scrolls the
detail under the pointer, while `j`/`k` continue browsing requests. Narrow panes
show one selected request and its position in the list, leaving room for details.
The conversation view also lists successful context reads, including editor
revisions and Git base commits, so the answer's sources are inspectable.

Press `p` to pin the previewed turn's annotations and return to
the source. This also reopens a resolved discussion. It restores only annotations,
never reruns the agent or reapplies a code edit. Changed source is marked outdated;
deleted or ambiguous ranges remain in history. The displayed turn is remembered
across normal recovery, including when you choose an older answer.

In an inline prompt, Ctrl-P/Ctrl-N recall submitted prompts from this
workspace. Moving forward past the newest entry restores the unsent draft.
Prompt recall uses retained inline history and survives normal session recovery.

“Continue in Agent” explicitly reveals the conversation pane, leaves the editor
in normal mode, and loads a reviewable draft. A saved hidden pane or editor zoom
does not block it. Replacing an unsent Agent draft still requires confirmation;
nothing is submitted automatically.

When that draft is sent, its `Red inline history reference` links the Agent turn
back to the original inline request. Keep that reference line if you edit the
draft. `Space H` then shows the turn's actual editor writes grouped by file,
with saved/unsaved or changed-since status and clickable locations. Enter opens
the retained, syntax-colored review: `[` / `]` move between changed locations,
and `f` / `F` move between files. The Changes view shows all retained diffs.
Each affected open file gets a change marker; `Space x` or `Space X` hides it,
and History `p` restores it without applying anything. A completion notification
and `Space N` reopen the review even after navigating away.

These receipts compare the exact text before and after Agent editor-tool writes,
not the whole Git diff. Consecutive writes may be combined; interleaved user
edits remain separate. Agent writes retain their existing save-to-disk behavior.
Cancellation or failure does not roll back already-applied writes, and the
receipt says so. Historical review never applies, saves, or bulk-undoes files.

Within history, `v` cycles through the conversation, reviewed source, before-edit
source, and a reviewed/current comparison. `Ctrl-d`/`Ctrl-u` or Page Down/Up
scroll the detail. `r` continues the selected discussion, while `R` prepares a
recheck against current source. Existing running or ready jobs are reopened;
otherwise a new ephemeral provider thread uses bounded recovered conversation
context and the usual fresh-target guards.
Detached source must be selected again explicitly in the editor.

`d` toggles resolved state. `D` asks before forgetting the whole conversation.
`:InlineHistoryExport path.json` writes a new local JSON export without
overwriting an existing file. Exports contain prompts and reviewed source;
treat them as private workspace data.

History belongs to the editor core and is included in normal recovery snapshots.
Set top-level `persist_inline_history = false` to keep it in memory only. Pending
requests become cancelled on recovery; ready results remain available for
inspection and guarded application. Red never pretends an ephemeral provider
thread survived a restart. The store is bounded to 32 MiB and refuses new turns
before silently dropping old ones. Large repeated annotation source snapshots
are content-addressed. User-visible assistant prose is retained up to 64 KiB
per turn, with an explicit truncation marker.

Each turn and each comment has its own tracked source location. History labels
source as unchanged, changed, or detached; unchanged means matching source text,
not that an old answer is semantically guaranteed correct. Deleted or ambiguous
targets remain readable in history without an arrow on unrelated code.

To use a Codex executable outside `PATH`:

```toml
[agent]
command = "/path/to/codex"
```

## Lifecycle

In the Agent prompt and conversation footer, Enter sends. Alt+Enter,
Shift+Enter, and Ctrl+J insert a newline; Ctrl+Enter remains a send alias.
See [keyboard compatibility](KEYBOARD.md) if a terminal does not report a
modified Enter distinctly.

The docked composer starts with three input rows and grows with its wrapped
draft, up to roughly 70% of the Agent pane. Longer drafts scroll within that
space. It shrinks again when text is removed or sent, and short panes always
retain room for the conversation.

In Insert mode, Up and Down continue to move through a multiline draft. Up on
the first visual row recalls an older prompt; once history browsing starts,
Up/Down step through the persisted prompt MRU and Down past the newest entry
restores the exact unsent draft and cursor. `Ctrl-r` opens an empty, editable
`Search prompts:` field for incremental substring search over the same history.
Matching prompts appear separately below the query. Type to narrow, press
`Ctrl-r` again for an older match, and press Enter to load the match for editing
without sending it. Escape or `Ctrl-g` cancels and leaves the draft unchanged.
Normal-mode `Ctrl-r` remains redo, while `/` and `?` keep searching only within
the current prompt.

Open a workspace, press `Space A` (or run `:Agent`), type a request, and press
Enter. Red lazily starts `codex app-server --stdio`, initializes the connection,
checks the account, starts a persisted thread, and submits turns with
`turn/start`. Follow-up text and the busy indicator render before dispatch;
follow-ups submitted during an active turn appear immediately and remain queued
in FIFO order. Assistant deltas stream into the conversation footer. `Ctrl-c`
interrupts the active turn with `turn/interrupt` and keeps the same Codex
thread, so the next prompt continues the conversation with its full context. A
prompt sent while the interrupt is still settling waits for the interrupted
turn to end instead of racing it; if the app-server stops first, those
messages come back to the pane as paused follow-ups. Queued follow-ups pause after a stopped or
failed turn; the pane status shows how many are held, `:AgentSendQueued`
resumes them, and `:AgentDiscardQueued` drops them. A message sent while Codex
cannot start is held the same way: it stays visible in the pane, and the Retry
action or `:AgentSendQueued` sends it once Codex is available. A message typed
while a selected session is reconnecting goes to that session once it opens; if
it fails to open, the message is held for the current conversation instead of
being sent there. While a turn is in flight,
the `agent_activity` statusline field (on the right by default) shows
`agent working`, `agent following`, or `agent stopping`, plus any queued count,
and it disappears when the agent is idle. A turn that finishes while the pane is
hidden prints `Agent finished · Space A to view`. Queued follow-ups are drawn as
dimmed `You · queued` cards until they are sent. `Space A` always lands in the
composer's Insert mode, even if you left it in Normal mode.

The pane docks on the left. When the file tree is open too, the tree keeps the
outer edge and the pane sits between it and the editor. With the pane focused,
`Ctrl-w L` moves it to the right and `Ctrl-w H` back; Red remembers the side for
each workspace, and `:panel-layout-reset agent-conversation` returns it to the
left.

The pane sizes itself to the terminal: it takes at most 45% of the width (and
never less than 32 columns), so the editor keeps room to work. On a terminal too
narrow for a 32-column pane beside a 40-column editor, the pane stops docking.
It covers the whole screen while you are in it, and `Esc` back to the editor
gives the editor the full width again; `Space A` brings the pane back. A width
you set by dragging or resizing the pane is kept as long as the editor keeps 40
columns.

`Tab` or `Shift-Tab` switches between the composer and transcript, preserving
the draft, composer editing mode, and transcript reading position. Switching
away from an unfinished transcript search cancels it and restores its starting
position. In transcript Normal mode, `]l` jumps to the next link and `[l` to the
previous one, wrapping at the ends. Enter opens the link under the cursor.

`Alt-s` (also listed under the composer as **Alt-s sessions**) and
`:AgentSessions` open a picker inside the same pane. Its search field replaces
the conversation composer, and matching sessions appear newest first. The tabs
under the search field choose the scope: **Red** lists Red sessions from this
workspace, **This workspace** every Codex session started here, and **All
Codex** every interactive Codex session. Press `Tab` or `Shift-Tab`, press
`Alt-s` again, or click a tab to switch. Claude Code has only its Red sessions
and oh-my-pi only the sessions of this workspace, so each shows a single tab.
Typing matches session titles and first
prompts right away, then searches conversation text, which Codex takes longer
to do. Move between sessions with the arrow keys or `Ctrl-j` / `Ctrl-k`, press
`Alt-p` to peek at the latest exchange, and press `Enter` to continue the
selected conversation: a Red session from this workspace resumes in place, and
any other session continues in a new thread with its recent history. `Esc` or
`Ctrl-c` returns to the conversation with its transcript position and unsent
draft restored. Red identifies its conversations
by their thread source or persisted originator, even when Codex's CLI labels the
underlying app-server session as VS Code.
Sessions with an unknown or older editor-tool contract continue in a fresh Red
thread with their user and assistant history, so subsequent turns use the current
editor tools.

In the conversation transcript's Normal mode, `[p` jumps backward to a user
prompt and `]p` jumps forward. From an answer, the first backward jump returns
to that turn's prompt; repeating it visits earlier prompts. Jumps reveal the
prompt card, update its accent, and pause automatic scrolling without changing
the composer draft. `G` returns to the latest output and resumes following it.

When a question has scrolled out of view, the top line of the transcript shows it
for as long as its answer is at the top, together with the key that goes to the
start of that answer. `Alt-u` goes there: the answer's first line, including the
agent's activity, appears right below the question. Pressing it again visits the
answer before. The text then stays where it is while more output arrives. `Alt-d`
returns to the latest output and follows it again. Both keys work from the
composer and from the transcript, and leave the focus and the draft alone.

While there is text below, a label on the last line says "Jump to bottom", or
"New output" if the answer has grown since you scrolled up. Click it to do the
same as `Alt-d`; click the question to go to the start of its answer. Queued
messages are not treated as questions, and small windows leave out the question
or shorten the label.

The commands are `TextPanelAnswerStart` and `TextPanelLatestOutput`. To use other
keys, bind them in `[keys.normal]`; the labels show the keys that are bound. Choose
keys that type no text, such as function keys or keys with Ctrl or Alt. Letters and
key sequences keep their meaning in the composer, so the labels leave them out.
A key you choose wins over the pane's own shortcuts, such as Alt-f for Follow:

```toml
[keys.normal]
"Ctrl-Up" = "TextPanelAnswerStart"
"F8" = "TextPanelLatestOutput"
```

While a turn runs, the status row names the current operation and shows elapsed
time, with a blank row separating it from the transcript. Assistant messages
stream without repeated role headings. Tool calls are grouped into one compact
`Activity · N actions · N issues` disclosure per turn. On completion, that
summary stays above the final answer and shows an issue count instead of full
tool errors. A quiet `Worked for …` footer appears below the answer. Errors that
stop the request still appear separately. Click a summary (or move to it with
`[l` / `]l` and press Enter) to expand that turn's five most recent actions.
Select **View all details** to inspect full paths and bounded error text.
`:AgentActivity` toggles the latest turn.
**New** starts a fresh Codex session and focuses the pane composer directly,
without opening another ask popup. Details are
bounded and retained for the current conversation view; restored conversations
may contain only their saved summaries. Editor tool summaries omit file
contents. Native command output can include them. Scrolling back pauses
automatic tail-following.

`/` searches forward through visible prompt and answer text; `?` searches
backward. Search is literal and case-sensitive, previews matches as you type,
and shows a result count. Enter keeps the result, while Escape cancels an
unfinished search and restores its starting position. `n` repeats the search
direction and `N` reverses it, wrapping at the ends. After a completed search,
Escape hides its highlights; `n` or `N` brings them back. Transcript search is
independent of the composer's draft and prompt-local search.

Press `m` in transcript Normal mode for the selected turn's actions: copy its
prompt, copy its answer, or reuse the prompt in the composer. Reuse only loads
text for editing; it never submits. If an unsent draft would be replaced, Red
asks first and defaults to keeping it. An approved replacement is one undoable
composer edit, so Escape followed by `u` restores the previous draft. `y` copies
the selected turn's answer; `Y` still copies the whole conversation.

With a transcript selection (`v`, `V`, or a mouse drag), `y` copies and keeps
your reading position. Enter copies the same selection, returns to the latest
output, resumes tail-following, and focuses the composer without changing or
sending its draft. A mouse drag also copies as soon as you release the button and
leaves the selection in place; set `clipboard.copy_on_select = false` to turn that
off.

A notice such as "Copied 3 lines" appears at the right end of the separator above
the composer, or of the status line while the agent is working. It goes away after three
seconds, or at a key press once it has been visible for one second. If a copy
fails, the notice gives the reason instead; a reason too long for the pane is also
shown in full on the message row.

If Codex cannot start, Red preserves the prompt and offers a retry action.
Install or update Codex, run `codex login`, then retry without retyping.

The app-server process is owned by the detachable editor core, so disconnecting
and reattaching does not intentionally replace a healthy process.

Red snapshots the Codex thread ID together with a structured, clean projection
of the model-visible user and assistant messages. After an owner or machine
restart, Red starts a replacement app-server and calls `thread/resume`; the
composer stays open and a message typed meanwhile is sent once the thread is
back. The returned turns reconcile the panel to
the history Codex actually loaded; Red's projection keeps injected editor
context out of the visible user message. If the persisted thread is missing or
cannot be loaded, Red marks the transcript as archived and makes the next prompt
start a new thread with bounded recovered context instead of pretending the old
session is live.

Quitting Red does not end the conversation. Each workspace keeps its latest
Agent conversation under `~/.config/red/agent/conversations/`, and the next
normal launch in that workspace continues the same Codex thread: the pane shows
"↺ Picked up where you left off 2 hours ago" and the thread resumes when the
pane opens or the first message is sent, so a launch that never uses the agent
never starts Codex. `:AgentNew` forgets the saved conversation. If the thread
cannot be resumed, for example after a Codex upgrade that changes Red's tools,
the next message starts a new thread seeded with the recent transcript.

Only one Red at a time drives a workspace's conversation. The first editor to
use it holds an operating-system lock on it until it exits; a second Red opened
in the same workspace, including one started with `--resume`, starts its own
thread, says so in the status line, and never saves that thread over the first
editor's conversation, even after the first editor exits. The operating system
releases the lock when its editor exits or crashes, so the next launch resumes.

If Codex stops in the middle of a reply, Red keeps everything that streamed so
far, adds a notice to the transcript, and resumes the thread in the background,
but sends nothing else on its own: queued follow-ups wait. The notice offers
**Retry the message**, **Ask Codex to continue where it stopped**, and **Leave it
here** (press Tab, then `]l` to reach a choice and Enter to pick it, or run
`:AgentRecover` or `Space A` for a picker). Typing a new message also moves on. Edits the
interrupted turn already made stay applied, and both Retry and Continue tell
Codex so. A turn that fails on its own while Codex keeps running (an error, or a
stop you did not ask for) offers the same three choices under its error. A
crash while the agent is idle resumes quietly. A message Red had not yet handed
to Codex is not treated as cut off: it is sent once the thread is back, or
waits with the queue if you had pressed Stop.

## Images

In Insert mode, `Ctrl-v` attaches the picture on the clipboard, both in the first
prompt and in the docked composer. Pasting the path of an image file, or dropping
the file on terminals that paste its path, attaches that file. PNG, JPEG and GIF
work. Any other paste stays text.

The draft names each picture, such as `[Image #1]`, and shows it above the text.
The text decides what is sent: write around the names, move or repeat them, or
delete one to remove its picture. Deleting any character of a name deletes all of
it. Terminals that can't draw pictures, and `markdown_images = "off"`, show one
line with the file names and sizes.

Red saves pictures from the clipboard in `agent-images` in its configuration
directory. Pasting another one removes those older than 30 days, except pictures
attached in the current session. Prompt history keeps the text of a message, not
its pictures. A file that you attach by its path stays where
it is. Codex reads the files itself. For Claude and oh-my-pi, Red sends the picture,
and scales down one that is longer than 2,000 pixels. Several large pictures are
scaled down further to fit into one message, and the message names any that still
find no room.

A large screenshot takes a moment to arrive. Red goes on meanwhile, and what you
type waits, so it lands behind the picture and `Enter` sends both.

The conversation shows a picture below the text that names it:

- pictures you sent
- image files that the agent opened, or that Codex made
- local image files, such as `shots/login.png`, that a reply shows with Markdown

Red never loads a picture from the web, and shows its description instead. The
same goes for a missing file, and for terminals that can't draw pictures.
Searching, selecting and copying use only the text. A resumed conversation shows
its pictures again for as long as the files exist.

`Ctrl-v` reads the clipboard of the computer that runs Red, so it can't reach
your local clipboard over SSH or in a session started with `--detach`. Attach a
file by its path there.

## Followed editing

### Choosing execution access

**Native** is the default for the Codex pane (`agent.native_codex = true`).
Red asks you to trust the workspace before its first Native session and
remembers your approval locally. Cancel leaves the prompt unsent. Codex
may also persist trust for the Git repository, including related worktrees.

**Check your Codex policy before approving.** Native sessions inherit the
installed Codex sandbox and approval settings, including managed restrictions.
A permitted command can run without asking, read files excluded by Red's
tools or change files on disk. If Codex requests approval for a command or
patch, you can allow it once or decline. Decline is the default. Red declines
unsupported grants.

To disable native commands and patches, run `red -c agent.native_codex=false`
for one launch, or add this to your Red user configuration and restart.

```toml
[agent]
native_codex = false
```

Editor-only sessions use a read-only Codex sandbox, no execution environments
and `approvalPolicy = "never"`. Red's own tools can still write files under
the editor's revision and save rules. Editor-only and Native sessions keep
separate conversation files. To return to a workspace conversation from
Red 0.13.1, launch in editor-only mode.
Inline assist and commit messages stay restricted. The Claude Code pane
uses [Claude Code’s own settings](#claude-code).

**Save before running tests.** A command such as `cargo test` sees the
saved workspace. Check the exit status above the reply and expand Activity
for bounded output. Background commands can outlive a turn and stop
reporting output. Native disk writes bypass Red's unsaved-buffer decisions,
Follow, Changes and undo history. Review external changes before saving.

Both Codex modes keep these limits.

- Red enables only MCP servers listed in `agent.enabled_mcp_servers`.
- Apps, connectors, plugins, remote plugins, skill MCP dependency installation
  and orchestrator MCP require explicit `agent.enabled_codex_features` grants.
- Notifications are disabled. Hooks are disabled unless managed Codex policy
  requires them. In that case Codex may also load trusted user, workspace
  or plugin hooks.

Red provides the following tools in both Codex modes.

| Tool | Behavior |
| --- | --- |
| `plugin_help` | Finds version-matched Lua API descriptions, workflow guides, and source and test examples. |
| `plugin_check` | Checks a workspace plugin with current buffer revisions and optionally runs its tests in a disposable worker. |
| `plugin_command` | Lists and invokes explicitly granted read-only Lua commands against a filtered snapshot. See the [plugin guide](PLUGIN_SYSTEM.md#skills-and-agent-access). |
| `list_files` | Lists sorted workspace files in pages of up to 4,096 while respecting ignore and sensitive-path policy; `next_offset` continues the walk result. |
| `search_files` | Searches bounded text content, reports truncation, and returns at most 200 matches. |
| `read_file` | Reads an authoritative Red-buffer page of up to 1,000 lines and 256 KiB, using one-based file line numbers and returning its revision and `next_line`. Any valid page may start a fresh read without `expected_revision`; continuations that must share one snapshot pass the first page's revision and restart if it changes. A single line over 256 KiB returns an explicit error rather than partial source. |
| `write_file` | Replaces revision-checked contents through Red, creates missing parent directories, and saves the buffer. |
| `create_directory` | Creates a workspace directory and missing parents; an existing directory is a successful no-op. |
| `get_editor_state` | Returns bounded active-file, cursor, selection, window, diagnostic, and current-annotation state. |
| `open_file` | Opens a safe workspace file in the requested split. |
| `select_text` | Creates a UTF-16-addressed editor selection. |
| `apply_edits` | Applies atomic, revision-checked UTF-16 edits, creates missing parent directories, and saves the buffer. Each edit names the exact text it replaces; if any differs, nothing is applied. |
| `add_annotations` | Adds up to 16 revision-checked source annotation cards without editing or saving the file. |
| `dismiss_annotations` | Hides visible annotation cards by stable ID without deleting source or conversation history. |
| `run_editor_action` | Runs an allow-listed navigation or LSP action, including annotation traversal and overlap cycling. |
| `lsp_status` | Reports a file's server, workspace, readiness, and negotiated capabilities without starting a server. |
| `lsp_diagnostics` | Reads paginated diagnostics for a file, open buffers, or known workspace reports; supports severity, source, code, and UTF-16 range filters. |
| `lsp_prepare_rename` | Checks rename eligibility at a revision-checked UTF-16 position when the server supports preparation. |
| `lsp_preview_rename` | Computes a semantic rename and returns affected files, a bounded diff, and an expiring edit-plan ID without changing text. |
| `lsp_apply_edit` | Applies a previously returned plan to buffers with agent attribution and per-file undo. **Never saves files.** |

### Language-server tools

Each saved conversation records the dynamic-tool contract version used to create
its app-server thread. After an upgrade changes that contract, Red keeps the old
transcript visible but does not resume it against an incompatible tool list; the
next message starts a new compatible session automatically.

Read the source with `read_file` before requesting diagnostics refresh or rename.
That opens the authoritative buffer and starts its configured language server.
Use `lsp_status` to distinguish `ready`, `starting`, `not_started`, `failed`, and
`unsupported`; retry requests after initialization rather than interpreting a
missing server as an empty result. Rename positions are zero-based UTF-16, and
`expected_revision` must match the preceding read. A server that supports rename
without `prepareRename` can still provide a rename preview.

`lsp_diagnostics` returns at most 100 items per page. File scope requires `path`;
other scopes require a null path. Optional `severity` is 1 (error), 2 (warning),
3 (information), or 4 (hint); `source`, `code`, and file-only `range` narrow the
results. Pass null for unused filters. Continue at `next_offset` with the returned
`generation` as `expected_generation`, restarting at offset 0 if reports or their
rebased positions change. Diagnostic messages and related information are bounded;
server-specific `data` remains internal and related paths obey agent access policy.

Workspace scope means known reports, not a scan or a complete project check.
Responses expose coverage, report receipt times, observed revisions, and freshness:
`provisional` for restored reports, `stale` after a known buffer change,
`unversioned` when exact server-version freshness cannot be proved, and
`not_received` before a report exists. An empty provisional or unversioned result
is not proof that compilation passed. Collection continues when diagnostic display
is disabled. Refresh uses document diagnostic pulls where supported; for push-only
servers, `wait_ms` can wait up to 20 seconds for a new report. A timeout is explicit.
The tool never saves a file to trigger compiler diagnostics.

Rename previews are scoped to the active agent turn and server instance, last at
most 120 seconds, and can be applied once. Changes to the source or affected open
buffers invalidate a plan; unopened targets are checked against pinned disk
snapshots before application. All targets must satisfy both the agent workspace
policy and the originating LSP workspace boundary. Symlinks, protected paths,
invalid edits, and file create/rename/delete operations are rejected before text
changes. At most four previews are retained, with 64 document operations and an
8 MiB source/prepared-content budget per request; displayed diffs are capped at
64 KiB and report truncation.

`lsp_apply_edit` changes buffers, preserves unrelated unsaved text, records one
undo transaction per changed file, and reports `saved: false`. Review or save the
changed buffers explicitly in Red. This differs from `apply_edits` and `write_file`,
which save. LSP tools do not move the cursor, open pickers, or use followed-edit
playback delays. Cancelling a turn cancels pending queries and prevents delayed
responses from applying changes. Code actions, formatting tools, general symbol
queries, and resource operations remain follow-up work; existing editor commands
are unchanged.

Agent annotations use zero-based, inclusive file line ranges. They share inline
assist's source anchors, overlap projection, stale-source indicator, cards, and
keyboard controls. The first added annotation becomes current. The
`annotations` object returned by `get_editor_state` reports the visible count
and the current card's stable ID, line range, message, provenance, and stale
state. `next_annotation` and `previous_annotation` walk the active file;
`next_overlapping_annotation` and `previous_overlapping_annotation` cycle the
cards at the current source location. Agent-created cards survive normal session
recovery with their IDs and tracked locations. They do not change buffer dirty
state, text revision, undo history, or files on disk.

Each item returned by `add_annotations` includes a canonical
`red://annotation/<uuid>` `href`. Agent responses can use that exact value as a
Markdown destination to connect explanatory prose to a particular card. Link
activation is resolved as a typed internal target: Red switches to the card's
live buffer, moves to its tracked source anchor, and opens the card. Dismissed
or otherwise unavailable annotations report a quiet status message and never
fall through to file-path or external-URL handling.

Tool paths must remain below the physical workspace root. Reads and writes
reject parent traversal, symlink components, special files, unsafe roots,
oversized content, stale revisions, and overlapping edits. Version-control
metadata (`.git`, `.hg`, `.jj`, `.svn`) is never read, listed, or searched.
Writes also refuse protected control paths such as Git hooks, `.red/`,
`red.toml`, and `.vscode/tasks.json` before any buffer changes. Secret-like
paths also require `[agent] allow_sensitive_paths = true`. Reads always see the latest
visible editor contents, including unsaved user changes.

Directory creation is confined to the same workspace and rejects ignored,
protected, symlinked, and non-directory paths. It creates at most 64 path
components, leaves existing directories untouched, and does not switch buffers.
On Unix, creation uses directory-relative, no-follow operations. Platforms
without that secure boundary return an explicit unsupported-operation error
when new directories are needed. Directory creation does not grant shell access,
and directories are not removed automatically if a later file save fails.

On Unix, content search uses descriptor-relative, nonblocking, no-follow reads
from the physical workspace root. It fails closed on symlinks and special files.
Content search is unavailable on platforms without that safe read boundary;
Codex must use `read_file` through Red instead.

### Watch and review

Click **Follow** in the Agent header or press Alt-f in the pane to preview
editor edits and the commands the agent runs. Follow is off by default and
never changes execution access. Set `follow_tool_calls = true` under `[agent]`
to start with Follow on.
The preview uses a separate viewport while the pane is focused. Detach or
return to the editor to see your own file. Explicit navigation requests such
as “open the definition” still move the real editor. Background reads stay
in Activity. No tool waits for the animation.

The diamond points to a changed line. A short sparkle marks creation on disk.
Use Alt-j and Alt-k in the preview to cycle changes in the file. Alt-q starts
a draft with the path and line and keeps an existing draft intact. At completion
the preview favors the first source file over tests, manifests and README
files. A new buffer revision invalidates the old preview. Set
`[agent] reduced_motion = true` to keep static markers without animation.

#### Watch commands

In builds with the `terminal` feature, a command that runs for more than a
moment appears in the same preview, in a terminal drawn from its output. Codex
output is live. Claude Code sends it when the command ends. Quick commands stay
in Activity. An edit takes the preview back, and a command that is still running
continues as a short note in the file's title.

The agent's own sandbox and approvals still apply: Red only shows the output, so
you cannot type into these commands or stop one from its terminal. Use Stop in
the Agent pane. At the end of a turn the edited file returns, except after a
failed command, which stays until the agent's next action.

| Key in the Agent pane | Action |
| --- | --- |
| Alt-t | Open the command as a terminal window, or show the latest one |
| Alt-q | Start a draft about the command |
| Alt-j, Alt-k | Step through error lines after a failure |

A click on the preview also opens the window, where you can move, search and
yank. `i` follows the output again.

The title mark pulses with output, new lines arrive tinted, and the diamond
moves to the first error it recognizes. A command that failed and then passes
gets a few sparks and its number of tries. The splits of agent terminals do the
same, with the command below the title when there is room. `reduced_motion` keeps
the facts without these effects. The preview can hold up to 1 MiB of a command's output
before you look at it and never saves it to a session.

#### Commands in Red's terminals

Agents can also run builds, tests and servers in a terminal that Red owns.
This needs the `terminal` feature and is not available on Windows.

- **Codex** commands stay in Codex's sandbox. Red asks before a command that
  Codex would ask about, and refuses one that your rules forbid. A command that
  needs to leave the sandbox still uses Codex's own shell and approval. This
  needs `native_codex = true`, and is off with managed Codex requirements.
- **Claude Code** commands run without a sandbox. Red asks once for each exact
  command and directory in a conversation, and follows your
  [`Bash` permission rules](#claude-codes-bash-rules).
- **oh-my-pi** commands run without a sandbox and follow your
  [oh-my-pi approval settings](#oh-my-pis-approval-settings).

When a command is too long for the question, a line says how much more there is.
You can allow it once you have scrolled to the end, and decline it at any time.

The agent names its terminals after their job, such as `tests` or `server`, and
uses them again. Each command starts on a clean page, with the earlier ones
above it when you scroll up, and a line below it says how it ended. It is a
shell of its own, so variables and `cd` do not carry over. A conversation keeps
up to four terminals and reuses the one idle longest.

With Follow on and the Agent pane in use, each new terminal opens in a split of
its own once its command has run for a moment. The first goes below your file and
the next ones share that space, so your file keeps its size. The focus stays in
the Agent pane. Closing a window keeps its terminal. It does not open by itself
again: later commands show in the preview, over your file, until you press Alt-t.
Without room for another split, a new terminal takes the window of one that has
finished, and Ctrl-w Tab shows that one again. While all of them are busy, the
command shows in the preview. Follow never covers a terminal that is running, that
you froze or control, or that is your own.

A long command keeps running while the agent works. Stopping the turn stops the
command it waits for. Servers left running are listed when the turn ends, and
Red asks before quitting over them.

Go to the latest terminal with Alt-t. Its title says who has control:

| Key in the terminal | Action |
| --- | --- |
| Ctrl-w Enter | Take control to type, or return it |
| Ctrl-w Tab | Show the conversation's next terminal in this window, or your next one in yours |
| Ctrl-w [ | Freeze the output to search and copy it |
| `[[`, `]]` | Move between the ends of commands |

The title has the same action as a button, lists the other terminals and links
to a server's local address. Click one to open it. When nothing runs, taking
control opens your own shell there, and returning control closes it. While you
have control, the agent cannot stop the terminal, but it can see everything on
it. Use a terminal of your own for anything it should not see.

When a command asks a question, its title says **Needs you**. Alt-t then opens
it with you in control, and Ctrl-w Enter takes you back to where you were.

#### Claude Code's `Bash` rules

Red compares each command line with the `deny` and `ask` rules for `Bash` in your
Claude Code settings. A changed rule counts from your next message.

- **Deny:** the command does not run, also when only one part of the line matches.
  This holds in a terminal that you handed over, too.
- **Ask:** Red names the rule and asks every time.
- **Allow** rules never save a question.

Small and capital letters in a command's name don't matter, because `GIT` starts `git` on
a Mac. Claude Code offers no way to check a single command, so Red does it itself, and asks
when it can't tell: with variables, `$(…)`, loops, `sudo`, `env`, `eval` or `sh -c` in
the line, when a wildcard or `xargs` could complete a command that a rule names, when
options stand before a subcommand that a rule names, as in `git -C folder push`, when
you have a `PreToolUse` hook for `Bash`, which Red does not run, or when Claude Code
doesn't report its rules. A `deny` rule for `Read` or `Edit`, such as `Read(.env)`,
makes Red ask before every line that names a file, and before every line in a folder
that the rule covers.

As in Claude Code, a rule can't see what a script, an alias or `make` runs, or which
files a program opens that the line doesn't name. Red doesn't know about hooks that a
Claude Code plugin brings.

#### oh-my-pi's approval settings

Red reads these settings from oh-my-pi the first time a message leads to a command in a
terminal, so a change counts from your next message.

- `tools.approvalMode`: with `yolo`, the default, commands run without a question. With
  every other mode, Red asks once for each exact command and directory in a conversation.
- `tools.approval` for `bash` or `run_in_terminal`: with `deny` no command runs, and with
  `prompt` Red asks every time. `bash.enabled: false` also stops every command.
- `bash.patterns`: `deny` and `prompt` work as Claude Code's `deny` and `ask` rules do
  above, doubts included. An `allow` never saves a question. A project's settings can add
  to your own patterns, but not lift them.
- With `bash.gitGuard`, Red asks before every Git command. With `tools.restrictedFolders`,
  it asks before every line in such a folder, and before every line that names a file.

Red asks before every command if it can't read the settings. It doesn't know about
oh-my-pi extensions that check the `bash` tool.

#### Share your own terminal

Your terminals have names such as `@shell` and `@shell-2`, shown in the
statusline. An agent can list their names, their folders and whether they are
busy. It sees nothing else until you share one:

- Mention it, as in "why did this fail in @shell?", and the agent can read that
  terminal, earlier output included. `@terminal` means the one you used last, and
  the name of your shell, such as `@fish`, the shell you used last. A message that
  waits in the queue shares it only when it is sent.
- Say it in words, as in "take over my shell". The agent then asks, and you
  choose **Decline**, **Let it read** or **Hand over**. After you decline, it
  cannot ask for that terminal again before your next message is sent.

After **Hand over** the agent runs commands in your shell: as you, with your
folder and variables, and without a sandbox. It runs one line at a time, only
while the shell waits at its prompt. It cannot type an answer to a program. Your
Codex rules, Claude Code's `Bash` permission rules and oh-my-pi's patterns still
apply. With all three, Red also asks before a command such as `rm -f` or `sudo`, and
before a line that your shell may read differently from Bash. For shells other than
Bash, sh, dash, ksh, zsh and fish it asks every time. Text you left at the prompt is
cancelled but stays in sight.

Your keys stay out while the agent has control. Ctrl-w Enter takes the terminal
back, and what runs in it goes on. The agent can still read it until you press
Ctrl-w Enter again. After that no earlier message shares it, not even one that
still waits or that you retry. Sharing also ends with the conversation. If you replace the
shell, as `exec python3` does, the terminal counts as busy and the agent runs
nothing in it.

Programs in a terminal can write your clipboard (OSC 52), but not while the agent
has control. After you take the terminal back they can again once you run a command
of your own.

Fish and other shells that mark their commands tell the agent the exit code. With
the rest it has to judge by the output, and Red waits for a prompt that looks like
the last. Red trusts the marks only if they were there before the first command,
because a program can print them too.

**Changes** above a reply lists editor writes and their save status at the
time of the edit. Select a file to open its first changed line or the heading
to pick a location. Use `:AgentChanges` for the most recent edits while
the conversation details are available. Repeated writes count each edit and
use the latest edit's locations. Later edits can move those lines. Use
`:AgentHistory` for the underlying undo transactions and guarded revert.
An empty file can be created with no added lines. Stopping a turn keeps
completed edits.

## Limits and failure behavior

App-server frames are capped at 8 MiB and tool content at 960 KiB. File-list
pages, workspace-walk work, search results, search bytes, queues, and callback
duration are bounded. File listings and reads expose continuation metadata;
search reports when its bounded scan was truncated. There is no per-turn tool
call count limit.
Red bounds incoming frames and keeps raw protocol data out of the terminal.

App-server stderr is isolated from the TUI. Structured failures appear in the
conversation and status line. A stopped process is restarted and the persisted
thread is resumed when possible; otherwise the transcript becomes explicit
archived context and the submitted prompt remains available for retry.

Dynamic tools are part of Codex app-server's experimental capability surface.
Red pins a minimum tested CLI version and fails closed when the required
protocol is unavailable; it does not fall back to `codex exec` or native edits.

## Commands

| Command | Purpose |
| --- | --- |
| `Space i` | Review, explain, or edit the enclosing function, current-line fallback, or exact visual selection in a bounded popup. |
| `:Agent` / `:AgentPrompt` | Open the prompt composer. |
| `:AgentToggle` / `Alt+a` | Show or hide the Agent pane. |
| `:AgentOpen` | Show and focus the conversation pane without opening a prompt. |
| `:AgentSessions` / `Alt+s` | Search and resume previous sessions inside the Agent pane. |
| `:AgentModel` / `Alt+m` in the Agent pane | Choose this conversation’s model and reasoning effort. |
| `:AgentCancel` | Interrupt the active Codex turn and keep the thread. |
| `:AgentSendQueued` | Resume follow-ups held after a stopped or failed turn. |
| `:AgentDiscardQueued` | Drop follow-ups that have not been sent. |
| `:AgentRecover` | Retry, continue, or leave a reply that Codex stopped in the middle of. |
| `:AgentClear` / `Alt+c` | Clear visible conversation while retaining current context. |
| `:AgentNew` / `Alt+n` | Close the current thread and start a new one. |
| `:AgentClose` / `Alt+w` | Hide the conversation panel without discarding state. |
| `:AgentChanges` | Review recent editor writes and jump to a changed line. |
| `:AgentActivity` | Expand or collapse the latest activity summary. |
| `:AgentHistory` | Inspect attributed agent transactions. |

### Choosing a model

Opening the Agent pane reads the workspace's configured Codex model without
starting a conversation. Once a thread starts or resumes, its confirmed model
and reasoning effort replace that preview. Click the model, press `Alt+m` from the pane's composer or transcript, or run
`:AgentModel` from anywhere. Model names take priority over descriptions when
space is limited, and a checkmark identifies the current choice. Search the
model list, select with Enter, then choose a supported reasoning effort. Red
preloads the catalog when the pane opens; if it is still loading, the picker
shows a spinner and preserves anything you type while waiting. Escape leaves the previous settings and
draft intact. Changes affect only this conversation; a running turn finishes
with its existing model, and the header shows the accepted next-message choice.
New conversations use Codex's default unless a model was explicitly selected
before their first message. Red never changes global Codex configuration.
