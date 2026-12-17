"""Compare identical Revide product scripts, preserving each run's own timing."""

import argparse
import csv
import math
import os
import sys
from bisect import bisect_right
from collections import defaultdict
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from analyze import BUDGET_MS, analyze, pct, write

DIAGNOSTICS = (
    "due_to_dispatch",
    "due_to_display",
    "ready_to_ui",
    "input_wait",
    "dispatch_to_gpu_end",
    "render_complete",
    "render_queue",
    "render_gpu",
    "render_to_display",
    "render_to_display_no_pending",
    "present_complete",
    "present_queue",
    "present_gpu",
    "present_to_display",
)


def elapsed(start, end):
    # Zero means unavailable on Metal. Never clamp a reversed interval to zero.
    if 0 < start <= end < math.inf:
        return (end - start) * 1000
    return None


def cadence(case, rows, frames, painted_at):
    """Count distinct refreshed draws, not merely repeated presentations."""
    if case not in ("move", "scroll", "fast", "type", "paced"):
        return None, None, None
    # Use the display window of the measured inputs, excluding warmup and
    # the animation tail. Merged keys sharing a frame count just once.
    first, last = rows[0], rows[-1]
    times = sorted(
        {
            displayed
            for displayed, scene, _, draw in frames
            if draw in painted_at
            and first["presented"] <= displayed <= last["presented"]
            # A later revision can be the first to show the final input.
            and first["seq"] <= scene
        }
    )
    if len(times) < 2:
        return len(times), None, None
    gaps = [(b - a) * 1000 for a, b in zip(times, times[1:])]
    return (
        len(times),
        round(len(gaps) / (times[-1] - times[0]), 3),
        round(pct(gaps, 95), 3),
    )


