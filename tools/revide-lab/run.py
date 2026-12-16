"""Run each minimal frontend in a disposable workspace. No external UI scripting."""

from pathlib import Path
import argparse
import os
import subprocess
import tempfile
import time
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from foreground import countdown

LAB = Path(__file__).resolve().parents[2] / "target" / "lab"
BACKENDS = {
    "control": "egui-lab",
    "optimized": "egui-lab",
    "custom": "egui-lab",
    "gpui": "revide-gpui",
    "rune": "revide-rune",
    "current": "revide-gpui-current",
}


def run(name, dest, smoke):
    backend = name.split("-")[0]
    exe = LAB / BACKENDS[backend]
    path = dest / (name + ".log")
    if path.exists():
        raise ValueError(f"{path} already exists, choose a new run name")
    with tempfile.TemporaryDirectory(prefix="revide-lab-") as tmp:
        env = {
            k: v
            for k, v in os.environ.items()
            if not k.startswith(("LAB_", "RED_PERF"))
        }
        env.update(
            LAB_FOREGROUND="1",
            HOME=tmp,
            XDG_CONFIG_HOME=tmp + "/config",
            XDG_CACHE_HOME=tmp + "/cache",
            XDG_DATA_HOME=tmp + "/data",
            XDG_STATE_HOME=tmp + "/state",
            LAB_EGUI=backend,
        )
        if "capture" in name:
            env["LAB_CAPTURE"] = str((dest / (name + ".png")).resolve())
        if "anim" in name:
            env["LAB_ANIMATE"] = "1"
        if smoke:
            env["LAB_SMOKE"] = "1"
        if "q2" in name:
            env["LAB_QUEUE"] = "2"
        if "q1" in name:
            env["LAB_QUEUE"] = "1"
        with path.open("x") as f:
            t0 = time.monotonic()
            print(f"BIN {exe.stat().st_size} {t0:.9f}", file=f, flush=True)
            try:
                result = subprocess.run(
                    [exe],
                    cwd=tmp,
                    env=env,
                    stdout=f,
                    stderr=subprocess.STDOUT,
                    timeout=16 if smoke else 42,
                )
                status = result.returncode
            except subprocess.TimeoutExpired:
                status = "timeout"
    lines = path.read_text(errors="replace").splitlines()
    counts = {
        k: sum(l.startswith(k + " ") for l in lines)
        for k in ("E", "K", "C", "U", "A", "P", "END")
    }
    bad = [l for l in lines if l.startswith("C ") and l.split()[-2] != "1"]
    print(name, status, counts, "bad states", len(bad), bad[:2], flush=True)
    if status or not counts["P"]:
        print(
            *[
                l[:200]
                for l in lines
                if not l.startswith(("U ", "C ", "R ", "A ", "K "))
            ][-8:],
            sep="\n",
            flush=True,
        )
    expected = (
        8 if "capture" in name else 88 if "anim" in name else (131 if smoke else 509)
    )
    return (
        status == 0
        and counts["P"]
        and counts["C"] == counts["K"] + 1 == expected + 1
        and not bad
    )


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("names", nargs="+")
    p.add_argument(
        "--foreground",
        action="store_true",
        help="Allow scripted windows to use the foreground",
    )
    p.add_argument("--smoke", action="store_true")
    p.add_argument("--out", type=Path, default=LAB / "logs")
    args = p.parse_args()
    if not args.foreground:
        p.error(
            "Native runs take keyboard focus. Pass --foreground only when the desktop is free."
        )
    args.out.mkdir(exist_ok=True, parents=True)
    countdown(LAB / "librevidelab.dylib", len(args.names))
    ok = (run(name, args.out, args.smoke) for name in args.names)
    raise SystemExit(0 if all(ok) else 1)
