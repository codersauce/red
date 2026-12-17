# Revide native comparison

This is a macOS performance experiment. All clients link the same optimized
Red editor, run in separate processes and use the same input sequence. The
standalone Cargo projects stay outside Red's dependency graph.

## Reserve the desktop for native tests

The native benchmarks use keyboard focus. Only run them when the desktop is
free. A full run needs about 25 seconds per name. They reject unscripted
keyboard input and stop if the test window loses focus. Pass `--foreground`
explicitly. Each invocation plays one short Tink at the current system volume
and counts down five seconds before its first window opens. Ctrl-C during
the countdown cancels the run. Builds, analysis and offscreen GPU tests stay
silent and need no foreground window.

## Measure the current Revide application

Run from the repository root on Apple Silicon with Python 3.11 or newer,
the macOS SDK and Rust. This path only builds the application and observer.

```fish
set lab tools/revide-lab
python3 $lab/product.py --build
set results (mktemp -d "$PWD/target/lab/live.XXXXXX")
python3 $lab/product.py --foreground --out "$results/logs" product-a product-q1 product-q2 product-motion
python3 $lab/analyze.py --out "$results/full" "$results"/logs/*.log
```

Read the per-case percentiles in `full/summary.csv`. Use `--prepare` to check
source insertion points without compiling. A `--smoke` run sends 131 keys
for a short correctness check. Store it separately from the full results.

`product.py` instruments a disposable copy of the current Revide application.
The executable is `target/lab/product/revide-live`. It leaves the reference
binary `revide-product` intact. The probe uses the application's own host,
bounded input queue, publication wake and frame acknowledgement. Each run
opens a fresh 10,000-line Rust file in a 1120 × 740 point window, with
AI, language servers, clipboard and updates disabled. The product's
queue limit applies unless the run name contains `-q1` or `-q2`.
Motion is disabled unless the name contains `-motion`.

The original instructions for the `product` versus `direct` experiment and
its HTML report apply at commit `99cb7aae`. Use the sources and README from
that commit to repeat it. The current harness accepts only `product-*` names.
Keep these results separate from the original control and direct experiment.

### Distinguish GPU work from display waiting

When comparing latency across builds, use the same source fixture, monitor,
motion policy and timing flags for both runs. For a fixed schedule with Metal
timing enabled, run this command in each build with a different output path.

```fish
python3 $lab/product.py --foreground --fixed-cadence --metal-timing --out "$results/before" product-motion
```

- `--fixed-cadence` sets absolute deadlines within each phase. If AppKit
  stalls, later events can arrive close together. `DUE` records the intended
  time. The difference from `E` measures scheduling slip. Compare both
  dispatch-to-display and deadline-to-display. Keep older relative-delay
  runs separate.
- `--strict-timer` implies `--fixed-cadence` and uses a strict dispatch
  timer in the test process. It reduces wakeup jitter, especially when
  simulating rapid scroll. A busy main thread can still delay dispatch.
  Rebuild the probe before using this flag. Compare builds with the same
  timer and check `due_to_dispatch`. The analyzer separates logs marked
  `TIMER strict` from other fixed-deadline runs.
- `--metal-timing` observes wgpu 25's separate render and present command
  buffers in the benchmark process. A `G` record contains the draw number,
  stage, commit time, GPU start and end timestamps, and completion callback
  time. The hook relies on the current backend's command labels. Recheck
  coverage when upgrading wgpu.
- `compare.py` joins by draw number and reports the valid group count for
  every diagnostic. `render_complete` spans commit to the host completion
  callback. `render_to_display` spans GPU end to the displayed timestamp.
  These intervals can overlap. Equal GPU start and end timestamps cannot
  resolve execution time and are left out of the queue and duration
  breakdown. Missing, reversed or ambiguous timestamps produce no sample.
  A merged frame can be the first presentation for several inputs.

### Measure the 16.7 ms typing target

