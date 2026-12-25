# Revide implementation plan

[Build and run the desktop preview](../crates/revide/README.md)

**Current milestone** — The desktop preview runs a local Red session in one editor window. It uses eframe, winit and wgpu. The editor renders native Markdown images, publishes its actual cursor and sends row updates. Revide supports a stretching cursor, twelve composable effects and a modeless [settings window](../crates/revide/README.md#open-settings) with live previews. A [workspace chooser](../crates/revide/README.md#choose-a-workspace) handles pathless desktop launches. General settings include the starting folder, local history and opt-in file associations. Desktop builds ship as previews alongside Red.

**Proposed first release** — Run one local Red session in one native window on macOS, Windows and Linux. Open a project from the desktop or with `revide [files…]`. Keep Red's splits, editing modes, plugins, agent, configuration and recovery. Add crisp text, responsive pointer input, smooth scrolling and a mode-aware animated cursor. Red must still build and run without a display or GUI dependencies.

## What to borrow from Neovide

Neovide solves two problems. It connects to a separately installed Neovim, and it turns editor updates into a responsive native window. Red already ships a Rust library and a headless editor. Revide links it into a separate `crates/revide` application in this workspace. The resulting app runs without a Red executable on PATH. An embedded session shares Revide's lifetime. A process crash requires recovery. Use a separate owner later if surviving GUI restarts becomes a requirement.

| Neovide behavior | Revide decision |
| --- | --- |
| Launch `nvim --embed` or connect to a server, negotiate MessagePack RPC and UI extensions | Construct Red on a dedicated editor thread. Start with typed, bounded in-process messages. Keep Unix session attachment optional. |
| Set up Lua, Neovim globals, options, autocmds and clipboard providers | Load Red config, themes, preferences, plugins and workspace trust once. Keep font, zoom, padding, motion and window bounds in GUI preferences. No new plugin API for v1. |
| Decode highlight IDs, line grids, floating window order, messages and popup events | Red already composes styled rows including pickers, diagnostics, plugins and agent panels. Paint the resolved frame. Leave layout, clipping, selection and focus decisions in Red. |
| Batch redraw events until flush | Apply each Red revision atomically, including its cursor. Acknowledge the exact revision after presentation. |
| Translate keys to Neovim notation and mouse coordinates to grid IDs | Feed Red normalized keys, text, paste, focus and screen cells. Red owns mappings, macros, Vim and Helix semantics, and pane hit testing. |
| Animate independent grids, scroll regions and cursor shapes | Reuse the rendering ideas. Use Red’s viewport and source row anchors for safe animation. |
| Use Neovim commands for file drops, quit and GUI integration | Route native requests through Red's existing file, save and quit decisions. Pass paths as data. |
| Neovim installation checks, remote RPC, WSL launch, Neovim config compatibility | Omit from local startup. Scope remote editing separately around Red session capabilities. |

Reference implementation at [Neovide e91965a](https://github.com/neovide/neovide/tree/e91965a4a9de92a3e95eb776b191ef9cccb071b4/src) — [launch](https://github.com/neovide/neovide/blob/e91965a4a9de92a3e95eb776b191ef9cccb071b4/src/bridge/command.rs), [UI attachment](https://github.com/neovide/neovide/blob/e91965a4a9de92a3e95eb776b191ef9cccb071b4/src/bridge/mod.rs), [input](https://github.com/neovide/neovide/blob/e91965a4a9de92a3e95eb776b191ef9cccb071b4/src/bridge/ui_commands.rs), [redraw](https://github.com/neovide/neovide/blob/e91965a4a9de92a3e95eb776b191ef9cccb071b4/src/editor/mod.rs) and [scrolling](https://github.com/neovide/neovide/blob/e91965a4a9de92a3e95eb776b191ef9cccb071b4/src/renderer/rendered_window.rs). Treat these as design references. Track attribution and license notices for any code or fonts shipped.

## Runtime and ownership

```mermaid
flowchart LR
  OS[Native events] --> UI[Revide main thread]
  UI -->|Ordered input and window requests| Core[Red editor thread]
  Core -->|Revisions and effects| UI
  UI -->|Presented revision and effect results| Core
  UI --> GPU[Text, images and animation]
  Core --> Services[Buffers, plugins, LSP, agent and persistence]
```

- **Startup** — [Shared startup](../src/startup.rs) serves both binaries. Preserve config precedence, directory resolution, workspace claims, recovery, diagnostics, onboarding and update policy. Use `Editor::with_size_and_preferences` with measured dimensions. The normal constructor queries the terminal. Audit prompts, stderr, shell commands, suspension, external openers and cleanup for launch without a TTY. Surface failures in a window with copyable diagnostics.
- **Owner** — Create [DetachedEditorCore](../src/editor.rs) inside a thread running a local Tokio runtime so thread-local plugin state stays there. Reuse snapshot, input, resize, focus, tick and shutdown. Keep timers, saves, agent streaming and LSP active when the window is hidden. Wake the GUI on changes. Avoid idle redraw loops and blocking either thread during clipboard requests.
- **Frames** — [The bridge](../crates/revide/src/bridge.rs) combines [RenderDelta](../src/session_ipc.rs) patches in a retained row cache. Merge pending replacements by row, preserving earlier changes to other rows. Carry a base revision and dimensions in the GUI envelope. Take a full snapshot on a gap, resize or lost surface. Never drop ordered edits, clipboard effects or shutdown requests. Acknowledge first-run screens and notification exposure only after actual presentation.
- **Geometry** — Use one transform for padding, scale, cell metrics, cursor, IME anchor and pointer. Preserve [RenderBuffer](../src/ui/render_buffer.rs) grapheme widths and continuation cells. Styled spans flatten these boundaries. Compare reconstruction with Red's grid, exposing explicit cell advances from that same buffer if needed. Paint every background before any ink in both the fixed and scrolling layers. A fallback symbol can extend beyond its cell without shifting the next character or its hit target.
- **Compatibility** — Keep [detach v5](DETACH.md) and [ADR 0002](adr/0002-detachable-core.md) intact. The socket server is Unix-only, allows one client and limits grids to 12,288 cells. A 240 × 80 grid already exceeds that. Bound local allocations separately. Test large windows and tiny or zero-sized surfaces. Avoid passing GUI-only data through the wire format.

## Implementation map

| Area | Implementation and contract |
| --- | --- |
| Desktop launch | [Launch handling](../crates/revide/src/launcher.rs) gives explicit files, project roots and recovery priority. The [chooser](../crates/revide/src/dialog/chooser.rs) delays editor creation until selection. Initial history reads saved workspace headers without taking session locks. Revide records a folder after the first editor snapshot. |
| Error handling | The [recovery screen](../crates/revide/src/dialog/problem.rs) keeps actions visible while diagnostics scroll. The bridge returns the original open request if startup fails before an editor exists. A settings error leaves the live editor available, with a dismissible notice and automatic reload on save. |
| Default text editor | [General](../crates/revide/src/dialog/general.rs) keeps system changes separate from the draft. [Platform handlers](../crates/revide/src/associations.rs) query the current default, request a change with confirmation on macOS and Linux or open Windows Default Apps, then refresh from the OS. |
| Editor and startup | [Shared startup](../src/startup.rs) loads Red configuration, plugins, themes, files and recovery. The terminal keeps the ordinary TTY path. [Native presentation](../src/editor/native.rs) exposes layout and cursor information to the GUI. |
| Input | [Input](../crates/revide/src/input.rs) separates physical shortcuts, text and IME composition. [Option handling](../crates/revide/src/input/option.rs) keeps Option shortcuts available before AppKit dead-key handling. Disable it to type native accents. |
| Frames and effects | [Grid](../crates/revide/src/grid.rs) uses fixed advances for proportional fallback glyphs. [Scene](../crates/revide/src/scene.rs) checks for overlapping source anchors and clips an animated region to the active split. Nontranslatable rows snap. |
| Cursor | [Cursor](../crates/revide/src/cursor.rs) animates the primary caret independently of the grid, keeping the IME anchor at the logical destination. A pending key changes the shape but keeps the pane identity so multi-key jumps such as `gg` can animate. [Effects](../crates/revide/src/effects.rs) limits particles to 1,024 and uses elapsed time for trajectories. |
| Configuration | A [secondary window](../crates/revide/src/dialog/window.rs) repaints independently. An in-editor fallback exposes controls to screen readers. Both views share [one draft](../crates/revide/src/dialog.rs) that previews edits and [saves changed fields](../crates/revide/src/settings/edit.rs) to `revide.toml` through Red’s atomic writer. Shared settings and launch flags take precedence. [Live reload](../crates/revide/src/settings.rs) follows symlinks and applies desktop options only. |
| Native surfaces | [Accessibility](../crates/revide/src/accessibility.rs) publishes visible text runs, cell positions and linear visual selections. Markdown textures reuse the editor's decoded pixels and occlusion decisions. Editor overlays keep their existing keyboard routing. |
| Distribution | [Packaging](../packaging/revide/) contains the macOS bundle, signing and notarization scripts, Windows installer recipe and Linux desktop integration. The [desktop workflow](../.github/workflows/revide.yml) runs manually for previews and on each Red release. The macOS runtime image and ICNS share a padded master. |

## Qualification record

Evidence below comes from local development builds and disposable desktop sessions. These are separate from release signing and store distribution.

| Environment | Verified behavior | Limits |
| --- | --- | --- |
| macOS arm64 | Opened and edited Rust files, saved with ⌘S and :wq, rejected a dirty quit, navigated splits, toggled Lua Neo-tree, opened the file picker over an image and streamed a reply from a local Agent fixture. Option+A toggled Agent. Hot reload restored native å and é. | AppKit descriptor tests cover file paths with spaces and Unicode. Full screen-reader and IME coverage still require hands-on testing. |
| Desktop chooser on macOS | Used Launch Services to start a fresh bundle with no path and to open a text file with spaces. Verified keyboard navigation, worktree filtering, saved starting-folder changes, native folder selection and cancellation, removing and clearing entries, and missing paths. Checked the current text handlers and canceled the confirmation. | The test kept the existing system defaults. Verify actual reassignment on a disposable desktop before release. |
| Installed macOS app | Reproduced the extensionless `config` alert with a development build. Verified build 2 from Applications by name, through an open chooser and as the plain-text handler. Tested missing-folder recovery, settings reload and the action buttons in a 354 × 312 window. | Generic data files keep their existing system handler. Use `open -a Revide ./config` to explicitly open an untyped file. |
| Windows 11 x64 | The GNU LLVM cross-build opened a path with spaces, edited text, resisted closing with unsaved edits, resized, opened the Lua file tree and saved the expected CRLF file before exiting. | Portable build. The MSVC installer has not been run. The test machine had no Git executable. The first combined shortcut sequence did not save. Entering :wq explicitly succeeded. |
| Ubuntu 24.04 x64 | Opened, edited, protected unsaved text and saved in X11. Reopened the same file in nested GNOME Wayland without DISPLAY, edited and saved again. Verified both writes independently. | The nested session tests a Wayland client without testing every compositor. |
| Regression tests | Verified edits, undo, redo, hot reload, IME commit, a 240 × 80 grid, queued row updates, accessible text runs, six visual effects, motion opt-out and reconstruction of unsaved text after a checkpoint and abrupt exit with an external disk edit. | Synthetic input complements native UI tests. The cross-desktop walkthroughs preceded the final font fallback, status symbol and accessibility refinements. |

### Pixel checks

[Font selection](../crates/revide/src/grid/fonts.rs) uses the primary family's real styles while keeping regular cell advances and symbol fallbacks. Rendering `#[cfg(unix)]` and `#[tokio::main(flavor = "multi_thread")]` with Maple Mono 24 switched all 25 italic glyphs from synthetic slant to the installed italic face. The upright line below them stayed pixel-identical at 1×, 1.25×, 1.5× and 2×. The block cursor preserves the underlying glyph's weight and slant.

A Rust file icon in Maple Mono 24 uses fallback ink wider than its one-cell advance. The old status line let the next span erase six of 21 pixels at 1×. Painting all backgrounds first restored identical coverage across 1×, 1.25×, 1.5× and 2×, including a vertical-overhang stress case. The Retina GPU readback changed from 303 differing pixels to zero. The running macOS icon now uses an 824 px body on a 1024 px canvas, matching Finder and the measured reference apps.

[Box drawing](../crates/revide/src/grid/box_drawing.rs) covers Unicode U+2500–U+259F and the Powerline separators U+E0B0–U+E0B3. The renderer batches cell geometry after backgrounds and before text. Agent cards use lower half blocks on top, upper half blocks on the bottom and continuous vertical rails. In the 53-column Maple Mono 24 probe, two horizontal samples went from 104 non-fill pixels to zero at each of 1×, 1.25×, 1.5× and 2×. A separate long-row test checks stroke weight when the grid starts on a half pixel.

### Performance

The [offscreen benchmark](../crates/revide/src/benchmark.rs) exercises a 10,000-line Rust fixture with a 110 × 34 grid, 2240 × 1480 render target and Metal on an Apple M5 Max. It warms up for 10 events and measures 100 per scenario. A post-fix run measured 3.73 ms p50 and 4.28 ms p95 for navigation, and 3.97 ms p50 and 6.09 ms p95 for typing. These samples include the editor, paint and synchronous GPU completion. They exclude OS input delivery, window queuing and display refresh.

## Remaining release gates

- Measure visible response, missed frames and idle power on real 60 Hz and 120 Hz displays, including agent streaming. The target is p95 within two refresh intervals. Revide acknowledges a frame after the renderer returns. The [measured presentation results](REVIDE_COMPARISON.md#two-refresh-intervals-for-typing) use Metal display timestamps. Repeated typing runs still exceed the target.
- Qualify VoiceOver, Narrator and Orca, AltGr, primary selection on Linux, mixed-DPI transitions, complex scripts, color emoji and device loss. Exercise genuine agent approvals and an external language server in an installed build.
- Exercise the chooser, native folder pickers and file association changes on installed Windows and Linux desktops. Run the Windows MSVC installer and uninstall checks. Sign and notarize macOS with a Developer ID and notarytool credentials. Keep the ad hoc build for local testing.

## Later decisions

Live attachment, simultaneous clients, remote launch, multiple OS windows, blur and transparency are outside this preview. If attachment is added, preserve authenticated one-client ownership, resync and the distinction between closing a client and stopping a session. Windows persistent sessions need a separate transport decision.
