# Revide

Revide opens a local Red session in a native GPU-rendered window. Red owns the document, editing modes, undo history, splits, themes, Lua plugins, language servers, agents and recovery. Revide owns the window, fonts, desktop input, drawing and animation. No separate Red or Neovim installation is required.

## Run it

From the workspace root in fish, build and launch the release binary.

```fish
cargo build --locked --release -p revide
./target/release/revide src/main.rs
```

Use `-r PATH` for a project root and `--` before filenames beginning with a dash. Drop files onto the window or open the project picker. Try **Ctrl+E** for the Lua file tree, **Alt+A** for Agent, and **:vsplit** for a second view. Press **i** to edit, **Escape** to return to Normal mode, and **:wq** to save and quit.

On macOS, **⌘O** opens Red's project picker, **⌘S** saves, **⌘⇧P** opens the command palette, and **⌘W** requests a safe quit. Both Option keys act as Alt by default. On Windows and Linux use Ctrl+Shift for desktop clipboard shortcuts and plain Ctrl for Red key bindings.

Closing the window ends the session only after Red accepts the quit request. Launch with `--resume` for crash recovery. Live attachment to a different process is outside the preview.

## Software Update

Install Revide 0.16.3 manually once if you have an earlier version. The desktop
app checks GitHub for a newer stable release each day. When one is available,
click the status line hint to see release notes or download progress. Choose
**Restart & Update** to install now, or keep working. Closing a project returns
to the chooser. Only quitting the app can install a download.

Open **Settings → General → Software Update** to choose a policy. You can also
set `updates` in `revide.toml` or under `[revide]` in Red's config.

| Setting | Behavior |
| --- | --- |
| `auto` (default) | Download in the background and install on clean quit |
| `download` | Download in the background and wait for Restart & Update |
| `notify` | Show the hint and wait for Download |
| `off` | Only check when requested |

Use `:update`, **Check for Revide Updates** in the command palette, or the
macOS **Revide → Check for Updates…** menu at any time. Save modified buffers
and finish active agent turns before restarting. Your normal workspace
reopening preference applies. The terminal editor keeps its own update policy.

On macOS, move Revide.app into a writable Applications folder. On Windows,
use the default per-user installer location. On Linux with glibc 2.34 or newer,
such as Ubuntu 22.04 or Debian 12, extract the official archive and run
`sh install-linux.sh` from the extracted folder for a managed installation in
`~/.local/opt/revide`. Include `~/.local/bin` on your PATH.
The script refuses to overwrite existing launchers. For portable Linux
archives and package manager builds, use your original installation method.

## Choose a workspace

Launch Revide without a path from the desktop or a terminal to reopen your last project. Use `revide .` for the current directory or `revide --chooser` to pick a different workspace. The chooser also appears on first use, when the previous folder is unavailable, or when **Remember recent workspaces** is off.

Choose **File → Close Project** (⌘⇧W on macOS, Ctrl+Shift+W on Windows and Linux) to return to the chooser in the same window. If Red reports unsaved files, save them and try again. Closing a project keeps it in Recents and clears the automatic reopening target. Quit from there to start at the chooser next time. Closing the editor window or quitting normally keeps the project ready to reopen.

```fish
./target/release/revide --chooser
./target/release/revide --chooser --settings
```

- **Return** reopens the selected workspace. The most recent available folder starts selected. Use **↑** and **↓** to move, type to filter by path or Git branch, and press **Escape** to reset the search. Linked worktrees have separate entries.
- **Open Folder…** and **Open File…** start in the folder set under **Settings → General → Starting folder**. Use **⌘⇧O** and **⌘O** on macOS or **Ctrl+Shift+O** and **Ctrl+O** elsewhere. You can also drop a folder or files onto the chooser.
- **Paths** can be absolute or relative to the starting folder. For example, with `~/code` as the starting folder, type `./red` to open `~/code/red` directly. A leading `./` disambiguates a path from a search. The starting folder defaults to home (`~`). If a configured folder becomes unavailable, Revide shows a warning and uses home until you change it or reconnect the volume.
- **Recent workspaces** keeps up to 12 paths in `revide-recent.toml` alongside `revide.toml`. On first use, Revide reads folder names from existing Red workspace sessions. Use **×** to forget a folder or **Clear Recents… → Clear List** to reset the list. Your files and saved sessions stay intact. Turning off **Remember recent workspaces** hides the list and pauses updates. Re-enabling it shows the stored list again.

An explicit file, folder, `-r PATH` or `--resume` takes precedence over both automatic reopening and `--chooser`. Desktop shortcuts pass `--desktop`. A file opened from the desktop uses its containing directory as the workspace. A folder opens that workspace with Red's usual session restore.

### Recover from an error