Use `--typing` with the optimized product probe to isolate key-to-display
latency. It schedules characters at fixed deadlines in a fresh 10,000-line
Rust document. The first phase sends 250 characters 40 ms apart. The next
sends 42 characters 125 ms apart. The analysis excludes the insert
command and the first 10 regular and 2 paced characters. That leaves
240 regular and 40 paced samples. Motion stays enabled
when the run name contains `-motion`.

```fish
python3 $lab/product.py --foreground --typing --metal-timing --out "$results/typing" product-motion
python3 $lab/analyze.py --out "$results/typing" "$results/typing/product-motion.log"
```

`summary.csv` reports `visible_p95` and `over_budget`. The target starts
at AppKit dispatch and ends at the first Metal presentation containing the
edit. When comparing matching scripts with `compare.py`, also check
`within_budget`, `due_to_display_p95` and `display_sync`. The deadline
measurement includes delays before AppKit dispatch. Keep regular and paced
results separate. A run with missing focus, incorrect editor states,
unmatched callbacks or unexpected input is invalid. A merged step still
counts toward latency. Repeat with the full script to catch regressions in
movement and bursts.

For a full-screen comparison, add `--fullscreen` to the product command.
The probe toggles native macOS full screen before the idle measurement,
checks focus and the Metal drawable, then leaves full screen before exit.
Allow about 25 seconds without keyboard or mouse input. `FULL` records the
measured pixel dimensions, backing scale, maximum refresh rate and VSync
flag. The `L` record still describes the initial window. Full screen changes
the grid size and the presentation path. Compare runs of the same size
before attributing a change to the editor. Use `--no-vsync` only for a
separate trial because it can cause tearing.

Use `--font-size` to vary the grid while preserving the drawable size.
The test passes the override to Revide in points, records `FONT_SIZE`,
and pools each requested size separately. Omit it for the editor default.
The following trial uses the strict timer, 24-point text and full screen.

```fish
python3 $lab/product.py --foreground --typing --strict-timer --metal-timing --fullscreen --no-vsync --font-size 24 --out "$results/full24" product-motion
```

To check repeatability, give `analyze.py` the logs from the same build.
It pools samples from matching product workloads, sizes, timing modes,
drawable counts and VSync settings. Use `compare.py` to inspect the
individual runs. A pooled percentile uses every key. Averaging the
per-run p95 values gives a different result.

```fish
set logs "$results"/repeat-*/product-motion.log
python3 $lab/analyze.py --out "$results/pooled" $logs
python3 $lab/compare.py --out "$results/repeats.csv" $logs
```

`input_wait` spans the first accepted key's queue timestamp through the
start of command processing. With Metal timing, `dispatch_to_gpu_end` and
`render_to_display` split the visible interval at the render command
buffer's GPU end time. Compare their distributions separately.
`render_to_display_over_budget` counts groups for which the wait after
GPU completion alone exceeded 16.7 ms. Its denominator is
`render_to_display_n`. A blank count means there were no valid samples.

To check whether long waits also occur without an earlier Revide draw
awaiting display at dispatch, inspect `render_to_display_no_pending`.
It reports the same percentiles, valid sample count and over-budget
count for groups with `pending_at_dispatch` equal to zero. The count
excludes skipped draws and cannot measure other windows' work or
older scenes submitted after dispatch. Check stale submissions separately.

### Isolate cursor redraws

Automatic completion can open a dialog on the first character of the
typing script. A dialog hides the document navigation target that starts
cursor motion. In that case, even `product-motion` can paint just once
per edit. Use `--no-auto-completion` to disable automatic suggestions only
in the temporary profile.

```fish
python3 $lab/product.py --foreground --typing --metal-timing --no-auto-completion --out "$results/trails" product-motion
python3 $lab/compare.py "$results/typing/product-motion.log" "$results/trails/product-motion.log"
```

