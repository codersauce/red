# Revide frontend comparison

In the [latest typing comparison](#what-changed-while-typing), Red
processed commands sooner. With completion on, median time to see an
edit stayed near 21 ms. The p95 was 26.67 ms, above our 16.7 ms target.

The [Linux and Windows checks](#linux-and-windows-checks) also found an
input routing issue on Linux and measured software rendering.

**Keep egui and change how Revide dispatches input and schedules frames.**
The full application experiment cut median typing latency from 53.2 to
20.2 ms with motion enabled. None of the minimal clients reached the 16.7 ms
typing p95 target. The next independent bottlenecks are scroll animation and
bursts of input.

Measured on 16 December 2026 at Red 0.16.3 (`d6baca2d`) on an M5 Max,
macOS 27.2.1 and Metal. This follows the [initial baseline](REVIDE_PERFORMANCE.md).
The initial driver explicitly requested an egui repaint before injecting input.
This comparison instead dispatches synthetic key-down and key-up events through
AppKit. The measurement ends at Metal's first nonzero presentation timestamp
for a frame containing the command. It excludes physical keyboard latency and
time to finish any transition. Compare within this experiment.

## Full application

In a disposable copy, the direct path sends plain keys from winit to Red
before a redraw, wakes once when Red publishes output, and acknowledges
the rendered revision when the draw call returns. The original path takes
the previous frame, dispatches the key, paints, then requests another
pass after new output arrives. The normal editor, plugins, scene and
cursor code ran in both builds.

Each cell shows **median / p95 in ms** from one focused run per configuration.
Each run measured 60 single-character edits and 60 steady scroll steps after
warmup. The two queue settings request one or two frames of latency from wgpu.

| Motion | Input and redraw | Queue | Typing | Scrolling |
| --- | --- | ---: | ---: | ---: |
| On | Original | 2 | 53.21 / 59.63 | 48.61 / 64.27 |
| On | Direct | 1 | 20.21 / 29.66 | 44.27 / 52.41 |
| Off | Original | 2 | 56.63 / 69.90 | 55.67 / 72.81 |
| Off | Original | 1 | 39.67 / 50.14 | 37.29 / 43.15 |
| Off | Direct | 2 | 24.00 / 30.02 | 20.82 / 29.11 |
| Off | Direct | 1 | 21.05 / 28.48 | 21.62 / 28.27 |

With motion enabled, median time to publish a character was 3.14 ms on the
original path and 3.27 ms on the direct path. All 60 original typing events
had a stale presentation submitted after Red was ready. On the direct path,
zero typing events and all 60 steady scroll events had one. Continuous motion
can still fill the queue. Test taking the latest available scene just before
encoding each animated frame.

At the original queue depth with motion off, direct dispatch and a single
wake saved 32.6 ms for typing. Queue depth alone saved 17.0 ms. The effects
interact. The comparison does not separate dispatch, wake and acknowledgement
changes from each other. The experimental shortcut accepts only the scripted
plain keys and requires full input routing, IME, focus, backpressure and
acknowledgement tests before it can ship.

## Matched prototypes

All clients used the same embedded Red core and 110 × 34 grid. The lab
requested 16-point Menlo and used an identical 1120 × 740 pixel drawable.
Two passes in reverse order measured 120 events per ordinary action and
40 eight-key bursts per client. AI and language servers were off.

| Frontend | Typing | Scroll | Eight-key burst |
| --- | ---: | ---: | ---: |
| eframe control | 48.20 / 55.34 | 48.00 / 61.42 | 59.85 / 70.07 |
| Optimized eframe | 22.37 / 28.28 | 19.80 / 28.07 | 56.89 / 66.15 |
| Custom winit + egui | 22.98 / 28.65 | 24.06 / 29.57 | 57.09 / 70.49 |
| GPUI 0.2.2 | 48.86 / 65.18 | 46.84 / 61.13 | 55.40 / 65.15 |
| GPUI standalone 9648ef81 | 29.35 / 34.90 | 29.20 / 35.97 | 54.13 / 66.57 |
| Rune a1724dc0 | 29.48 / 36.06 | 29.65 / 35.45 | 43.89 / 55.76 |

The optimized eframe path used the same grid painter as custom egui.
Their typing results were close, and custom egui had no focused samples.
For focused typing alone the medians were 22.4 ms for optimized eframe,
30.0 ms for standalone GPUI and 28.1 ms for Rune. The 0.2.2 GPUI client
re-presented the same scene frequently. Current GPUI performed substantially
better with the same adapter.

Rune handled bursts best. They still consumed 15.4 ms median inside Red in
that run. In the full app with motion on, Red spent 18.8 ms on eight input
commands and the direct path took 60.0 ms to present them. Try deferring
intermediate rendering within a burst while preserving every command,
undo grouping, plugin callbacks and completion behavior.

## Animation and resources

The common animation driver sent 120 fractional positions per second.
Displayed updates count distinct positions in the middle 2.8 seconds of
each run. The ranges show two trials. The first run favored the original
eframe control and the reverse run favored optimized eframe. No path
consistently displayed all 336 updates. These results do not establish a
stable ranking for animation.

Other columns give the median of the two input runs. Idle CPU covers two
seconds after startup. Active CPU covers the command script. CPU percentages
refer to one core. Launch ends at the first presented editor frame and can
include cold macOS checks. Binary size excludes the shared 57 MiB editor
library. RSS is resident memory at the end of the script.

| Frontend | Updates/s | Launch ms | Idle CPU | Active CPU | RSS MiB | Exe MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| eframe control | 70.0–117.5 | 344 | 1.32% | 20.1% | 198 | 10.9 |
| Optimized eframe | 98.9–119.6 | 470 | 0.16% | 11.8% | 196 | 10.9 |
| Custom winit + egui | 96.8–112.5 | 343 | 0.13% | 11.5% | 191 | 10.9 |
| GPUI 0.2.2 | 84.6–87.5 | 348 | 0.58% | 17.3% | 129 | 5.4 |
| GPUI standalone | 95.0–101.8 | 649 | 0.04% | 11.6% | 129 | 5.9 |
| Rune | 78.6–109.6 | 349 | 0.48% | 15.8% | 146 | 30.9 |

These timings describe small clients with different native font loading,
graphics backends and build graphs. Standalone GPUI used Rust 1.100.0.
The rest used 1.99.1. Both egui hosts requested the same Menlo font data
and loaded an extra Unicode fallback. Separate GPU readbacks put the orange
cursor in the same 42 pixels on all five captures after inserting `xax`.
The two egui images matched byte for byte. Font weight and missing icon
fallback differed across toolkits. No client establishes full UI parity.

See the [lab guide](../tools/revide-lab/README.md) for source pins,
workloads, build commands, event definitions and reproduction steps.

## First implementation check

A later focused run used the production host with motion enabled. It
accepted unmodified printable ASCII keys early when the editor owned
input and the queue was clear. It kept the normal route for other events.
The bridge combined repaint requests for unread revisions and still
processed each Red command. The renderer omitted text and backgrounds
fully covered by the animated viewport.

| Input | Earlier control | Updated host |
| --- | ---: | ---: |
| Typing | 53.21 / 59.63 | 28.38 / 43.69 |
| Horizontal movement | 48.28 / 73.53 | 40.24 / 48.74 |
| Scrolling | 48.61 / 64.27 | 40.44 / 48.64 |
| Eight-key burst | 69.24 / 77.74 | 48.11 / 59.33 |

These are median / p95 milliseconds from separate sessions on the same
Mac. All 509 commands arrived in order and the state checks passed. The
early path handled 287 keys and the normal queue handled 222. Of the 60
timed typing events, 29 took the early path (21.06 ms median) and 31 used
the normal route (33.48 ms median). Record fallback reasons before changing
the eligibility rules. The current measurements identify the route only.
The early path in the original prototype had fewer eligibility checks.

A separate offscreen comparison alternated the original and updated
scroll renderer in A–B–B–A order, with 200 samples each per size. On
the large grid the median number of shapes fell from 7,196 to 3,811,
tessellation from 0.384 to 0.203 ms and total time from 4.91 to 4.28 ms.
On the smaller grid the shape count fell from 4,681 to 2,519 and
tessellation from 0.242 to 0.150 ms. Total time was 4.03 versus 4.12 ms
at the median and 5.46 versus 7.36 ms at p95. The GPU wait also increased
on the small grid. This comparison does not establish a consistent
end-to-end speedup at that size.

## Follow-up on document focus, animation pacing and bursts

Two focused, motion-enabled sessions on the same M5 Max used the same
509-key sequence. The first used `fc7a5a7a`; the second included all three
changes below. Each cell shows median / p95 milliseconds from AppKit dispatch
to Metal presentation, using nearest-rank percentiles.

| Input | Samples per run | First implementation | Follow-up |
| --- | ---: | ---: | ---: |
| Typing | 60 | 28.38 / 43.69 | 17.28 / 23.45 |
| Paced typing | 20 | 32.00 / 40.53 | 19.12 / 25.49 |
| Horizontal movement | 60 | 40.24 / 48.74 | 23.80 / 35.59 |
| Scrolling | 60 | 40.44 / 48.64 | 27.35 / 40.19 |
| Rapid scrolling | 60 | 54.73 / 64.71 | 40.14 / 40.42 |
| Eight-key burst | 20 | 48.11 / 59.33 | 34.30 / 37.33 |

1. **Keyboard routing.** In the earlier trace, all 287 early keys followed
   an odd number of UI passes. All 222 fallbacks followed an even number.
   In a separate 131-key diagnostic, egui focus accounted for 55 fallbacks
   and earlier queued events accounted for 21. A regression test reproduced
   the document losing AccessKit focus on the second pass. Registering the
   document ID every pass keeps it stable. The native host treats that ID
   as editor focus and still defers to other widgets. All 509 scripted keys
   took the early path in the follow-up. The script uses simple keys. The
   modified and composed key paths have separate unit tests.
2. **Animation.** Scroll, trail and particle redraws share a deadline based
   on the beginning of paint. Editor updates can wake the UI sooner. The
   median delay between Red publishing the typed character and Metal's
   present call fell from 8.89 to 1.21 ms. Older frames submitted after
   publication affected 31 of 60 typing events before and zero afterward.
   Rapid scrolling still had an older submission on all 60 measured steps.
3. **Bursts.** The bridge defers new UI wakes for adjacent queued character
   keys, checking an 8 ms budget between commands. It never waits for
   additional keys. Red still processes and serializes every input. Across
   all 22 bursts including warmups, 133 wakes were deferred. The UI drew
   43 times during this phase, down from 94. A test drives the actual
   bridge through an insert, Escape, undo, Unicode insert and save.

Both sessions verified key order and editor state. This is one pair of
runs with multiple changes and variable machine load. It does not isolate
the contribution of each change. Typing p95 remains above the 16.7 ms
target. A useful next comparison would vary animation pacing alone and
measure rapid scroll latency and distinct frames presented together.

## Rapid scroll and Metal presentation

The earlier motion-enabled run submitted a stale frame on 60 of 60 rapid
scroll steps. In 58 cases the old scene had already been built by the time
Red finished the key. The host now gives a dispatched key up to 4 ms from
the first press before drawing an unchanged animation frame. It only defers
a root redraw while animation is active, the UI has no older queued events
and the bridge has no output ready. Red can wake the UI sooner. Eframe owns
the fallback deadline so the UI keeps processing events and a slow command
cannot extend the deadline. Only actual draw passes acknowledge revisions.

The next two focused runs used the same script and 1120 × 740 Metal
drawable. Both processed all 509 keys in order through early dispatch. The
baseline is the previous cycle's trace. Times are median / p95 milliseconds
from AppKit dispatch until the first Metal presentation with the update.

| Input | Previous | Updated, VSync on | Updated, VSync off |
| --- | ---: | ---: | ---: |
| Rapid scrolling | 40.14 / 40.42 | 27.68 / 33.29 | 14.64 / 26.70 |
| Steady scrolling | 27.35 / 40.19 | 29.12 / 39.91 | 23.37 / 30.37 |
| Horizontal movement | 23.80 / 35.59 | 28.28 / 40.18 | 17.49 / 26.65 |
| Typing | 17.28 / 23.45 | 23.48 / 33.27 | 20.12 / 27.98 |
| Paced typing | 19.12 / 25.49 | 24.01 / 32.17 | 25.43 / 31.79 |
| Eight-key burst | 34.30 / 37.33 | 39.90 / 45.70 | 36.16 / 44.20 |

- **Rapid scrolling improved.** With VSync on, 45 of 60 timed steps yielded
  an animation redraw. None submitted a stale scene after publication.
  Median time waiting to acquire the updated frame's drawable fell from
  6.21 to 0.03 ms. The median interval between dispatched inputs fell from
  16.65 to 10.19 ms despite the same requested 8 ms delay.
- **The presentation queue still matters.** The median time between Metal
  submission and display during rapid scrolling was 21.83 ms with sync and
  11.28 ms without it. Five of 60 steps in the unsynchronized run submitted
  a stale frame. The experiment requested `AutoNoVsync` in the instrumented
  build. The same mode is available for manual testing with `--no-vsync`.
  Keep sync on by default until checking tearing and animation quality.
- **Typing was slower in both new runs.** No measured typing event yielded
  an animation redraw. Metal submission to display took 13.75 ms median
  previously, 18.95 ms with sync and 16.18 ms without it. This accounts
  for much of the difference. One run per condition cannot establish
  causation or show a general speedup. None met the 16.7 ms typing p95
  target. Repeat in alternating order with a fixed input schedule before
  drawing conclusions about typing.

See the [comparison commands](../tools/revide-lab/README.md#compare-presentation-timing).

## Fixed-cadence typing and Metal completion

**Keep per-paint glyph reuse and the existing animation timer.** Two focused
runs on the M5 Max used VSync and identical scripts. Both processed all
509 keys in order through early dispatch. New instrumentation schedules
inputs against absolute deadlines and tracks Metal command completion.
These numbers are separate from the earlier relative-delay runs. The
comparison uses the complete sessions only. One interrupted run lost focus
and was excluded.

| AppKit dispatch to presentation, median / p95 ms | Control, `ba3ba12e` | Glyph reuse plus timer experiment |
| --- | ---: | ---: |
| Typing | 24.26 / 29.94 | 25.82 / 35.17 |
| Paced typing | 27.63 / 34.18 | 28.27 / 38.52 |
| Steady scrolling | 36.28 / 47.93 | 31.81 / 40.12 |
| Rapid scrolling | 31.95 / 40.27 | 35.88 / 44.02 |
| Eight-key burst | 40.57 / 65.24 | 43.92 / 52.50 |

The experiment armed animation redraws after submission and skipped missed
animation deadlines. Steady scrolling improved, but rapid scrolling had five
stale submissions in 60 steps, up from zero. This was one pair of runs with
two changes. The evidence did not justify keeping the timer change.

For the 60 measured typing events in each run, there were no stale or
merged results. In the control, the render command buffer's completion
callback ran a median 0.71 ms after commit. The frame reached the display
18.71 ms after the GPU end timestamp. The experiment measured 0.76 and
20.02 ms, respectively. Completion callbacks include queueing and host
scheduling. Metal often reported identical start and end timestamps, so
these are not estimates of shader execution time.

Most of the observed delay follows GPU completion. Earlier synchronized
runs of an unchanged eframe prototype also varied by 5.3 ms in median
submission-to-display time. There is no evidence that the stale-frame
guard directly slowed typing. The next test should isolate display timing
with repeated, counterbalanced trials, keeping refresh rate and other
desktop activity as consistent as possible.

### Isolated grid measurement

The retained change reuses a glyph's layout only for the current grid paint
and only while its foreground, weight and italic style match. Unicode
clusters, vector symbols and the cursor keep their existing paths. The
offscreen test isolated this change from the timer experiment in an
A–B–B–A sequence, with 200 measured frames per workload, build and size.

| Median paint time in ms | 110 × 34 before | After | 178 × 51 before | After |
| --- | ---: | ---: | ---: | ---: |
| Forced redraw | 0.222 | 0.178 | 0.358 | 0.289 |
| Typing | 0.293 | 0.193 | 0.367 | 0.298 |
| Animated scroll | 0.399 | 0.317 | 0.716 | 0.541 |

Median paint time fell in all 14 workload and size combinations. Shape
and changed-row counts matched at every sample index. Total offscreen
typing time was mixed, moving from 3.40 to 3.49 ms on the smaller grid
and from 3.49 to 3.22 ms on the larger grid. The retained build has no
separate native latency result from this cycle.

See the [fixed-cadence and Metal timing instructions](../tools/revide-lab/README.md#distinguish-gpu-work-from-display-waiting).

## Display timing and unread frames

**Keep VSync and the timer.** During rapid scrolling, the timer with the
revised redraw check produced fewer stale submissions than the other three
variants. Median latency stayed close to 32 ms for all four. Revide still
uses egui and wgpu. The display link and its dependencies were experimental.

### Repeated scrolling in one window

One M5 Max session used a 1120 × 740 Metal surface, fixed input deadlines
and the same 10,000-line Rust fixture. Four variants ran three times each
in varied order. Each block contained 20 steady steps 40 ms apart and
70 rapid steps 8 ms apart. We excluded the first 5 and 10 respectively,
leaving 45 steady and 180 rapid steps per variant. All 1,120 keys, including
40 initial warmup commands, reached Red in order and passed state checks.

The table shows the median of each variant's three block statistics. The
two rightmost columns count steps across all three rapid blocks. A stale
step had an older scene submitted after Red published its result. A merged
step first appeared as part of a later result. These counts can overlap.

| Animation clock and redraw check | Steady fps | Steady median ms | Rapid median / p95 ms | Stale / 180 | Merged / 180 |
| --- | ---: | ---: | ---: | ---: | ---: |
| Timer, original | 116.4 | 30.33 | 31.91 / 32.10 | 19 | 14 |
| Timer, revised | 114.6 | 27.89 | 31.90 / 32.19 | 7 | 9 |
| Display link, original | 120.0 | 32.00 | 31.97 / 35.98 | 19 | 47 |
| Display link, revised | 120.0 | 31.95 | 31.96 / 36.10 | 21 | 41 |

The timer's rapid stale counts were 16, 0 and 3 with the original check,
and 4, 2 and 1 with the revised check. One block accounts for most of the
difference. The revised timer also had one stale steady step versus zero
with the original check. Treat these results as evidence for a bounded
scheduling change, with no demonstrated reduction in rapid input latency.

### Which redraws can yield

Previously, any unread frame bypassed the animation guard. A frame
published before dispatch cannot contain the new key. Revide now records
the publish time under the existing frame lock and can let Red merge the
next result into that frame. The deadline stays four milliseconds from the
first key. The event loop arms its own retry because merging into an unread
frame can skip a second wake. Settings, errors and a busy publisher still
take priority. A blink deadline alone never qualifies as motion.

All variants measured their timer from the start of the root update,
including grid preparation. This also clears animation demand when another
screen replaces the grid. The retained build uses the same timer policy,
with the display link code removed. The trial used an instrumented binary.

### Why the first pair looked different

The separate 509-key runs used a timer, a
[view-bound display link](https://developer.apple.com/documentation/appkit/nsview/displaylink%28target%3Aselector%3A%29)
and then the link with the revised check. Each validated every key and
kept focus. The link requested animation redraws only. It paused before
typing in both runs.

| Full script | Steady fps | Steady p95 gap ms | Rapid median / p95 ms | Rapid stale / 60 | Typing median / p95 ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| Timer | 102.6 | 16.67 | 23.72 / 31.25 | 2 | 24.49 / 32.35 |
| Display link | 118.3 | 8.34 | 35.44 / 40.14 | 32 | 25.95 / 36.23 |
| Display link, revised | 119.1 | 8.34 | 31.85 / 36.87 | 11 | 24.20 / 29.11 |

At dispatch on every measured rapid step, the first run had two earlier
submissions awaiting display and the second had three. Median Metal
submission-to-display time was 15.6 and 23.4 ms respectively. All four
variants in the repeated comparison had a median of three pending frames.
The first pair overstated the latency difference between clocks.

Typing began with zero frames pending at the median in each full run.
Median GPU completion to display still took 18.7–19.8 ms. The next useful
test should vary the timing of the first presentation after idle while
keeping the editor, renderer and VSync fixed. Separate time spent waiting
to dispatch each key from time spent waiting for its frame to appear.

See the [latency and frame spacing metrics](../tools/revide-lab/README.md#compare-presentation-timing).

## Two refresh intervals for typing

Use **16.7 ms at p95** from AppKit dispatch to the first display timestamp
that includes the edit. The 120 Hz test screen also supports variable
refresh. The target stays fixed across runs. The new typing script measures
240 regular characters (40 ms apart) followed by 40 paced characters
(125 ms apart). Both exclude warmup. We also check the whole command script
separately. See the [lab guide](../tools/revide-lab/README.md#measure-the-167-ms-typing-target).

### Matched typing sessions

The final build (`912643c9`) ran the same fixed-deadline script in each
session on the M5 Max. The window used 1120 × 740 pixels. Native macOS
full screen used 6144 × 2560 pixels. Motion stayed enabled. Each run
verified 293 commands in order, including the command to enter Insert mode
and warmups. No typed result was stale or merged.

| Window and VSync | Regular p95 ms | Within 16.7 ms | Paced p95 ms | Within 16.7 ms |
| --- | ---: | ---: | ---: | ---: |
| Window, on | 30.05 | 18/240 | 35.02 | 1/40 |
| Window, off | 31.03 | 66/240 | 27.99 | 6/40 |
| Full screen, on | 33.85 | 39/240 | 34.09 | 2/40 |
| Full screen, off, first run | 12.13 | 239/240 | 11.08 | 40/40 |
| Full screen, off, repeat | 21.69 | 185/240 | 23.72 | 24/40 |

**The goal is still open.** Pooling the two identical full-screen runs
with VSync off gave 19.22 ms p95 for regular typing (424/480 inside budget)
and 23.29 ms for paced typing (64/80). From the scripted deadline, the
corresponding p95 values were 27.74 and 32.61 ms. These include time before
AppKit dispatch. No test includes physical keyboard delivery or pixel response.

Regular typing slowed on both sides of GPU completion. The dispatch-to-GPU
p95 rose from 6.94 to 9.50 ms. GPU completion to display rose from 6.23 to
13.46 ms. The key queue took 0.051 and 0.027 ms at p95, respectively.
Of 55 misses on the repeat, 36 spent more than half the budget on each
side of GPU completion. The data cannot isolate the reason for that change.

In the default window, 195 of 240 regular characters spent over 16.7 ms
after GPU completion alone. Keep VSync on by default. To try the fastest
configuration measured here, start Revide with `--no-vsync` and enter
macOS full screen. Disabling sync can cause
[screen tearing](https://developer.apple.com/documentation/quartzcore/cametallayer/displaysyncenabled).
The setting lasts for one launch.

### Where the full-screen runs diverged

Comparing the same 240 regular keys in each trace, **62% of the increase in
mean latency came after the GPU finished**. These averages divide the same
end-to-end interval into consecutive stages. Percentiles cannot be added
this way.

| Mean milliseconds per key | First | Repeat | Change |
| --- | ---: | ---: | ---: |
| Red processing the edit | 1.99 | 3.53 | +1.53 |
| Other work and waits up to GPU completion | 2.86 | 3.35 | +0.48 |
| GPU completion to first display | 4.17 | 7.43 | +3.26 |
| AppKit dispatch to first display | 9.03 | 14.31 | +5.27 |

Neither run had an earlier submitted frame awaiting presentation at key
dispatch. Metal completed the separate presentation command within 0.002 ms
of the render completion signal at p95 in each run. Switching the endpoint
to that second completion barely changes the gap.

In the repeat, 44 frames belonged to stretches with at least two consecutive
gaps within 0.1 ms of whole 120 Hz refresh intervals. These accounted for
27 of the 55 misses. The first run had no such stretches. This pattern uses
the current or a later frame. Using only the previous two gaps known at
dispatch identified just 7 misses in 24 predictions. Keep the display
settings fixed and test changes in presentation timing independently of
key handling before using cadence to schedule work.

### The default window

The same 509-command input script ran on the saved pre-change probe
(`694ac12f`) and the updated one in separate 1120 × 740 windows with
motion and VSync enabled. Both stayed focused and processed every key
in order. We ran the updated build first and then the control. Times
start at AppKit dispatch and use the nearest-rank percentile.

| Action | Previous median / p95 ms | Updated median / p95 ms |
| --- | ---: | ---: |
| Typing | 27.41 / 36.66 | 19.24 / 28.45 |
| Paced typing | 27.55 / 32.74 | 20.92 / 28.40 |
| Eight-key burst | 47.92 / 56.67 | 33.16 / 53.21 |
| Horizontal movement | 37.83 / 48.07 | 32.00 / 40.22 |
| Steady scrolling | 39.04 / 48.34 | 31.90 / 45.03 |
| Rapid scrolling | 34.84 / 40.57 | 23.77 / 32.18 |

Red published a regular character in 1.69 ms median and 2.52 ms p95,
down from 3.60 and 5.55 ms. The updated GPU-end-to-display interval
alone took 23.91 ms p95. Neither build had stale or merged typing results.
Two updated bursts had a stale submission versus zero in this control.
An earlier timer trial measured steady scrolling at 36.19 ms p95 and
bursts at 46.5 ms p95. Repeated desktop timings vary. This one paired
comparison does not establish a consistent improvement in every workload.

### Why presentation comes first

A windowed timing experiment compared six presentation methods in one
Revide session. The ordinary VSync path measured 36.33 ms p95. Presenting
directly after Metal scheduled the command buffer took 29.74 ms. Using a
[Core Animation transaction](https://developer.apple.com/documentation/quartzcore/cametallayer/presentswithtransaction)
took 39.71 ms, or 36.45 ms with an explicit flush. The first unsynchronized
sample looked promising at 18.74 ms. The longer windowed runs did not
repeat that result. Each variant in the short experiment had 60 regular
characters. None lost or merged a key.

A separate Metal program measured the display path using a small progress
indicator. It did no editing, text layout or egui work. Its fastest
windowed result was 22.53 ms p95. A
[Metal display link](https://developer.apple.com/documentation/quartzcore/cametaldisplaylink/preferredframelatency)
requested a single frame of latency, but its median target presentation
time was 24.93 ms after the callback. These observations apply to this
desktop and workload. They do not establish a lower bound for every Mac.

Changing the same test window from 1120 × 740 to full screen at 6144 × 2560
brought the unsynchronized p95 from 23.79 to 11.56 ms. All 40 full-screen
samples finished inside budget. Apple describes
[direct-to-display eligibility](https://developer.apple.com/documentation/metal/managing-your-game-window-for-metal-in-macos)
for opaque full-screen Metal content. We did not verify the compositor path.
Revide has a much larger grid to draw at that size. The indicator results
cannot be used as editor timings.

### Independent editor and rendering checks

- **Command processing.** Red used to publish complete plugin snapshots
  for a buffer edit and immediately rebuild them for the cursor event.
  It now shares the first publication across those adjacent notifications,
  keeps unchanged viewport rows, and skips language server lookup when
  there are no clients. In a headless comparison at 110 × 34 cells with
  224 measured edits per build, p95 fell from 3.51 to 2.19 ms at 40 ms
  intervals. These tests run the same editor and plugins without the
  native window or a GPU.
- **Grid paint.** Printable ASCII spans skip the Unicode segmentation step
  and advance through padding without painting it. Mixed text retains the
  grapheme path. Median paint time improved in 20 of 21 workload and size
  combinations. At 613 × 121 cells, the typing median fell from 1.14 to
  0.53 ms and animated scrolling from 2.14 to 0.94 ms. Shape and changed-row
  counts matched in the paired runs.
- **Background fills.** Omitting fills that duplicate the opaque base
  reduced median shapes per full-screen typing frame from 8,760 to 6,279.
  Tessellation fell from 0.38 to 0.20 ms. Median total offscreen time
  was similar at 5.37 and 5.33 ms. Four pixel comparisons at 1×, 1.25×,
  1.5× and 2× matched. Each grid experiment used an A–B–B–A order,
  seven workloads, three sizes and 8,400 samples.
- **Retained text and accessibility.** Unchanged rows reuse their text shapes
  while the layout, font atlas and styled spans match. Rows with shared
  vector symbols and moving viewports keep the ordinary paint path.
  AccessKit receives every row and a fresh selection. On the full-size
  grid, median typing paint fell from 0.487 to 0.076 ms. Median scrolling
  paint with animation disabled stayed near 0.51 ms. This third comparison
  used the same 8,400-sample protocol.
- **Work between keys.** In a traced replay of 60 unsaved characters at
  125 ms intervals, Git completed 15 status scans outside a repository.
  The plugin now waits for disk and workspace events and retains polling
  and explicit refresh. The same replay logged one scan. The indent-guide
  plugin also avoids a redundant viewport request on column-only moves.
  A native trial that temporarily raised key-processing priority had mixed
  results across blocks. The app keeps its original scheduling priority.

Red and Revide retain the same division of work. The [editor](../src/editor.rs)
provides snapshots to plugins and publishes changed rows to Revide. The
[grid](../crates/revide/src/grid.rs) checks [cached shapes](../crates/revide/src/grid/retained.rs)
against the current row before drawing it. The [accessibility tree](../crates/revide/src/accessibility.rs)
uses the current document text independently of the retained visual shapes.

## What changed while typing

With automatic completion on, rust-analyzer running and VSync on,
command processing got faster. **Edits appeared on screen in about
21 ms at the median with either build.** Only 43 of 176 keys met the
16.7 ms target, compared with 45 before.

| Rust typing, completion on | Before | After |
| --- | ---: | ---: |
| Key to screen, median | 20.65 ms | 20.80 ms |
| Key to screen, p95 | 27.42 ms | 26.67 ms |
| Command processing alone, p95 | 2.46 ms | 2.19 ms |

On an M5 Max, we alternated the original and revised editor in one
window, then reversed the order in a second run. Both editors used the
revised cursor timer. We timed 176 keys per editor, sent 40 ms apart,
from AppKit dispatch to the first Metal presentation containing the edit.

### Where Revide did less work

- **Plugin snapshots.** Reusing the theme until its contents change
  cut median allocation and reallocation calls per key from 4,038 to
  1,614. Plugins still get fresh cursor and buffer data.
- **Buffer completion.** A missing-prefix scan fell from 701 to 87 µs.
  This fixture favors the new search because it repeats ASCII lines
  without the prefix's first letter.
- **Cursor trails.** With completion off and the trail active, draws
  fell from 702 to 393. Key-to-screen p95 fell from 40.01 to 32.97 ms.
  Sampling the fading trail less often showed no reliable benefit at
  125 ms per key. The completion popup can hide the trail entirely.
- **Background fill.** Clearing to the theme color saved one full-window
  rectangle. Light and dark pixels matched at four scales. In paired
  full-screen trials with VSync off, median submission to GPU completion
  fell from 1.23 to 0.95 ms.

### What still limits windowed typing?

After GPU completion, an edit and a minimal Metal marker in the same
window both waited about 25 ms p95 for display. An older desktop frame
was queued ahead of 168 of 480 edits in a separate WindowServer trace.
All 168 missed the target. The trace doesn't show why macOS chose
those display times.

In two full-screen runs with 24-point text and VSync off, pooled p95
was 12.72 ms at 40 ms per key and 14.85 ms at 125 ms per key.
Turning off VSync can cause tearing.
Revide keeps egui and leaves VSync on by default.

Use the [lab guide](../tools/revide-lab/README.md#measure-the-167-ms-typing-target)
to repeat the replay. The [experiment record](https://github.com/codersauce/red/blob/4e5ae77b7c1a34348d9c43e506e69c590c961e47/docs/REVIDE_COMPARISON.md#cursor-redraws-during-typing)
has the paired workloads, session variation and trace methodology.

## Linux and Windows checks

On 16 December 2026 we ran the same [offscreen workload](../crates/revide/src/benchmark/profile.rs)
on the M5 Max and two Squatch desktops. We compared `694ac12f` with
`a975069e` in A–B–B–A order. Each value is a median in milliseconds
over 200 samples per build, after warmup. All three used 2240 × 1480
pixels at 2×. The grid had 110 × 34 cells on Mac and Linux and 123 × 34
on Windows. Each row compares builds within one machine. The x86-64
guest builds used GNU Linux and Windows GNU LLVM targets. The Windows
numbers do not cover MSVC builds.

| Platform and renderer | Type, editor | Type, paint | Type, full frame | Animated scroll, full frame |
| --- | ---: | ---: | ---: | ---: |
| macOS, Metal | 1.08 → 0.51 | 0.200 → 0.029 | 2.84 → 1.91 | 2.72 → 2.26 |
| Ubuntu 24.04, Vulkan llvmpipe | 1.59 → 0.97 | 0.317 → 0.068 | 18.95 → 9.86 | 26.54 → 23.02 |
| Windows 11, DX12 Basic Render Driver | 1.95 → 1.40 | 0.387 → 0.087 | 26.73 → 14.65 | 38.18 → 30.42 |

Full frames include the synchronous GPU wait and exclude the window system.
The guests rendered in software. Their scrolling medians still exceed
16.7 ms. The pixel check compares each status icon at the same coordinates
across two render passes. Comparing adjacent rows on llvmpipe had flagged
38 pixels that differed by one channel level, even on the control build.
Swapping the two span boundaries in place kept the exact equality check.
Both icons, the prompt interior and four background scales matched on all
three platforms.

### Isolated keys in native windows

We also measured real guest keyboard events in instrumented 1120 × 740
windows at 1×. The two probes timestamped a plain key in winit, checked
the growing text and caret, and painted a small sequence marker in the
same frame. A separate thread sampled the virtual desktop for that marker.
The intervals below start at winit and show median / p95 milliseconds.
The keyboard calls were more than 800 ms apart. These runs answer a
different question from the 40 ms Mac typing workload.

| Desktop | Early keys | Red published | Draw returned | First positive desktop read |
| --- | ---: | ---: | ---: | ---: |
| Ubuntu X11, original | 0/44 | 2.47 / 4.09 | 15.69 / 31.32 | 36.13 / 39.36 |
| Ubuntu X11, input fix | 44/44 | 2.90 / 4.27 | 10.09 / 11.29 | 14.11 / 15.89 |
| Windows 11, original | 40/40 | 3.35 / 4.49 | 6.27 / 7.52 | Inconclusive |

On X11 the input method enabled on focus, before any composition. The
[host](../crates/revide/src/host.rs) had treated that as an active
composition indefinitely. It now waits for preedit on Linux and still
lets egui drain queued input. The updated view was ready in 3.79 ms
median, down from 8.20 ms, despite Red publishing slightly later. The
desktop read is an upper bound on marker availability. These two small
runs do not establish a general hardware latency or Wayland result.

On Windows the last pixel read alone took 30.11 ms median. It found the
marker on the first attempt for 28 of 40 keys. The data establishes command
and draw timing but cannot resolve when the desktop actually changed.
Use presentation timestamps on a hardware-backed desktop for that question.

### Reducing overdraw while scrolling

The [scrolling layer](../crates/revide/src/scene.rs) clears its own
viewport before drawing the moving rows. It can skip cell backgrounds that
match that opaque fill. It still paints highlights, keeps the clip and
draws every moving glyph. This removes 653 shapes per animated frame at
the benchmark size. Translucent layers and previews keep their fills.

We repeated the offscreen test on fresh desktops, comparing `65e28a8c`
and this single change in A–B–B–A order. The Mac also ran B–A–A–B.
All three passed exact pixel comparisons with alternating highlights,
a contrasting surround, four fractional offsets and four scales.

| Animated scroll | Samples per build | Median ms | p95 ms | Median with motion off, ms |
| --- | ---: | ---: | ---: | ---: |
| Metal | 400 | 2.37 → 2.39 | 3.18 → 2.85 | 2.17 → 2.21 |
| Vulkan llvmpipe | 200 | 22.70 → 14.97 | 25.37 → 17.32 | 10.49 → 10.43 |
| DX12 Basic Render Driver | 200 | 33.01 → 24.52 | 50.99 → 35.75 | 17.05 → 16.99 |

On both virtual desktops each updated median beat both control medians.
Windows varied considerably. The controls took 31.04 and 41.53 ms and
the updated passes took 22.29 and 29.22 ms. On Metal, tessellation fell
from 0.099 to 0.062 ms median with little change in total frame time.
The change only affects moving rows. The typing workload stayed on the
static path, with noise in both Mac and Windows timings.

### Avoiding the hidden background

The stationary grid still filled the entire window under the opaque
scrolling pane. [Scene](../crates/revide/src/scene.rs) now clips that
fill to the surrounding strips and keeps a two-physical-pixel overlap.
It keeps the full background when the painter is translucent. This adds
three shapes in the benchmark but reduces the number of pixels painted.

We compared `4be790b4` with this change on another set of desktops,
using the same sample counts and ordering as the first scrolling test.
Compare builds within each row. Combining times from different desktop
sessions would also count differences in machine load.

| Animated scroll | Median ms | p95 ms | Median with motion off, ms |
| --- | ---: | ---: | ---: |
| Metal | 2.53 → 2.20 | 2.89 → 2.59 | 2.47 → 2.13 |
| Vulkan llvmpipe | 17.44 → 11.11 | 22.36 → 13.20 | 11.08 → 10.84 |
| DX12 Basic Render Driver | 24.32 → 17.47 | 38.43 → 19.33 | 16.93 → 16.88 |

Both updated guest medians beat both corresponding controls. The GPU
wait dropped from 15.17 to 8.92 ms median on Linux and 21.20 to 14.49 ms
on Windows. All 200 Linux frames and 45 of 200 Windows frames finished
within 16.7 ms offscreen. The static Mac workload improved by a similar
amount to the animated one, so these runs show no clear Metal gain from
clipping. Pixel comparisons at all four scales passed on all three
renderers. These changes leave the Mac typing and display target open.
