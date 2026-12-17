"""Build Red once using the locked Revide dependency graph on Apple Silicon."""

from pathlib import Path
import subprocess, os, json

here = Path(__file__).resolve().parent
root = here.parents[2]
os.chdir(root)
target = root / "target"
out = target / "lab"
out.mkdir(parents=True, exist_ok=True)


def run(*args):
    subprocess.run(args, check=True)


data = subprocess.check_output(
    [
        "cargo",
        "test",
        "--locked",
        "--release",
        "-p",
        "revide",
        "--no-run",
        "--message-format=json",
        "--target-dir",
        target,
    ]
)
libs = {}
paths = set()
for line in data.splitlines():
    d = json.loads(line)
    if d["reason"] == "compiler-artifact":
        for p in d["filenames"]:
            if p.endswith(".rlib"):
                libs[d["target"]["name"]] = p
    if d["reason"] == "build-script-executed":
        paths.update(d["linked_paths"])
flags = ["-Ldependency=" + str(target / "release/deps")] + [
    "-L" + path for path in sorted(paths)
]
for name in ("red", "tokio"):
    flags += ["--extern", name + "=" + libs[name]]
run(
    "clang",
    "-fobjc-arc",
    "-fblocks",
    "-O2",
    "-c",
    here / "observer.m",
    "-o",
    out / "observer.o",
)
lib = out / "librevidelab.dylib"
run(
    "rustc",
    "--crate-name",
    "revidelab",
    "--edition",
    "2021",
    "-O",
    "--crate-type",
    "cdylib",
    here / "core.rs",
    *flags,
    "-C",
    "link-arg=" + str(out / "observer.o"),
    "-C",
    "link-arg=-Wl,-install_name," + str(lib),
    "-lframework=AppKit",
    "-lframework=Metal",
    "-lframework=QuartzCore",
    "-o",
    lib
)
egui = [
    "rustc",
    "--edition",
    "2021",
    "-O",
    here.parent / "egui/src/main.rs",
    "-Ldependency=" + str(target / "release/deps"),
    "-Lnative=" + str(out),
    "-ldylib=revidelab",
]
for name in ("eframe", "egui_winit", "winit", "pollster"):
    egui += ["--extern", name + "=" + libs[name]]
run(*egui, "-o", out / "egui-lab")
