# Revide frontend comparison

The [strict-timer trials](#when-typing-meets-167-ms) met the **16.7 ms p95**
target in five consecutive full-screen runs during rapid typing with VSync
off. Both typing rates passed at 24 points. The default window still
missed the target. Disabling VSync can cause tearing.
The [windowed compositor trace](#following-a-frame-through-windowserver)
links these waits to desktop frames queued by macOS. Revide itself rarely
had an earlier draw awaiting display while typing in this workload.
The [same-window comparison](#edits-and-a-metal-marker-in-the-same-window)
found similar display waits with a minimal Metal renderer. A bounded
redraw delay reduced input blocking during rapid keyboard scrolling.

The [command and display measurements](#command-processing-and-display-timing)
show faster command processing with automatic completion enabled. The
[cursor timing trials](#cursor-redraws-during-typing) reduced redraws during
fast typing with automatic completion off.
The [earlier presentation trials](#two-refresh-intervals-for-typing) compare
the normal window and full screen with VSync on and off. The full-screen
trials with VSync off measured 12.13 and 21.69 ms p95. The pooled result
was 19.22 ms.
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

## Cursor redraws during typing

Revide now asks for 60 Hz redraws when a short Insert-mode move interrupts
an active Insert trail and the cursor head is already at its destination.
The tail follows the same curve and duration with fewer intermediate
samples. New edits paint as soon as they are ready. Isolated moves,
moving cursor heads, scrolls and particle effects keep the 120 Hz timer.

**This result applies when the document cursor animates.** In a headless
replay with default completion, a dialog owned the cursor for all 240
regular characters. Disabling automatic completion kept the document
caret active for all 240. The [lab guide](../tools/revide-lab/README.md#isolate-cursor-redraws)
explains how to check this distinction on the standard fixture.

### Paired native measurements

On the M5 Max, each workload ran twice in a 1120 × 740 window with motion
and VSync on. A temporary probe alternated the original timer at
`9887f406` and the new timer within each session. The second session
reversed the order. Both disabled automatic completion. The Rust file
had 10,000 lines and a live rust-analyzer. The other file had 100,000
lines, a local incremental language server and a simulated streaming
reply in Red's Agent pane.

After ten warmups, each run sent 16 blocks of 15 characters at 40 ms
intervals. Excluding the first four keys of each block gives 176 keys per
timer per workload across both sessions. Times run from AppKit dispatch
to the first matching Metal presentation. Each draw counts toward the
latest key it contains, including subsequent paints of that revision.

| Workload | Median ms | Pooled p95 ms | Draws | Keys with 2+ frames waiting | Keys within 16.7 ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| Rust | 28.46 → 23.82 | 40.01 → 32.97 | 702 → 393 | 162 → 22 | 4 → 7 |
| Agent streaming | 31.84 → 25.47 | 40.39 → 36.40 | 720 → 491 | 168 → 67 | 2 → 8 |

- Draw counts fell in all 32 adjacent block pairs. Median latency fell
  in 27. Mean application CPU time per key across complete blocks fell
  from 8.26 to 6.47 ms for Rust and 9.48 to 7.78 ms during streaming.
- The streaming p95 rose 0.46 ms in one session and fell 1.51 ms in the
  other. The pooled p95 ranks all keys together. It can hide variation
  between sessions. No measured character was lost or merged.
- At 125 ms per character, the new timer applied to only one of 80
  paced keys assigned to it. The runs show no reliable gain at this pace.
- With the new timer, GPU completion to display alone exceeded 16.7 ms
  for 141 of 176 Rust keys and 151 of 176 streaming keys.

A separate experiment delayed background updates to share a trail redraw.
Their publication-to-display p95 climbed from 27.23 to 41.25 ms. Revide
continues to wake immediately for background updates.

The standard mixed script verified all 509 commands with automatic
completion enabled. Each regular key arrived with no earlier frames
waiting and produced one new paint. Red published edits in 2.48 ms p95.
Dispatch to GPU completion took 4.41 ms p95 and dispatch to display took
26.85 ms p95. For 39 of 60 keys, the wait after GPU completion alone
exceeded 16.7 ms. During rapid scroll, four of 60 steps had stale
submissions and two first appeared in a later frame.

## Command processing and display timing

**Keep the editor changes and the standard Metal presentation path.**
Revide spent less time processing commands in both paired native runs.
The difference in visible latency between desktop sessions was much
larger than the difference between implementations within a session.

### Work inside Red

- Plugin snapshots reuse the converted theme while its contents match.
  Every publication still builds current buffer, viewport and cursor data.
  In an allocation probe on the editor thread, median allocation and
  reallocation calls per typed key fell from 4,038 to 1,614. Requested
  bytes fell from 1.23 MB to 0.47 MB. The runtime retains one theme.
- Buffer completion borrows words from rope chunks and joins words across
  chunk boundaries. It can skip an ASCII span missing both cases of the
  first letter. The scan still counts Unicode scalars, keeps the first
  spelling of each word and searches the active document first. In the
  existing `performance_hotspots buffer-completion` benchmark, the median
  time per scan for a missing prefix fell from 701 to 87 µs. Each value
  summarizes six runs of eight scans.

The optimized headless editor ran eight workloads in A–B–B–A order
against `9887f406`. Each run started in a fresh profile, typed 64 characters
per line and excluded two warmup lines. The table shows median / p95
milliseconds for the editor input call, excluding the UI and display.
Burst times sum eight adjacent calls. Only the last row uses a language server.

| Workload | Samples per build | Original | Revised |
| --- | ---: | ---: | ---: |
| Consecutive characters, 10,000 lines | 1,536 | 0.33 / 0.41 | 0.26 / 0.34 |
| Code input, 100,000 lines | 768 | 0.34 / 0.99 | 0.26 / 0.93 |
| Eight-key bursts every 75 ms | 80 | 9.96 / 15.84 | 7.27 / 11.30 |
| Characters every 40 ms | 256 | 1.43 / 2.58 | 1.28 / 2.23 |
| Characters every 40 ms with rust-analyzer | 256 | 2.61 / 4.39 | 2.15 / 3.56 |

### What reached the screen

Two sessions alternated the editor implementations in the same Revide
window with rust-analyzer, automatic completion, motion and VSync on.
Both used the cursor timer described above. The second session reversed
the order. The same 15-key blocks and four settling keys left 176 regular
keys per implementation. All 584 characters across both sessions were
sent to the language server. The word scan ran during warmup. These
steady typing results mostly exercise snapshot reuse.

| Interval | Original median / p95 ms | Revised median / p95 ms |
| --- | ---: | ---: |
| Command processing alone | 1.80 / 2.46 | 1.54 / 2.19 |
| AppKit dispatch to first matching presentation | 20.65 / 27.42 | 20.80 / 26.67 |

Median command time fell in all 16 adjacent block pairs. Median time
to display fell in nine. Only 43 of 176 revised keys met the 16.7 ms
goal, versus 45 originally.
Across all 240 regular keys in each session, the mean wait from GPU
completion to the next observed screen update changed little, from
4.17 to 4.03 ms. The wait from that update to presentation fell from
15.35 to 10.21 ms. The display clock explains where the time changed.
The traces do not identify the cause.

Two more sessions compared four synchronized Metal submission methods
with 88 scored keys each. Pooled p95 ranged from 30.28 to 31.94 ms.
The fastest method differed between sessions. No presentation setting
changed in Revide.

The final 509-command check measured 15.74 ms median and 23.84 ms p95
for typing. Ten rapid scroll steps first appeared with a newer step,
up from two in the earlier run. In all ten cases the next key arrived
before Red published the previous result. Future runs can use the
[strict input timer](../tools/revide-lab/README.md#distinguish-gpu-work-from-display-waiting)
to reduce driver jitter. These results used the original timer.

### Offscreen cross-check

The same editor-to-GPU benchmark ran in A–B–B–A then B–A–A–B order
against `9887f406`. All 16,800 frames matched on shape and changed-row
counts at the same sample index. Each entry below is the p95 of 400
frames per build, including GPU completion and excluding presentation.

| Grid | Typing p95 ms | Animated scrolling p95 ms |
| --- | ---: | ---: |
| 110 × 34 | 4.03 → 3.57 | 3.42 → 3.07 |
| 178 × 51 at 2× | 4.33 → 4.34 | 3.89 → 3.67 |
| 613 × 121 | 3.92 → 4.23 | 6.80 → 6.58 |

The ultrawide typing median barely moved, from 3.38 to 3.40 ms.
The first four runs suggested a scrolling slowdown there. Reversing
the order did not reproduce it. The offscreen check cannot determine
what caused the extra merged steps in the native window.

## When typing meets 16.7 ms

On 17 December 2026 the M5 Max ran the complete editor with motion,
the strict input timer and two Metal drawables. Each run measured 240
fast characters (40 ms apart) and 40 spaced characters (125 ms apart)
after warmup. The endpoint is the first Metal presentation containing
the edit. Automatic completion was enabled unless indicated.

| Setup | Runs | Fast p95 ms | Spaced p95 ms |
| --- | ---: | ---: | ---: |
| Window, VSync on, 16 pt | 1 | 30.83 | 32.48 |
| Window, VSync off, 16 pt | 1 | 25.48 | 24.10 |
| Full screen, VSync on, 16 pt | 1 | 24.98 | 31.44 |
| Full screen, VSync off, 16 pt | 5 | 14.955 | 18.34 |
| Same, automatic completion off | 1 | 17.81 | 13.72 |
| Full screen, VSync off, 24 pt | 2 | 12.72 | 14.85 |
| Same, automatic completion off | 1 | 8.68 | 13.98 |
| Same, rust-analyzer and automatic completion on | 1 | 11.53 | 13.77 |

The screen supports variable refresh up to 120 Hz. The normal window
was 1120 × 740 and full screen was 6144 × 2560. The standard fixture
contains 10,000 single-line Rust functions with no language server.
The rust-analyzer case used 1,000 functions over 10,000 lines. Red
sent 292 change notifications. Each session verified every edit.

- All five 16-point unsynchronized fast runs passed individually.
  Their p95 values were 15.19, 14.83, 14.86, 13.40 and 15.57 ms.
  Of 1,200 keys, 1,186 met the target. Pooled p95 from the intended
  dispatch deadline was 15.33 ms. Spaced typing missed in every run.
- With 24-point text, both rates passed in both standard sessions.
  The grid fits fewer cells. Results with active trails and a language
  server each come from a single additional run.
- Waiting after GPU completion alone exceeded 16.7 ms for 148 of 240
  fast keys in the default window and none of 1,200 in the five-run
  series. These sessions do not establish which compositor path ran.

To try the fastest measured setup, launch `revide --no-vsync --font-size 24`
and enter native macOS full screen. Both options last for one launch.
VSync stays on by default. See the [lab guide](../tools/revide-lab/README.md#measure-the-167-ms-typing-target).

### Removing a redundant background fill

The root editor now clears opaque BGRA8 and RGBA8 UNORM targets to
the scene background. This eliminates one canvas-sized rectangle while
typing. Scrolling keeps the moving layer fill and skips the four outer
strips. Other formats and the settings viewport keep the explicit fill.
Dark and light pixel comparisons with dithering matched at four scales.

Two unsynchronized full-screen trials alternated the fill and clear in
15-key blocks and reversed the order. Median submission to GPU completion
fell from 1.23 to 0.95 ms and improved in all 16 adjacent block pairs.
Median time to display improved in eight. The GPU saving alone cannot
explain the much larger difference between presentation modes.

Separate offscreen sessions showed a worse ultrawide p95 with the clear
for typing (6.61 → 9.00 ms) and animated scroll (7.75 → 12.26 ms).
Two sessions slowed down even before painting. A follow-up alternated
the two methods within each session and reversed the order across
sessions. At 400 matched samples per method, ultrawide p95 changed
from 4.94 to 4.40 ms for typing and 7.67 to 7.60 ms for scrolling.
The separate-session slowdown did not repeat.

In a separate strict-timer run before the clear change, the mixed script
verified all 509 commands. Rapid scrolling merged nine of 60 steps.
Waits for drawables overlapped 85% of total deadline-to-dispatch delay
during those steps. A more accurate input timer cannot preempt a main
thread waiting on a drawable.

## Windowed presentation with VSync

**Keep the existing window and Metal layer.** None of the tested windowed
configurations met 16.7 ms p95. On the ordinary desktop, the existing
renderer finished GPU work in 4.89 ms p95. The subsequent wait alone
exceeded 16.7 ms for 71 of 120 edits. No earlier Revide frame was waiting
for display at dispatch.

Eight sessions at `5559dea4` ran on the same 120 Hz M5 Max desktop with
the strict timer, motion and default completion. The 10,000-line Rust
fixture had no language server or agent activity. All 2,344 commands
passed state checks. All 1,456 scored results matched the independent
screen clock within 0.05 ms. None had a pending draw at dispatch, a stale
submission or a merged edit.

### Desktop activity and Metal layer placement

The normal 1120 × 740 window draws through a Metal sublayer. In two
disposable test processes, the view instead used Metal as its
[backing layer](https://developer.apple.com/documentation/metal/creating-a-custom-metal-view).
The four launches ran in sublayer, backing, backing, sublayer order.
Each session used the regular desktop and an opaque backdrop, either
still or with a small animated bar. The backdrop covered the usable
area behind the editor on the same display. Each condition appeared in
four blocks of 20 fast keys. We excluded the first five keys per block
and reversed the block order for the second session of each layer.

| Metal layer | Backdrop | Visible median / p95 ms | Within 16.7 ms | GPU end to display p95 ms |
| --- | --- | ---: | ---: | ---: |
| Sublayer | Desktop | 21.23 / 27.98 | 32/120 | 24.12 |
| Sublayer | Still | 17.57 / 25.30 | 50/120 | 22.81 |
| Sublayer | Animated | 20.68 / 25.49 | 20/120 | 22.63 |
| Backing | Desktop | 18.01 / 26.91 | 51/120 | 23.61 |
| Backing | Still | 14.96 / 22.81 | 83/120 | 19.40 |
| Backing | Animated | 18.73 / 26.19 | 42/120 | 22.67 |

The still backdrop had the lowest median in each session. To compare
similar points in the refresh cycle, we matched edits from neighboring
blocks with regular screen updates and at most 0.5 ms difference in
time from GPU completion to the next observed update. Across 117 pairs,
the animated backdrop added 2.21 ms on average after that first update.
Matching within 0.25 or 1 ms gave 2.58 or 2.22 ms. This analysis covers
a subset of edits. It cannot identify the internal compositor policy.
Layer placement changed between launches, so its effect is harder to
separate from desktop variation.

### Opacity and window size

- The window and Metal sublayer were already opaque. Marking the parent
  layer opaque increased pooled visible p95 from 29.54 to 30.55 ms
  across two sessions with opposite orders and 176 keys per setting.
- Maximizing the window to 6144 × 2498 raised the median from 20.26
  to 25.58 ms. Holding the grid at 110 × 34 in a second session
  raised it from 20.45 to 22.51 ms. Each size contributed 96 keys
  per session. The intervals around resizes were excluded.

To repeat the queue check on ordinary runs, use the
[Metal timing diagnostics](../tools/revide-lab/README.md#measure-the-167-ms-typing-target).
`render_to_display_no_pending` reports the post-GPU wait for inputs
with no earlier Revide drawable pending at dispatch.

### Following a frame through WindowServer

**The desktop queue and Revide's queue are different.** In two windowed
runs at `6b07f29c`, only one of 480 fast keys had a Revide frame pending
at dispatch. When macOS queued the desktop frame containing the edit,
an older desktop swap was still ahead for 168 keys. All 168 missed
16.7 ms. In 157 cases, WindowServer had both completed its command
buffer and queued the new frame before the older swap occurred.
This does not establish that Revide could replace that older frame.

| Desktop state when queued | Fast keys | Within 16.7 ms | Median queue to swap | Visible p95 |
| --- | ---: | ---: | ---: | ---: |
| An earlier swap stayed ahead | 168 | 0 | 11.69 ms | 25.79 ms |
| None ahead, swap ≥ one refresh past its target | 112 | 3 | 10.79 ms | 32.35 ms |
| None ahead, swap < one refresh past its target | 200 | 144 | 4.06 ms | 23.52 ms |

The first two groups account for 277 of 333 fast misses. Every frame
in the second group entered the queue less than 2 ms before the
desktop's desired presentation time or after it. The same was true
of 22 frames in the last group. This pattern is retrospective and
does not define a scheduling deadline for the application.

Fast typing averaged 19.27 ms from input to display. The consecutive
intervals averaged 2.29 ms through Revide GPU completion, 7.03 ms up
to the WindowServer commit, 1.74 ms from commit to desktop queue and
8.21 ms until swap. The WindowServer completion signal sometimes
arrived after queueing, so adding its duration would double-count
overlapping work. Pooled p95 was 26.26 ms for fast typing and
24.74 ms for spaced typing. No scored edit merged or had a stale draw.

Xcode Instruments 27.3 recorded Metal System Trace, Core Animation
Server and Points of Interest on macOS 27.2.1. The probe used the
default 1120 × 740 window, motion, VSync and automatic completion.
There was no language server, agent or custom backdrop. In each
session, 300 draw signposts aligned the clocks. Each of the 560
scored edits matched one desktop swap within 0.34 µs and one
WindowServer command buffer reading the app surface and writing the
swapped desktop surface. Queue and swap IDs and framebuffer index
had to agree. Surface IDs can be reused, so the join also checked
submission and presentation times.

Recording can change scheduling. A third trace with an error in the
Core Animation Commits instrument was excluded. The results explain
the timing on this desktop and support keeping the windowed renderer
unchanged. They do not identify why macOS selected each swap time.

### Edits and a Metal marker in the same window

Two runs at `4e5ae77b` alternated Revide edits with separate events
that advanced a small bar directly through Metal. Both paths used the
same 1120 × 740 window, Metal surface, VSync and 40 ms input schedule.
The marker used one command buffer, a separate GPU queue and no editor
work. The second session swapped the block assignments. After five
settling events per block, 400 events per path remained.

| Path | Dispatch to GPU end median | GPU end to display p95 | Visible p95 | Within 16.7 ms |
| --- | ---: | ---: | ---: | ---: |
| Revide edit | 2.65 ms | 25.56 ms | 28.92 ms | 70/400 |
| Metal marker | 0.59 ms | 25.32 ms | 26.13 ms | 76/400 |

With regular observed update intervals, 4 of 398 edits and 1 of 399
markers appeared on the first refresh after GPU completion. Matching
the time until the next refresh within 0.5 ms yielded 280 pairs.
The marker needed fewer refreshes in 39, the same number in 173
and more in 68. This controlled test gives little reason to replace
the renderer to reduce windowed presentation latency on this desktop.

### Let the event loop accept rapid scroll input

On a synchronized macOS window, an editor paint can block the main
thread waiting for a drawable. After a root paint longer than one
120 Hz interval, Revide can defer another redraw during continued
Normal-mode scrolling in the same document. It requires repeated
identical character keys and a pending scroll in the same direction.
Both the key repeat and the slow paint must be recent. The event loop
stays available to input. The retry targets 8 ms after the last draw.
A newer key can extend that target up to 12 ms after that draw.
An early trial triggered after 3 ms paints and lost up to 12 fps.

Two sessions alternated the original scheduler and the revised one,
then reversed assignments. Each of 16 blocks had four steady steps
and 70 rapid steps at 8 ms intervals. Excluding the first ten rapid
steps per block left 960 scored steps per policy. Results are pooled.

| Rapid navigation | Original | Revised |
| --- | ---: | ---: |
| Wall time acquiring drawables | 58.8% | 42.6% |
| Median dispatch delay | 2.49 ms | 0.30 ms |
| Deadline to display p95 | 42.44 ms | 39.40 ms |
| Dispatch to display p95 | 39.43 ms | 38.00 ms |
| Steps with a stale submission | 44 | 31 |
| Steps first shown with a later step | 91 | 100 |
| Fresh frames per second | 114.0 | 112.1 |

The dispatch median and acquisition share each fell in 14 of 16
neighboring block pairs. Deadline-to-display p95 fell in nine.
Every command passed the position checks. The retry never triggered
during steady navigation. The final 509-command mixed script passed
all state checks. Fast scrolling merged seven of 60 steps. Windowed
typing remained above target at 28.56 ms p95.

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
