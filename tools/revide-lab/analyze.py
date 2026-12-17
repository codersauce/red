"""Reduce app-local key, Red and Metal events into latency, delivery and resource data."""

from pathlib import Path
from collections import defaultdict
import argparse
import csv
import math
import sys

BUDGET_MS = 16.7


def pct(values, p):
    vals = sorted(values)
    return vals[math.ceil(p * len(vals) / 100) - 1]


def write(file, rows):
    with file.open("w", newline="") as f:
        out = csv.DictWriter(f, fieldnames=list(rows[0]))
        out.writeheader()
        out.writerows(rows)


def analyze(path):
    grouped = defaultdict(list)
    for line in path.read_text(errors="replace").splitlines():
        if line:
            grouped[line.split()[0]].append(line.split()[1:])
    backend = path.stem.split("-")[0]
    if "-motion" in path.stem:
        backend += "Motion"
    if "-q1" in path.stem:
        backend += "Q1"
    if "-q2" in path.stem:
        backend += "Q2"
    events = grouped["E"]
    expected = "".join(e[3] * int(e[4]) for e in events)
    assert expected and grouped["END"], "unfinished"
    if grouped["TYPING"]:
        assert grouped["TYPING"] == [["240", "40"]]
        assert expected == "i" + "xa" * 125 + "ax" * 21, "typing script mismatch"
        assert len(events) == 293
        assert all(e[-1] == "1" for e in events), "typing run lost focus"
        assert [int(seq) for seq, _ in grouped["DUE"]] == list(range(1, 294))
        phases = [(e[1], int(e[2])) for e in events]
        assert phases == [
            ("insert", 0),
            *(("type", i) for i in range(250)),
            *(("paced", i) for i in range(42)),
        ], "wrong phase or warmup"
    else:
        assert len(expected) in {509, 131, 88}, "truncated input script"
    width, height, drawables, sync = grouped["L"][0]
    if grouped["FULL"]:
        (full,) = grouped["FULL"]
        width, height, scale, hz, measured_sync = full
        assert int(width) > 0 and int(height) > 0 and float(scale) > 0
        assert int(hz) > 0 and measured_sync == sync
        surface = f"full {width}x{height} {scale}x {hz}Hz"
    else:
        assert [width, height] == ["1120", "740"], grouped["L"]
        surface = f"window {width}x{height}"
    # Desktop scripts use the same filename in separate output folders.
    # Keep different product workloads and presentation settings apart.
    if path.stem.startswith("product-"):
        workload = "typing" if grouped["TYPING"] else "mixed"
        cadence = "fixed" if grouped["DUE"] else "relative"
        if grouped["TIMER"]:
            assert grouped["TIMER"] == [["strict"]], "invalid timer marker"
            assert [seq for seq, _ in grouped["DUE"]] == [
                e[0] for e in events
            ], "strict timer requires matching deadlines"
            cadence = "strict"
        backend += f" {workload} {len(expected)} {cadence} {surface} drawables={drawables} sync={sync}"
        if grouped["AUTO_COMPLETION"]:
            assert grouped["AUTO_COMPLETION"] == [["off"]], "invalid completion setting"
            backend += " auto_completion=off"
        if grouped["FONT_SIZE"]:
            [[points]] = grouped["FONT_SIZE"]
            size = float(points)
            assert 8 <= size <= 64, "invalid font size"
            backend += f" font={size}"
    # GPUI 0.2.2 still presents cached scenes after the last input. These
    # callbacks must be contiguous through the final result; up to four
    # trailing acquisitions may still be in flight at process exit.
    ids = sorted(int(p[0]) for p in grouped["P"])
    assert ids == list(range(len(ids))), "gap in Metal callbacks"
    assert abs(len(grouped["P"]) - len(grouped["A"])) <= 4, "unmatched drawable count"
    assert "".join(k[0] for k in grouped["K"]) == expected, "key order"
    commands = {int(c[0]): c for c in grouped["C"]}
    assert len(commands) == len(expected) + 1
    assert (
        "".join(commands[i][1] for i in range(1, len(commands))) == expected
    ), "core order"
    assert all(c[-2] == "1" for c in commands.values()), "edit or position mismatch"
    ready = {int(s): float(t) for s, t in grouped["R"]}
    assert len(ready) == len(commands)
    presents = sorted(
        (float(d), int(s), float(q))
        for _, s, q, d in grouped["P"]
        if float(d) > 0 and int(s) < 2**63
    )
    assert presents
    if "-anim" in path.stem:
        # 48 rows, 8 fractional steps each. A presentation of an unchanged
        # scene is not a newly displayed step, even if the drawable is new.
        # A zero initial timestamp may occur for an occluded first drawable.
        # Animation has 40 warmup inputs and never contributes startup data.
        assert presents[0][1] <= 40
        assert len(events) == 88
        times = {}
        for d, s, _ in presents:
            if s >= 1000000:
                times.setdefault(s, d)
        assert max(times) == 1000383
        assert all(s <= 1000383 for s in times)
        sample = [d for s, d in times.items() if 1000024 <= s < 1000360]
        gaps = [(b - a) * 1000 for a, b in zip(sample, sample[1:])]
        print(path.stem, "displayed", len(sample), "of 336")
        return [], dict(
            backend=backend,
            run=path.stem,
            frames=len(sample),
            offered=336,
            fps=len(sample) / 2.8,
            frame_p50=pct(gaps, 50),
            frame_p95=pct(gaps, 95),
            over_12ms=sum(g > 12.5 for g in gaps),
            focused=sum(int(e[-1]) for e in events) / len(events),
        )
    assert presents[0][1] == 0
    assert presents[-1][1] == len(expected)
    assert all(
        b[1] >= a[1] for a, b in zip(presents, presents[1:])
    ), "out-of-order frames"
    assert all(q <= d for d, s, q in presents)
    stages = {"move": 10, "scroll": 40, "fast": 10, "type": 10, "paced": 2, "burst": 2}
    rows = []
    for s, name, i, ch, n, t, focus in events:
        s, i, n, t = int(s), int(i), int(n), float(t)
        if name not in stages or i < stages[name]:
            continue
        # Frames with a zero presentation timestamp were skipped. For coalesced
        # inputs record how long until a newer revision included their effect.
        onscreen, seq, queued = next(p for p in presents if p[1] >= s)
        first = s - n + 1
        sent = float(grouped["K"][first - 1][1])
        start = float(commands[first][2])
        done = float(commands[s][3])
        assert t <= sent <= start <= done <= queued <= onscreen
        rows.append(
            dict(
                backend=backend,
                run=path.stem,
                case=name,
                index=i,
                seq=s,
                focus=int(focus),
                newer=int(seq != s),
                presented=onscreen,
                dispatch=(sent - t) * 1e3,
                input_wait=(start - sent) * 1e3,
                editor=(done - start) * 1e3,
                ready=(ready[s] - t) * 1e3,
                render_wait=(queued - ready[s]) * 1e3,
                metal=(onscreen - queued) * 1e3,
                visible=(onscreen - t) * 1e3,
                stale=sum(
                    1 for d, v, q in presents if v < s and q >= ready[s] and q < queued
                ),
            )
        )
    mem = {l[0]: list(map(float, l[1:])) for l in grouped["M"]}
    idle, active, end = map(mem.get, ["idle", "active", "end"])

    def cpu(a, b):
        return 100 * (b[1] - a[1]) / (b[0] - a[0])

    res = dict(
        backend=backend,
        run=path.stem,
        keys=len(expected),
        startup=(presents[0][0] - float(grouped["BIN"][0][1])) * 1e3,
        idle_cpu=cpu(idle, active),
        active_cpu=cpu(active, end),
        footprint=end[2] / 2**20,
        rss=end[3] / 2**20,
        binary=float(grouped["BIN"][0][0]) / 2**20,
        frames=len(presents),
        acquired=len(grouped["A"]),
        callbacks=len(grouped["P"]),
        skipped=sum(float(d) == 0 for _, s, q, d in grouped["P"]),
        focus=sum(int(e[-1]) for e in events) / len(events),
    )
    return rows, res