If a workspace is missing, restore the folder or reconnect the volume and choose **Try Again** (⌘R on macOS or Ctrl+R elsewhere). Revide retries the original request. Open **Show Details** to inspect the full error or **Copy Details** to copy it.

A settings error leaves the editor available. Correct the setting and save to reload, or use **Dismiss** to hide the warning.

## Open Settings

Press **⌘,** on macOS or **Ctrl+,** on Windows and Linux. On macOS you can also choose **Revide → Settings…**. Use `--settings` to open the window at launch. Settings opens in its own resizable window. Keep editing while it is open, or use the same shortcut to bring it back to the front. Save and Close act on the focused window.

**Using a screen reader?** Open **Revide → Settings in Editor…** with **⌘⇧,** on macOS, or press **Ctrl+Shift+,** in the editor on Windows and Linux. This view uses the editor window’s accessibility support and keeps the same draft. The separate window currently lacks screen-reader access to its controls.

```fish
./target/release/revide --settings src/main.rs
```

- **General** opens first from the chooser. Set the starting folder, manage recent workspace history or change the default text editor.
- **Cursor & Motion** opens first from the editor. Choose any combination of effects and try **G**, **gg** or **Replay** in the sample. Expand **Advanced** for cursor behavior and particle controls.
- **Appearance** previews your font, weight and size. You can also adjust window padding and continuous borders.
- **Keyboard** lets you switch between Option shortcuts and native Option characters on macOS. On Windows and Linux it lists the settings shortcuts.
- **Configuration** shows the save location. **Copy TOML** copies all resolved desktop values, including defaults, launch overrides and unsaved edits.

Use **Search Settings** (⌘F on macOS or Ctrl+F elsewhere) to jump to a control by name or TOML key. The sun and moon buttons change the dialog and its samples only. Red still controls the editor theme.

### Set the default text editor

In **General → Default text editor**, check the current app for each file type. These controls change your system preferences separately from the **Save** button. Installing Revide and editing TOML leave your existing defaults alone.

- **macOS 12 and later** — Launch the packaged `Revide.app` from the location you intend to keep. Choose **Make Default… → Use Revide** for **Plain text (.txt)** or **Text fallback**. The fallback applies when a text format has no more specific default. macOS may ask for confirmation.
- **Windows** — Choose **Default Apps…** and select Revide for `.txt`. The installer registers Revide for this page. With a portable build, you may need to select `revide.exe` through **Open with**.
- **Linux** — Install the packaged `revide.desktop` and put the matching executable on your desktop's `PATH`. Choose **Make Default… → Use Revide** to set `text/plain` through `xdg-mime` from xdg-utils.

Use **Refresh defaults** to check changes made outside Revide.

### Save or discard edits

The preview updates as you edit. **Save** (⌘S on macOS or Ctrl+S elsewhere) writes only the changed fields to `~/.config/red/revide.toml` or `$XDG_CONFIG_HOME/red/revide.toml`. Revide then reloads the settings in the editor.

**Revert** discards pending edits and reloads the current values from disk. If you close Settings with unsaved edits, choose **Save**, **Discard** or **Cancel**. Cancel keeps your draft open.

If another editor changes the file, Save keeps unrelated changes. If you both changed the same field to different values, Revide keeps your draft and reports the conflict. Use **Revert** to load the latest values, then reapply the edits you want.

## Configure the window and cursor in TOML

Revide reads built-in defaults, `revide.toml`, `[revide]` in Red’s `config.toml`, `-c` overrides and dedicated launch flags, in that order. Later values win. Lists replace earlier lists. The dialog labels and disables controls set by `config.toml` or launch flags. Remove a shared override or relaunch without the flag to edit that control in Settings.

To manage these values in Red’s shared file, add the following sections to `~/.config/red/config.toml` (or `$XDG_CONFIG_HOME/red/config.toml`). Leave Red cursor shapes in `[cursor]`. Revide reads visual effects from `[revide.cursor]`.

```toml
[revide]
default_directory = "~"
remember_workspaces = true
font = "Maple Mono"
font_weight = 400
font_size = 24
padding = 6
box_drawing = true
option_as_alt = true
motion = true

[revide.cursor]
trail_size = 1.0
animation_length = 0.17
short_animation_length = 0.04
animate_in_insert_mode = false
animate_command_line = false
vfx_mode = "railgun"
vfx_opacity = 145
vfx_particle_lifetime = 0.38
vfx_particle_density = 0.7
```

**Still using an older terminal Red?** Its config checker may reject the new section. Put desktop settings in `revide.toml` beside `config.toml`. Omit the `[revide]` heading and use `[cursor]` for effects in that file.

```toml
font_size = 18
option_as_alt = false

[cursor]
trail_size = 1.0
vfx_mode = ["railgun", "ripple"]
```

