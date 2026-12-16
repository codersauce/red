"""Produce an offline interactive view of the measured distributions."""

from pathlib import Path
import argparse
import base64
import csv
import json
from statistics import median


def read(root, name):
    with (root / f"{name}.csv").open() as f:
        return list(csv.DictReader(f))


def bundle(root):
    events = read(root, "events")
    resources = read(root, "resources")
    frames = read(root, "animation") if (root / "animation.csv").exists() else []
    output = {}
    for be in sorted(set(r["backend"] for r in events)):
        tests = {}
        for name in sorted(set(r["case"] for r in events)):
            rows = [r for r in events if r["backend"] == be and r["case"] == name]
            if rows:
                tests[name] = [
                    [
                        round(float(r[c]), 4)
                        for c in (
                            "visible",
                            "ready",
                            "editor",
                            "metal",
                            "focus",
                            "newer",
                        )
                    ]
                    for r in rows
                ]
        measures = [r for r in resources if r["backend"] == be]
        context = {
            key: median(float(r[key]) for r in measures)
            for key in ("startup", "idle_cpu", "active_cpu", "binary", "rss", "keys")
        }
        context["runs"] = len(measures)
        fps = [float(r["fps"]) for r in frames if r["backend"] == be]
        context["fps"] = f"{min(fps):.1f}–{max(fps):.1f}" if fps else "—"
        output[be] = dict(summary=context, tests=tests)
    return output


def main():
    p = argparse.ArgumentParser()
    p.add_argument("paths", type=Path, nargs="+")
    p.add_argument("--out", type=Path, required=True)
    p.add_argument("--pixels", type=Path)
    args = p.parse_args()
    data = {}
    for path in args.paths:
        data.update(bundle(path))
    template = Path(__file__).with_name("report.html").read_text()
    if args.pixels:
        labels = {
            "optimized": "Optimized eframe and custom egui",
            "current": "GPUI standalone",
            "gpui": "GPUI 0.2.2",
            "rune": "Rune",
        }
        pictures = []
        for key, label in labels.items():
            png = args.pixels / f"{key}-capture.png"
            if png.is_file():
                encoded = base64.b64encode(png.read_bytes()).decode()
                pictures.append(
                    f'<details><summary>{label}</summary><img width="1120" style="max-width:100%;height:auto" alt="{label} after eight keys" src="data:image/png;base64,{encoded}"></details>'
                )
        if pictures:
            block = (
                """<section><h2>Actual rendered frames</h2><p class="note">Separate GPU readbacks after typing <strong>xax</strong> at the start of line 3. Compare the insertion point, Unicode text and fallback icons. The two egui captures are byte-identical.</p>"""
                + "".join(pictures)
                + "</section>"
            )
            template = template.replace("<footer>", block + "<footer>")
    args.out.write_text(
        template.replace("/*RESULTS*/null", json.dumps(data, separators=(",", ":")))
    )


if __name__ == "__main__":
    main()