def compare(path, label):
    records = defaultdict(list)
    for line in path.read_text(errors="replace").splitlines():
        if fields := line.split():
            records[fields[0]].append(fields[1:])
    if not records["ROUTE"] or any(e[1] == "animation" for e in records["E"]):
        raise ValueError("expected a scripted product log with ROUTE markers")
    events, stats = analyze(path)
    routes = records["ROUTE"]
    if len(routes) != stats["keys"] or any(
        int(seq) != i or route not in ("early", "fallback")
        for i, (seq, route) in enumerate(routes, 1)
    ):
        raise ValueError("incomplete or unordered ROUTE markers")
    script = [tuple(e[:5]) for e in records["E"]]
    groups = {int(e[0]): (float(e[5]), int(e[4])) for e in records["E"]}

    # Product draws are serial. P callbacks can arrive out of order. Match by
    # draw number and check each submit falls between consecutive acquisitions.
    # Keep skipped drawable slots and allow the trailing acquisitions validated
    # by analyze(). Several commands can share their first visible frame.
    acquisitions = [tuple(map(float, a)) for a in records["A"]]
    due = {int(seq): float(t) for seq, t in records["DUE"]}
    if len(due) != len(records["DUE"]) or due.keys() - groups.keys():
        raise ValueError("ambiguous or unmatched DUE marker")
    ready = {int(seq): float(t) for seq, t in records["R"]}
    paints = sorted((float(t), int(seq)) for seq, t in records["U"])
    gpu = {}
    for draw, kind, commit, start, end, handler in records["G"]:
        key = (int(draw), kind)
        # Multiple command buffers with the same label make this sample ambiguous.
        gpu[key] = (
            None if key in gpu else tuple(map(float, (commit, start, end, handler)))
        )
    yields = [float(t) for (t,) in records["YIELD"]]
    sync = int(records["L"][0][3])
    surface = (records["FULL"] or records["L"])[0]
    frames = sorted(
        (float(d), int(seq), float(q), int(draw))
        for draw, seq, q, d in records["P"]
        if float(d) > 0 and int(seq) < 2**63
    )
    # A fresh U before nextDrawable can repaint the same revision at a new
    # animation position. Submissions reusing a prior paint have no new U.
    painted_at = {}
    for _, scene, queued, draw in frames:
        start, end = acquisitions[draw]
        if not start <= end <= queued or (
            draw + 1 < len(acquisitions) and acquisitions[draw + 1][0] < queued
        ):
            raise ValueError(f"ambiguous acquisition for drawable {draw}")
        i = bisect_right(paints, start, key=lambda p: p[0]) - 1
        if i >= 0:
            painted, revision = paints[i]
            if revision == scene and (
                draw == 0 or painted >= acquisitions[draw - 1][1]
            ):
                painted_at[draw] = painted

    # Count already submitted draws with a future display timestamp at
    # dispatch. This includes compositor buffering beyond the drawable pool.
    submitted = sorted(q for _, _, q, _ in frames)
    displayed_at = [d for d, _, _, _ in frames]
    cases = defaultdict(list)
    for row in events:
        seq = row["seq"]
        displayed, _, queued, draw = next(f for f in frames if f[1] >= seq)
        start, end = acquisitions[draw]
        if displayed != row["presented"]:
            raise ValueError(f"ambiguous drawable for group {seq}")
        t, size = groups[seq]
        early = sum(route == "early" for _, route in routes[seq - size : seq])
        row.update(
            t=t,
            size=size,
            early=early,
            pending_at_dispatch=bisect_right(submitted, t)
            - bisect_right(displayed_at, t),
            acquire=(end - start) * 1000,
            yielded=any(t <= when < queued for when in yields),
        )
        requested = due.get(seq, 0)
        if requested <= t:
            row["due_to_dispatch"] = elapsed(requested, t)
            row["due_to_display"] = elapsed(requested, displayed)

        if draw in painted_at:
            row["ready_to_ui"] = elapsed(ready[seq], painted_at[draw])

        for kind in ("render", "present"):
            timing = gpu.get((draw, kind))
            if not timing:
                continue
            commit, gpu_start, gpu_end, handler = timing
            if not end <= commit <= gpu_start <= gpu_end <= handler < math.inf:
                continue
            # Equal Metal timestamps cannot resolve queue vs execution time.
            # The host completion observation is still useful in that case.
            row[kind + "_complete"] = elapsed(commit, handler)
            if gpu_start < gpu_end:
                row[kind + "_queue"] = elapsed(commit, gpu_start)
                row[kind + "_gpu"] = elapsed(gpu_start, gpu_end)
            row[kind + "_to_display"] = elapsed(gpu_end, displayed)
            if kind == "render" and gpu_end <= displayed:
                row["dispatch_to_gpu_end"] = elapsed(t, gpu_end)
                if row["pending_at_dispatch"] == 0 and t <= gpu_end:
                    row["render_to_display_no_pending"] = row["render_to_display"]
        cases[row["case"]].append(row)

    summaries = []
    for case, rows in cases.items():
        gaps = [(b["t"] - a["t"]) * 1000 for a, b in zip(rows, rows[1:])]
        out = dict(
            run=label,
            case=case,
            groups=len(rows),
            display_sync=sync,
            auto_completion="off" if records["AUTO_COMPLETION"] else "default",
            strict_timer=int(bool(records["TIMER"])),
            font_size=float(records["FONT_SIZE"][0][0]) if records["FONT_SIZE"] else None,
            fullscreen=int(bool(records["FULL"])),
            width=int(surface[0]),
            height=int(surface[1]),
            yielded_groups=sum(r["yielded"] for r in rows),
            focused=sum(r["focus"] for r in rows),
            early=sum(r["early"] for r in rows),
            keys=sum(r["size"] for r in rows),
            stale_groups=sum(r["stale"] > 0 for r in rows),
            stale_frames=sum(r["stale"] for r in rows),
            coalesced=sum(r["newer"] for r in rows),
            within_budget=sum(r["visible"] <= BUDGET_MS for r in rows),
        )
        for col in (
            "gap",
            "ready",
            "render_wait",
            "acquire",
            "metal",
            "visible",
            "pending_at_dispatch",
        ):
            values = gaps if col == "gap" else [r[col] for r in rows]
            for p in (50, 95):
                out[f"{col}_p{p}"] = round(pct(values, p), 3) if values else None
        for col in DIAGNOSTICS:
            values = [r[col] for r in rows if r.get(col) is not None]
            out[col + "_n"] = len(values)
            if col in ("render_to_display", "render_to_display_no_pending"):
                out[col + "_over_budget"] = (
                    sum(ms > BUDGET_MS for ms in values) if values else None
                )
            for p in (50, 95):
                out[f"{col}_p{p}"] = round(pct(values, p), 3) if values else None
        out["painted_frames"], out["painted_fps"], out["frame_gap_p95"] = cadence(
            case, rows, frames, painted_at
        )
        summaries.append(out)
    return script, summaries


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("logs", type=Path, nargs="+")
    parser.add_argument(
        "--out", "--csv", type=Path, help="CSV filename or - for stdout"
    )
    args = parser.parse_args()
    logs = [p.resolve() for p in args.logs]
    if len(set(logs)) < 2 or len(set(logs)) != len(logs):
        parser.error("supply at least two distinct product logs")
    if args.out and args.out.resolve() in logs:
        parser.error("CSV output must not replace a log")
    labels = [p.parent.name for p in logs]
    if len(set(labels)) < len(labels):
        common = os.path.commonpath(logs)
        labels = [str(p.relative_to(common)) for p in logs]
    data = []
    previous = None
    for path, label in zip(logs, labels):
        try:
            script, rows = compare(path, label)
        except (
            AssertionError,
            OSError,
            ValueError,
            IndexError,
            KeyError,
            StopIteration,
        ) as err:
            parser.error(f"cannot validate {path}: {err}")
        if previous is not None and script != previous:
            parser.error(f"{path}: input sequence or workload differs")
        previous = script
        data.extend(rows)

    if args.out == Path("-"):
        writer = csv.DictWriter(sys.stdout, fieldnames=list(data[0]))
        writer.writeheader()
        writer.writerows(data)
        return
    if args.out:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        write(args.out, data)

    width = max(3, *map(len, labels))
    disabled = dict.fromkeys(r["run"] for r in data if r["auto_completion"] == "off")
    if disabled:
        print("Automatic completion disabled for " + ", ".join(disabled))
    strict = dict.fromkeys(r["run"] for r in data if r["strict_timer"])
    if strict:
        print("Strict input timer used for " + ", ".join(strict))
    fonts = {r["run"]: r["font_size"] for r in data if r["font_size"] is not None}
    for label, size in fonts.items():
        print(f"{label} requested {size:g} point text")
    print(
        "Timings in ms, p50/p95. Gap measures dispatch intervals. Stale counts groups. Pending counts frames."
    )
    print(
        f"{'run':<{width}}  case      n  sync  focused   early   stale  merged  pending p50/p95         gap       ready     acquire       Metal     visible"
    )
    for case in dict.fromkeys(r["case"] for r in data):
        for r in data:
            if r["case"] != case:
                continue
            print(
                f"{r['run']:<{width}}  {case:<7} {r['groups']:3}  {r['display_sync']:4} {r['focused']:7} "
                f"{r['early']:3}/{r['keys']:<3}  {r['stale_groups']:5}  {r['coalesced']:6}"
                f"        {r['pending_at_dispatch_p50']:3}/{r['pending_at_dispatch_p95']:<3}",
                end="",
            )
            for c in ("gap", "ready", "acquire", "metal", "visible"):
                print(f"  {r[c+'_p50']:5.1f}/{r[c+'_p95']:4.1f}", end="")
            print()

    for r in data:
        if r["case"] in ("type", "paced"):
            display = ""
            if n := r["render_to_display_n"]:
                display = (
                    f"  {r['render_to_display_over_budget']}/{n} over budget "
                    "after GPU completion alone"
                )
            print(
                f"{r['run']:<{width}}  {r['case']:<7}  "
                f"{r['within_budget']}/{r['groups']} within {BUDGET_MS} ms  "
                f"p95 {r['visible_p95']:.3f} ms  "
                f"{r['width']}×{r['height']} {'full screen' if r['fullscreen'] else 'window'}"
                f"{display}"
            )

    if any(r["painted_frames"] is not None for r in data):
        print("Newly painted frames between the first and last measured results.")
    for r in data:
        if r["painted_fps"] is not None:
            print(
                f"{r['run']:<{width}}  {r['case']:<7}  {r['painted_frames']:4} frames  "
                f"{r['painted_fps']:6.1f} fps  p95 gap {r['frame_gap_p95']:.2f} ms"
            )

    if any(r[c + "_n"] for r in data for c in DIAGNOSTICS if c != "ready_to_ui"):
        print("Diagnostics in ms (p50/p95, valid groups). Missing intervals omitted.")
        for r in data:
            for columns in (DIAGNOSTICS[:5], DIAGNOSTICS[5:10], DIAGNOSTICS[10:]):
                values = [
                    f"{c} {r[c+'_p50']:.3f}/{r[c+'_p95']:.3f} ({r[c+'_n']})"
                    for c in columns
                    if r[c + "_n"]
                ]
                if values:
                    print(f"{r['run']:<{width}}  {r['case']:<7}  " + "  ".join(values))


if __name__ == "__main__":
    main()