def main():
    p = argparse.ArgumentParser()
    p.add_argument("logs", type=Path, nargs="+")
    p.add_argument("--out", type=Path)
    args = p.parse_args()
    data = []
    resources = []
    motion = []
    for path in args.logs:
        try:
            rows, res = analyze(path)
        except Exception:
            print("Failed validation", path, file=sys.stderr)
            raise
        if not rows:
            motion.append(res)
            continue
        data += rows
        resources.append(res)
        print(
            res["run"],
            "keys",
            res["keys"],
            "startup %.1f ms, idle %.2f%%, active %.1f%%, %.0f MiB footprint, focus %.2f"
            % (
                res["startup"],
                res["idle_cpu"],
                res["active_cpu"],
                res["footprint"],
                res["focus"],
            ),
            "acquired/callbacks",
            res["acquired"],
            res["callbacks"],
        )
    stats = []
    for be in dict.fromkeys(r["backend"] for r in data):
        for case in dict.fromkeys(r["case"] for r in data):
            sample = [r for r in data if r["backend"] == be and r["case"] == case]
            if not sample:
                continue
            out = dict(
                backend=be,
                case=case,
                n=len(sample),
                coalesced=sum(r["newer"] for r in sample),
                over_budget=sum(r["visible"] > BUDGET_MS for r in sample),
            )
            for col in (
                "dispatch",
                "input_wait",
                "editor",
                "ready",
                "render_wait",
                "metal",
                "visible",
                "stale",
            ):
                for rank in (50, 95):
                    out[f"{col}_p{rank}"] = pct([r[col] for r in sample], rank)
            stats.append(out)
            print(
                f"{be:10} {case:7} {len(sample):3} visible {out['visible_p50']:5.2f}/{out['visible_p95']:5.2f} ms core {out['editor_p50']:.2f} ready {out['ready_p50']:.2f} metal {out['metal_p50']:.2f} newer {out['coalesced']}"
            )
    if args.out:
        args.out.mkdir(exist_ok=True, parents=True)
        for name, items in [
            ("events", data),
            ("resources", resources),
            ("summary", stats),
            ("animation", motion),
        ]:
            if items:
                write(args.out / (name + ".csv"), items)


if __name__ == "__main__":
    main()