Use this pair to see whether the script exercises the cursor. The switch
also changes completion work. For a performance comparison across builds,
use the same setting in both. The log marks the override with
`AUTO_COMPLETION off`. The analyzer pools the two settings separately.

### Compare presentation timing

Use a separate directory for each run with the same input script. These
commands each reserve the foreground once. The second run requests
unsynchronized presentation for that launch. The actual Metal layer flag
is in the `L` record and the `display_sync` column.

```fish
python3 $lab/product.py --foreground --out "$results/sync" product-motion
python3 $lab/product.py --foreground --no-vsync --out "$results/unsynced" product-motion
python3 $lab/compare.py --out "$results/compare.csv" "$results/sync/product-motion.log" "$results/unsynced/product-motion.log"
```

The comparison checks the sequence, routes and presentation callbacks, then
matches each displayed revision to its drawable acquisition. A `YIELD` marks
an animation redraw that waited for editor output. A stale group had at least
one older scene submitted after its result was available. Check the actual
dispatch gap too. The script sends keys synchronously on the main thread,
so presentation stalls can delay the next input. Acquisition and display
waits measure different portions of the total. Stage percentiles do not add.

The comparison also reports two independent measures of visual timing.

- `pending_at_dispatch` counts earlier submissions whose display timestamps
  are later than the AppKit event. This includes time in the compositor.
  The number can exceed the Metal drawable limit. Skipped submissions with
  no display timestamp are excluded.
- `painted_frames`, `painted_fps` and `frame_gap_p95` cover the interval
  between the first and last measured results for movement, scrolling
  and typing. A fresh paint can show the same editor revision at a new
  animation position. Count distinct display timestamps backed by such
  paints. Exclude skipped draws, presentations without a new paint, warmup
  and settling. FPS is the number of gaps divided by their duration in
  seconds. This measures frame delivery without comparing pixels.
  Typing includes idle gaps between characters. Compare frame counts
  at the same input cadence and use `visible_p95` to check when edits
  actually appeared.

Run `python3 -B tools/revide-lab/test_compare.py` to check these joins
without launching a window.

## Reproduce the minimal client comparison

Run from the root of the performance worktree on Apple Silicon with a working
macOS SDK, Python 3.11 or newer, Rust 1.99.1 and Rust 1.100.0 for the pinned
standalone GPUI client. The build fetches the pinned Rune workspace and the
GPUI dependencies. It reuses the locked Red test graph. No user configuration
or existing session is required.

```fish
sh tools/revide-lab/build.sh
set lab tools/revide-lab
set results (mktemp -d "$PWD/target/lab/comparison.XXXXXX")

python3 $lab/run.py --foreground --out "$results/logs" current-a optimized-a rune-a control-a custom-a gpui-a gpui-b custom-b control-b rune-b optimized-b current-b
python3 $lab/run.py --foreground --out "$results/logs" optimized-anim current-anim custom-anim gpui-anim rune-anim control-anim control-anim-b rune-anim-b gpui-anim-b custom-anim-b current-anim-b optimized-anim-b optimized-anim-q2 control-anim-q1
python3 $lab/run.py --foreground --out "$results/pixels" optimized-capture custom-capture current-capture gpui-capture rune-capture

python3 $lab/analyze.py --out "$results/clients" "$results"/logs/*.log
python3 $lab/report.py "$results/clients" --pixels "$results/pixels" --out "$results/Revide.html"
```

The test windows open and exit on their own. Keep them visible on the same
display. Avoid interacting with them during a run. The analysis requires a
1120 × 740 pixel drawable at 1× for this baseline. Check the measured
dimensions, focus and refresh cadence when changing machines. The current
GPUI adapter accounts for the 32-point macOS title bar in its outer bounds.
The clients contain the absolute path to the shared editor library. Rebuild
after moving the worktree.

## What the clients do

- `control` uses eframe 0.32.3, reads the pending snapshot before forwarding
  the input and requests another redraw for a changed frame. It models the
  ordering in Revide with a simpler row renderer.