- Save either file to apply desktop changes within about 400 ms. A bad edit shows an error and retains the last working settings. Fix the file and save again. Unrelated Red settings follow Red's usual startup rules.
- Set `option_as_alt = false` to enter native macOS Option characters and accents. This also disables Option-letter shortcuts such as ⌥A.
- Vertical sync is on by default. To try lower presentation latency for one
  launch, run `./target/release/revide --no-vsync src/main.rs`. The backend
  may fall back to synchronized presentation. Watch for tearing during
  fast scrolling. Launch again without the flag to restore the default.
- Set `motion = false` or pass `--no-motion` to suppress cursor animation, blinking, particles and animated scrolling. The system reduced-motion preference also takes precedence.
- The font falls back to installed system families. Font size defaults to 16 points (8–64) and padding to 6 points (0–48). Install a Nerd Font for the full icon set.

### Font styles

On macOS, Settings uses the system’s Regular and Semibold text faces when available. Revide loads them from macOS at runtime and falls back to installed UI fonts. The font controls in Appearance affect the editor and code samples only.

Revide uses the selected family's installed italic, bold and bold italic faces. If a style is missing, Revide simulates the missing slant or weight. The regular face sets the grid spacing, so changing styles keeps text and the cursor aligned.

Set `font_weight` to a number from 1 to 1000. Revide picks the closest installed weight. The default is 400 (Regular). To try Medium at 21.5 points for one launch, run `./target/release/revide --font-weight 500 --font-size 21.5 src/main.rs`.

### Borders and blocks

Revide draws box lines, corners, block elements, shading and the four standard Powerline arrows on the physical pixel grid. This keeps Agent cards and split borders continuous even when a font leaves space around each character. The setting affects drawing only. Text, selections, clipboard contents and column positions stay the same.

To use your font's glyphs, set `box_drawing = false` under `[revide]` in `config.toml`, or at the top of `revide.toml` before `[cursor]`. Save to switch immediately. For a single launch use `./target/release/revide -c revide.box_drawing=false`.

### Try the effects

The stretch and particle effects are independent. Set `trail_size = 1.0` and `vfx_mode = []` for the classic stretch alone. Try **G**, **gg**, **10j** and **10k** in Normal mode. The first **g** shows the waiting cursor. The second **g** starts the trail back to the top. A single effect name or an array works.

| Mode | What you see |
| --- | --- |
| `railgun` | Particles spiral away from the path |
| `torpedo` | Particles drift backward along the path |
| `pixiedust` | Small squares scatter and fall |
| `sonicboom` | A filled circle expands at the destination |
| `ripple` | An expanding ring marks the destination |
| `wireframe` | A square outline grows and fades |
| `blood` | The cursor turns crimson in every theme. It flies as a drop, splats and drips. When it rests, it beats a few times and stops. |
| `portal` | On jumps of about four lines or more, the cursor drops into one ring and comes out of another |
| `tesla` | Branching lightning flickers to the destination. Repeated jumps get one steady bolt instead of a flicker. |
| `silk` | A ribbon swings after the cursor and carries its momentum into the next move |
| `wake` | Letters part along the path and spring back |
| `shatter` | Deleted text breaks apart and falls. Undoing the deletion or pasting the text back plays the fall in reverse. |

The last six are Revide's own. They follow these rules:

- `blood` and `portal` draw the cursor's flight themselves, and `tesla` and `silk` replace the stretch. Moves too short for an effect keep the stretch.
- `wake` and `shatter` draw over the visible text and never change the document. They skip a frame that has a popup, a dialog or a picture in it.
- `shatter` reacts to edits rather than cursor movement. It needs a single deletion that is visible on screen.
- `vfx_particle_lifetime` sets their pace. `vfx_opacity` fades the four that paint something new. Density, speed, phase and curl affect the first three modes only.

