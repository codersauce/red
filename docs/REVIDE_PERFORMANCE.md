# Revide performance baseline

On 16 December 2026, an optimized build of Red 0.16.3 (`d6baca2d`) took
**46.2 ms median** from a synthetic typing event entering egui to Metal
presenting the result. The editor had published the result after **2.8 ms**.
Start with the window and presentation queue.

## Native window

The test ran on an Apple M5 Max with macOS 27.2.1, Rust 1.99.1 and a
1120 × 740 point window at 1× (110 × 34 cells). The most common interval
between presented frames was 8.3 ms. The [two-refresh target](REVIDE_PLAN.md#remaining-release-gates)
at 120 Hz is 16.7 ms p95. All 900 measured events in the two default runs
exceeded that interval.

Times are milliseconds. Each cell shows **median / p95**. The editor column
measures the bridge's call into Red, including Red's own rendering and row
serialization. For a burst it spans the first through last command. Both
presentation columns start when egui receives the event.

| Input | Samples per setting | Editor, default | Presented, default | Presented, queue limit 1 |
| --- | ---: | ---: | ---: | ---: |
| Alternate `l` and `h` | 200 | 0.52 / 1.03 | 48.55 / 80.87 | 39.92 / 47.98 |
| Scroll with `j` | 200 | 1.76 / 3.14 | 48.43 / 79.50 | 40.13 / 48.69 |
| Type one character | 200 | 2.36 / 3.40 | 46.22 / 60.10 | 38.05 / 52.27 |
| Native undo | 100 | 2.30 / 5.20 | 48.34 / 72.72 | 40.08 / 48.65 |
| Native redo | 100 | 2.49 / 4.97 | 48.33 / 64.30 | 40.11 / 52.44 |
| Eight characters in one text event | 100 | 11.06 / 14.90 | 56.62 / 58.87 | 44.50 / 56.76 |

The native probe used an isolated build with temporary timestamps. It
injected egui events at about 40 ms intervals, followed each command through
[the bridge](../crates/revide/src/bridge.rs) and the UI, and matched its first
updated frame to the Metal drawable's nonzero `presentedTime`. Each measured
result in the paired runs reached presentation before a newer result replaced
it. Physical keyboard delivery, monitor pixel response and animation completion
are outside the measurement. The test used 10,000 individually numbered lines
of Rust with Unicode text. AI, language servers, clipboard and update checks
were off.

The comparison ran default, shorter queue, shorter queue, default. The only
requested setting change was `desired_maximum_frame_latency` from wgpu's
default of two to one. Both retained vertical sync. For typing, the median
interval from Metal's present call to presentation fell from 31.75 to 23.43 ms.
Acquiring a drawable still took 7.27 ms median with the shorter queue, versus
6.16 ms by default. These intervals include waiting. They do not measure GPU
execution time. Editor times and p95 varied between runs, so repeat this
experiment on other displays before adopting a default.

In a separate run with about 129 ms between events, typing measured
39.29 / 50.76 ms and scrolling 48.29 / 55.56 ms. Turning motion off at the
faster pace gave 47.17 / 56.92 ms for typing and 32.85 / 56.67 ms for scrolling.
Each of those comparisons used 100 samples per action.

## Editor and offscreen rendering

The [release benchmark](../crates/revide/README.md#verification-and-packaging)
measures one frame through synchronous GPU completion. This bypasses the
native event loop and presentation queue. Five runs of the original control
gave median times of 3.23–3.50 ms for navigation and 3.35–3.83 ms for typing.
Both GPU pixel checks passed on every run.

The detailed CSV workload uses numbered lines, the default cursor and
separate tests for movement within the viewport and continuous scrolling.
Each column pools three runs of 100 events after 10 warmups per run.
Both targets use 2× scaling. Values are median / p95 in ms.

| Workload | 110 × 34 grid, 2240 × 1480 px | 178 × 51 grid, 3600 × 2200 px |
| --- | ---: | ---: |
| Forced redraw, unchanged text | 1.70 / 1.91 | 1.89 / 2.02 |
| Horizontal movement | 2.05 / 2.32 | 2.29 / 2.98 |
| Scroll, motion on | 2.75 / 3.27 | 4.52 / 6.12 |
| Scroll, motion off | 2.39 / 2.96 | 2.77 / 3.85 |
| Undo one character | 2.90 / 3.92 | 3.37 / 4.71 |
| Redo one character | 2.92 / 4.35 | 3.42 / 4.59 |
| Type one character | 2.67 / 4.29 | 3.00 / 4.27 |

On the large grid, motion increased the median shape count from 3,600
to 7,196 for the same scroll. Paint rose from 0.36 to 0.74 ms and the
synchronous wait rose from 1.26 to 2.52 ms. On the small grid, horizontal
movement changed one row but submitted 2,333 shapes, almost identical to an
unchanged forced redraw (2,332). A forced redraw measures the cost of one
frame. Idle repaint frequency remains unmeasured.

A separate native run with in-memory editor spans measured the combined
key resolution and handler time after excluding nested render intervals.
Medians were 0.08 ms for horizontal movement, 0.14 ms for scrolling and
1.56 ms for typing. These spans exclude work after dispatch such as
publishing deferred navigation and serializing rows. Native undo and redo
bypass key resolution and alternated a 120-character edit in the window
test.

## Where to start

1. **Reduce the number of old frames ahead of input.** [App::update](../crates/revide/src/main.rs)
   takes pending output before sending new input, then paints the retained
   state. Of 200 typing events, 111 first appeared on the next UI pass and
   89 on the second pass. Test limiting queued frames and skipping redundant
   paints while preserving input order, animation and frame acknowledgements.
   Repeat on 60 Hz, 120 Hz and Retina displays. Check presentation p95,
   skipped frames and typing under load.
2. **Measure the cost of processing text one character at a time.**
   [Input::event](../crates/revide/src/input.rs) splits text into individual
   commands. The bridge processes all eight commands in a burst even when
   it combines their output. Try deferring redundant rendering within a
   burst. Check the exact text, undo boundaries, mappings and completion.
3. **Avoid duplicate rendering.** In a separate diagnostic run, all 50 native
   undos and 50 redos recorded two full renders each. Both
   [replay_transaction and window_action](../src/editor.rs) render on success.
   Check for an existing render before issuing another. For scrolling,
   [Scene::paint](../crates/revide/src/scene.rs) draws the full grid and
   covers the viewport with a second, translated copy. Check clipped rows,
   wide glyphs and overlapping text before omitting the covered work.

The native numbers use a temporary macOS probe. The repository benchmark
covers the offscreen path and can run without a window. Both use nearest-rank
percentiles over individual observations. Stage percentiles do not add up.