- `optimized` wraps eframe's native event handler. It sends plain keys
  immediately and requests a single UI pass after publication. It asks wgpu
  for a maximum frame latency of one. The control requests two.
- `custom` uses winit and egui-wgpu directly. A worker wake schedules a
  redraw. All three egui modes share one executable and painter.
- `gpui` uses GPUI 0.2.2. `current` uses standalone GPUI at `9648ef81`.
  They share one grid adapter. Each version supplies its own platform,
  focus and text APIs. Both compile Metal shaders at runtime.
- `rune` uses anomalyco/rune at `a1724dc0` with native Metal. The poll
  callback invalidates the tree when a newer Red frame is available.

The prototypes render Red's actual styled rows, backgrounds and caret.
They request Menlo 16 with 10 × 21 point cells. The cursor is a fixed
2-point bar. They omit most desktop features, including native settings,
image rendering and the full cursor effects. Fallback glyphs and text
rasterization can differ. The capture workload checks an eight-key sequence
ending with `xax` on line three. It reads the application's own Metal texture
in a separate run. No GPU readback is enabled during timing.

## How to read the data

The observer runs only in each test process. It sends synthetic AppKit
key-down and key-up events to its own window. It uses process-local Objective-C
method instrumentation for Metal acquisition and presentation. The endpoint
is the first nonzero drawable presentation timestamp that includes the
command. Acquisition can precede scene construction, so the sequence tag
is sampled at submission. Hardware input, time waiting to enter AppKit,
physical pixel response and animation completion are excluded.

- `E` marks a scripted group at AppKit dispatch, `K` an individual key sent
  to the worker, `C` a processed command with editor state validation and
  `R` its publication. Each ordinary run verifies 509 keys and 355 groups.
- Full application logs include `ROUTE <sequence> early` for a plain key
  accepted in the native host and `ROUTE <sequence> fallback` for a key
  accepted through the regular UI queue. The `K` timestamp precedes the
  successful send. Rejected attempts produce neither marker. The run
  checks for one route per key and prints totals for both paths. `GATE`
  records the eligibility check before sending and `BLOCK` identifies the
  class of earlier event routed to egui. `DEFER` marks a queued key whose
  publication can share a wake with the next key.
- `U` tags the latest scene, `A` logs drawable acquisition and `P` records
  submission and presentation times. A zero presentation was skipped.
  GPUI can re-present the last scene without rebuilding it. The analysis
  checks continuity through the last result and allows up to four trailing
  callbacks in flight at process exit.
- `M` records process CPU time, physical footprint and RSS. Idle samples
  cover two seconds. Startup includes loading the executable and library.
  The first invocation after building can incur extra macOS checks.
- The regular script discards warmups and keeps 60 events each for lateral
  movement, scrolling, fast scrolling and typing, plus 20 each for paced
  typing and eight-key bursts. Requested delays are 40 ms, 8 ms for fast
  scrolling, 125 ms for paced typing and 75 ms between bursts. The clock
  starts before the first key of each group. Event delivery itself can
  extend the gap before the next group.
- `visible` includes dispatch, editor work, queueing and presentation.
  `editor` measures Red through presentation metadata. For bursts this
  spans all eight commands. `newer` marks a later revision that included
  the effect. `stale` counts older presented scenes submitted after the
  result was ready. The analyzer computes nearest-rank percentiles.
- The separate animation script advances 48 source rows after warmup and
  offers eight fractional grid positions per row at 120 Hz. It moves the
  entire test grid, including the status line. Count distinct positions
  presented in the middle 336 samples over 2.8 seconds. This measures
  throughput under a common animation driver. It does not reproduce
  Revide's complete scroll effect or concurrent editing during motion.

The regular test checks each source row, cursor movement and inserted prefix.
It does not establish complete visual, accessibility, IME or shortcut parity.