These controls follow [Neovide's cursor settings](https://neovide.dev/configuration.html), dropping the `neovide_cursor_` prefix. TOML durations use seconds. The dialog displays milliseconds.

| Cursor setting | Default | Behavior |
| --- | --- | --- |
| `animation_length` | 0.15 | Travel duration, 0–5 |
| `short_animation_length` | 0.04 | Upper limit for short horizontal moves, 0–5 |
| `trail_size` | 1.0 | 0 moves a rigid cursor. At 1 the front lands immediately. |
| `animate_in_insert_mode`, `animate_command_line` | true | Allow animation in the corresponding mode |
| `antialiasing` | true | Smooth the stretched cursor's edges |
| `unfocused_outline_width` | 0.125 | Block outline as a fraction of line height, 0–1 |
| `smooth_blink` | false | Fade blinking shapes instead of switching them on and off |
| `cell_color_fallback` | false | Reverse the cell colors when the theme lacks a cursor color |
| `vfx_mode` | [] | One name, a list of effects or an empty list |
| `vfx_opacity` | 200 | Effect opacity, 0–255 |
| `vfx_particle_lifetime` | 0.5 | Particle lifetime, 0–10 |
| `vfx_particle_highlight_lifetime` | 0.2 | Highlight lifetime, 0–10. Zero uses the particle lifetime. |
| `vfx_particle_density` | 0.7 | Particles per line height traveled, 0–100 |
| `vfx_particle_speed` | 10 | Base particle speed in points per second, 0–1000 |
| `vfx_particle_phase` | 1.5 | Spacing of the railgun spiral, −100 to 100 |
| `vfx_particle_curl` | 1.0 | Rotation rate and direction, −100 to 100 |

Try temporary changes or print the resolved desktop settings. Printed values use the standalone `revide.toml` layout.

```fish
./target/release/revide --print-config
./target/release/revide --cursor-effect pixiedust,ripple src/main.rs
./target/release/revide -c revide.cursor.trail_size=0.6 --cursor-effect none src/main.rs
./target/release/revide --no-motion --font-size 18 docs/REVIDE_PLAN.md
```

## Verification and packaging

```fish
cargo test --locked -p revide
cargo test --locked --release -p revide benchmark::editor_to_gpu -- --ignored --nocapture
```

The second command requires a GPU adapter. It times the editor, paint and GPU stages on 10,000 synthetic lines and reads back the status line and an Agent card to check for symbol clipping and gaps. It also compares the optimized background against a full repaint at four display scales. Set `REVIDE_GLYPH_PROBE` to a PNG path to save the comparison. These offscreen samples exclude input delivery, window scheduling and physical display refresh.

For a per-frame breakdown, run from the repository root with a fresh CSV path.

```fish
env REVIDE_PROFILE_CSV="$PWD/target/revide.csv" cargo test --locked --release -p revide benchmark::editor_to_gpu -- --ignored --nocapture
```

This mode uses numbered Rust lines and the default cursor. It records 100 samples
after 10 warmups for forced redraws, horizontal movement, scrolling with and
without motion, native undo and redo, and typing. Add `REVIDE_PROFILE_LARGE=1`
to compare 1800 × 1100 points with the usual 1120 × 740, both at 2×.
Use `REVIDE_PROFILE_ULTRAWIDE=1` for 6144 × 2560 at 1× instead.
The CSV replaces the pixel checks for this run. Columns ending in `_ns` use
nanoseconds. `input_ns` includes Red's own rendering and row serialization.
`wait_ns` measures the synchronous wait after submission. Use `total_ns` for
end-to-end offscreen percentiles. See the [performance baseline](../../docs/REVIDE_PERFORMANCE.md)
for native window timings and the queue experiment. The [frontend comparison](../../docs/REVIDE_COMPARISON.md)
uses AppKit input to test the full editor, custom egui, GPUI and Rune.

Film the last six cursor effects as MP4 files with a GPU adapter and ffmpeg. The clips use the real editor and painter off screen. Set `REVIDE_CLIP=blood` to film only one.

```fish
env REVIDE_CLIPS="$PWD/target/clips" cargo test --locked --release -p revide film_effects -- --ignored
```

Build with `cargo build --release --locked -p revide` on the target OS.

| OS | Packaging command | Output |
| --- | --- | --- |
| macOS | `sh packaging/revide/macos.sh` | `target/release/Revide.app` |
| Windows x64 | `ISCC packaging\revide\windows.iss` with Inno Setup 6 | `target\Revide-Setup.exe` |
| Linux | `sh packaging/revide/linux.sh` | Desktop entry, binary and icons under `target/revide-linux/usr` |

macOS uses an ad hoc signature by default. Use the Developer ID identity in `REVIDE_SIGN_IDENTITY` and a notarytool keychain profile in `REVIDE_NOTARY_PROFILE` with `sh packaging/revide/notarize-macos.sh` for distribution. After editing the SVG, run `swift packaging/revide/macos-icon.swift` before building to regenerate both the Finder and Dock images. [Red releases](https://github.com/codersauce/red/releases) include Revide previews for Apple Silicon and Intel Macs, Linux x86_64 and Windows x64. Mac releases offer a signed and notarized DMG and a ZIP containing the same signed and notarized app. Install the [DMG tools](../../docs/RELEASING.md#revide-desktop-signing) on your PATH before running the distribution script. Manual previews marked `-adhoc` lack this signing and notarization. See [release signing](../../docs/RELEASING.md#revide-desktop-signing) for details. The [manual workflow](../../.github/workflows/revide.yml) builds previews. The Red CLI updater is disabled inside Revide.

The [implementation and qualification record](../../docs/REVIDE_PLAN.md) tracks remaining release work.
