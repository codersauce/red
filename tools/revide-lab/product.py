"""Measure the complete macOS Revide app without editing the shipping crate.

Run product.py --build once, then product.py --foreground product-1 product-motion --out DIR.
Use --smoke for a short correctness check. The output goes to analyze.py.
Requires Python 3.11+, the pinned Red checkout, and the macOS SDK.
"""

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time
import sys
import tomllib

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from foreground import countdown

ROOT = HERE.parents[1]
TARGET = ROOT / "target"
OUT = TARGET / "lab" / "product"
PRODUCT = ROOT / "crates/revide"
EXE = OUT / "revide-live"

# Instrument only a scratch copy. Keep the live input, redraw and
# acknowledgement paths intact, including backpressure and retries.
PROBE = r"""
use crate::bridge::Request;
use red::headless::{InputEvent, KeyCode, RenderDelta};
use std::{io::Write, sync::atomic::{AtomicU64, Ordering}};
use tokio::sync::mpsc;

extern "C" {
    fn observe_init();
    fn observe_paint(seq: u64);
    fn observe_now() -> f64;
}
pub fn now() -> f64 { unsafe { observe_now() } }
pub fn init() { unsafe { observe_init() } }
pub fn paint(seq:u64) { unsafe { observe_paint(seq) } }

pub fn character(message: &Request) -> Option<char> {
    match message {
        Request::Input(InputEvent::Key { code:KeyCode::Character(ch), .. }) => Some(*ch),
        _ => None,
    }
}
// Take the timestamp before try_send so it precedes worker dispatch. Emit
// only accepted commands. A full queue can cause the same key to retry.
pub fn send(tx: &mpsc::Sender<Request>, message: Request, route: &str)
    -> Result<(), mpsc::error::TrySendError<Request>>
{
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let key = character(&message).map(|ch| (ch, now()));
    tx.try_send(message)?;
    if let Some((ch, timestamp)) = key {
        let seq = SEQ.fetch_add(1, Ordering::Relaxed) + 1;
        let line = format!("K {ch} {timestamp:.9}\nROUTE {seq} {route}\n");
        std::io::stderr().write_all(line.as_bytes()).unwrap();
    }
    Ok(())
}

#[derive(Default)]
pub struct Trace {
    pub seq: u64,
    col:usize, line:usize, insert:bool, typed:String, retained:Vec<String>,
}
impl Trace {
    // Retain the actual Red text for validation, including intermediate
    // states in a burst that the UI is allowed to coalesce.
    pub fn update(&mut self, delta:&RenderDelta, caret:Option<(usize,usize)>,
                  command:Option<(char,f64)>) -> Option<String> {
        let done = now();
        for row in &delta.lines {
            if self.retained.len() <= row.row {
                self.retained.resize(row.row+1,String::new());
            }
            self.retained[row.row].clone_from(&row.text);
        }
        let (ch, start)=command?;
        if ch != '-' { self.seq+=1; }
        if self.insert {
            self.typed.push(ch)
        } else {
            match ch {
                'h'=>self.col=self.col.saturating_sub(1), 'l'=>self.col+=1,
                'j'=>self.line+=1, 'k'=>self.line=self.line.saturating_sub(1),
                'i'=>self.insert=true, _=>{}
            }
        }
        let (x,y)=caret.unwrap_or((0,0));
        let valid=caret.is_some() && if !self.insert {
            self.retained.get(y).is_some_and(|s|s.contains(&format!("demo_{:04}(",self.line)))
                && x == 8+self.col
        } else {
            let prefix=self.retained.iter().take(y+1)
                .flat_map(|s|s.chars()).filter(|c|matches!(*c,'a'|'x')).collect::<String>();
            prefix.ends_with(&self.typed)
        };
        Some(format!("C {} {ch} {start:.9} {done:.9} {} {} {x} {y} {} {}\n",
            self.seq,delta.revision,delta.lines.len(),valid as u8,self.typed.len()))
    }
    pub fn ready(&self, line:String) {
        std::io::stderr().write_all(format!("R {} {:.9}\n{line}",self.seq,now()).as_bytes()).unwrap();
    }
}
"""


def patch(path, before, after):
    text = path.read_text()
    if text.count(before) != 1:
        raise RuntimeError(f"Review probe insertion point in {path}: {before!r}")
    path.write_text(text.replace(before, after))


def prepare():
    OUT.mkdir(exist_ok=True, parents=True)
    scratch = Path(tempfile.mkdtemp(prefix="source-", dir=OUT))
    src = scratch / "crates/revide/src"
    shutil.copytree(PRODUCT / "src", src)
    for resource in ["images", "packaging"]:
        (scratch / resource).symlink_to(ROOT / resource, target_is_directory=True)
    (src / "probe.rs").write_text(PROBE)
    app = src / "main.rs"
    bridge = src / "bridge.rs"
    patch(app, "mod accessibility;", "mod probe;\nmod accessibility;")
    patch(
        app,
        "    let opts = Options::parse();",
        "    let opts = Options::parse();\n    probe::init();",
    )
    patch(
        app,
        '        centered: cfg!(windows) && !eframe::storage_dir("Revide").is_some_and(|p| p.exists()),',
        """        centered: true,
        persist_window: false,
        persistence_path: Some(std::env::current_dir().unwrap().join("product.ron")),""",
    )
    patch(
        app,
        "desired_maximum_frame_latency: Some(1),",
        'desired_maximum_frame_latency: Some(std::env::var("LAB_QUEUE").map_or(1, |q| q.parse().unwrap())),',
    )
    patch(app, ".with_inner_size([1100., 740.])", ".with_inner_size([1120., 740.])")
    patch(app, "struct App {", "struct App {\n    probe_seq: u64,")
    patch(
        app,
        "                    self.retained = Some(rev);",
        "                    self.retained = Some(rev);\n                    self.probe_seq = frame.probe_seq;",
    )
    patch(
        src / "host.rs",
        "self.native.user_event(el, retry);",
        """std::io::Write::write_all(&mut std::io::stderr(), format!("YIELD {:.9}\\n",crate::probe::now()).as_bytes()).unwrap();
                    self.native.user_event(el, retry);""",
    )
    # Capture the order of window events without writing pointer coordinates,
    # composition contents or raw keyboard data. A blocker lasts until redraw.
    patch(
        src / "host.rs",
        "        self.queued = true;",
        """        let reason = match event {
            WindowEvent::CursorMoved{..} => "pointer",
            WindowEvent::ModifiersChanged(_) => "modifiers",
            WindowEvent::Focused(_) => "focus",
            WindowEvent::Ime(_) => "ime",
            WindowEvent::KeyboardInput{..} => "key",
            WindowEvent::Resized(_) => "resize",
            WindowEvent::Moved(_) => "move",
            WindowEvent::Occluded(_) => "occlusion",
            WindowEvent::CursorEntered{..} => "enter",
            WindowEvent::CursorLeft{..} => "leave",
            WindowEvent::MouseInput{..} => "button",
            WindowEvent::MouseWheel{..} => "wheel",
            _ => "other",
        };
        std::io::Write::write_all(&mut std::io::stderr(),format!("BLOCK {reason}\\n").as_bytes()).unwrap();
        self.queued = true;""",
    )
    patch(
        src / "host.rs",
        "        if self.queued || self.composing || (repeat && !held) {",
        """        let reason = if self.queued {"queued"}
            else if self.composing {"composing"}
            else if repeat && !held {"repeat"}
            else if text.is_none() {"text"}
            else if !root.app.borrow().accepts_text() {"app"}
            else if root.widget_owns_input() {"egui"}
            else if !root.ctx.input(|i| i.focused) {"focus"}
            else if !root.ctx.input(|i| i.modifiers.is_none()) {"modifiers"}
            else {"ready"};
        std::io::Write::write_all(&mut std::io::stderr(),format!("GATE {reason}\\n").as_bytes()).unwrap();
        if self.queued || self.composing || (repeat && !held) {""",
    )
    patch(
        src / "host.rs",
        "b.tx.try_send(input::text(ch, repeat))",
        'crate::probe::send(&b.tx, input::text(ch, repeat), "early")',
    )
    patch(
        app,
        "b.tx.try_send(message)",
        'probe::send(&b.tx, message, "fallback")',
    )
    patch(
        app,
        """            self.motion && !self.input.dragging(),
        );""",
        """            self.motion && !self.input.dragging(),
        );
        if !self.lines.is_empty() {probe::paint(self.probe_seq);}""",
    )
    patch(bridge, "pub struct Frame {", "pub struct Frame {\n    pub probe_seq: u64,")
    patch(
        bridge,
        "    let mut last_revision: Option<u64> = None;",
        """    let mut last_revision: Option<u64> = None;
    let mut trace=crate::probe::Trace::default();
    let command=std::cell::Cell::new(Some(('-',crate::probe::now())));""",
    )
    patch(
        bridge,
        "        let scene = core.presentation();",
        """        let scene = core.presentation();
        let log=trace.update(&frame,scene.caret.as_ref().map(|c|c.position),command.take());""",
    )
    patch(
        bridge,
        """        pending.scene = Some(scene);
        drop(pending);""",
        """        pending.scene = Some(scene);
        pending.probe_seq = trace.seq;
        drop(pending);
        if let Some(line)=log { trace.ready(line); }
        if defer { std::io::Write::write_all(&mut std::io::stderr(), b"DEFER\\n").unwrap(); }""",
    )
    patch(
        bridge,
        "            let delta = match request {",
        """            if let Some(ch)=request.as_ref().and_then(crate::probe::character) {
                command.set(Some((ch,crate::probe::now())));
            }
            let delta = match request {""",
    )
    print("Product scratch source", src, flush=True)
    return app


def build(app):
    # Select the exact direct dependencies from Cargo's optimized test graph.
    data = subprocess.check_output(
        [
            "cargo",
            "test",
            "--release",
            "--locked",
            "-p",
            "revide",
            "--no-run",
            "--message-format=json",
            "--target-dir",
            TARGET,
        ],
        cwd=ROOT,
    )
    artifacts, paths = {}, set()
    for line in data.splitlines():
        item = json.loads(line)
        if item["reason"] == "compiler-artifact":
            if item["target"]["name"] == "revide" and item["executable"]:
                key = Path(item["executable"]).name
            for name in item["filenames"]:
                if name.endswith(".rlib"):
                    artifacts.setdefault(item["target"]["name"], []).append(Path(name))
        if item["reason"] == "build-script-executed":
            paths.update(item["linked_paths"])
    # Different versions of a dependency may coexist in the graph. Cargo
    # fingerprints record exactly which rlib was used by the Revide target.
    cache = TARGET / "release/.fingerprint"
    dependencies = json.loads((cache / key / "test-bin-revide.json").read_text())[
        "deps"
    ]
    args = [
        "rustc",
        "--edition",
        "2021",
        "--crate-name",
        "revide",
        "-O",
        app,
        "-Ldependency=" + str(TARGET / "release/deps"),
    ]
    args += ["-L" + p for p in sorted(paths)]
    for _, name, _, digest in dependencies:
        if name == "build_script_build":
            continue
        choices = artifacts[name]
        if len(choices) > 1:
            hashes = {
                p.parent.name.split("-")[-1]
                for p in cache.glob("*/lib-" + name)
                if p.read_text() == digest.to_bytes(8, "little").hex()
            }
            choices = [lib for lib in choices if lib.stem.split("-")[-1] in hashes]
        (lib,) = choices
        args += ["--extern", f"{name}={lib}"]
    observer = OUT / "observer.o"
    subprocess.run(
        [
            "clang",
            "-fobjc-arc",
            "-fblocks",
            "-O2",
            "-c",
            HERE / "shared/observer.m",
            "-o",
            observer,
        ],
        check=True,
    )
    pkg = tomllib.loads((PRODUCT / "Cargo.toml").read_text())["package"]
    env = dict(
        os.environ,
        CARGO_PKG_VERSION=pkg["version"],
        CARGO_PKG_NAME=pkg["name"],
        CARGO_BIN_NAME="revide",
        CARGO_MANIFEST_DIR=str(PRODUCT),
    )
    subprocess.run(
        [
            *args,
            "-C",
            "link-arg=" + str(observer),
            "-lframework=AppKit",
            "-lframework=Metal",
            "-lframework=QuartzCore",
            "-o",
            EXE,
        ],
        check=True,
        cwd=ROOT,
        env=env,
    )


def run(
    name,
    out,
    smoke,
    no_vsync,
    fixed_cadence=False,
    metal_timing=False,
    typing=False,
    fullscreen=False,
    no_auto_completion=False,
    strict_timer=False,
    font_size=None,
):
    if not name.startswith("product-"):
        raise ValueError("Use a product-... run name")
    path = out / (name + ".log")
    source = "".join(
        f'fn demo_{i:04}() {{ let word = "Olá 東京"; println!("{{word}}"); }}\n'
        for i in range(10_000)
    )
    with tempfile.TemporaryDirectory(prefix="revide-product-") as tmp:
        home = Path(tmp)
        config = home / "config/red"
        config.mkdir(parents=True)
        (home / "bench.rs").write_text(source)
        (config / "config.toml").write_text(
            "disable_ai=true\nshow_whats_new=false\n[lsp]\nenabled=false\n"
            '[clipboard]\nenabled=false\n[updates]\nmode="off"\n'
            + ("[completion]\nauto_trigger=false\n" if no_auto_completion else "")
        )
        (config / "revide.toml").write_text(
            'updates="off"\nremember_workspaces=false\n'
        )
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
        )
        if "q1" in name or "q2" in name:
            env["LAB_QUEUE"] = "1" if "q1" in name else "2"
        if fullscreen:
            env["LAB_FULLSCREEN"] = "1"
        if typing:
            env["LAB_TYPING"] = "1"
            fixed_cadence = True
        if strict_timer:
            env["LAB_STRICT_TIMER"] = "1"
            fixed_cadence = True
        if fixed_cadence:
            env["LAB_FIXED_CADENCE"] = "1"
        if metal_timing:
            env["LAB_METAL_TIMING"] = "1"
        if smoke:
            env["LAB_SMOKE"] = "1"
        with path.open("x") as f:
            if no_auto_completion:
                print("AUTO_COMPLETION off", file=f)
            print(
                f"BIN {EXE.stat().st_size} {time.monotonic():.9f}", file=f, flush=True
            )
            flags = [] if "motion" in name else ["--no-motion"]
            if font_size is not None:
                flags.extend(["--font-size", str(font_size)])
                print("FONT_SIZE", font_size, file=f, flush=True)
            if no_vsync:
                flags.append("--no-vsync")
            result = subprocess.run(
                [EXE, *flags, "--root", tmp, "bench.rs"],
                cwd=home,
                env=env,
                stdout=f,
                stderr=subprocess.STDOUT,
                timeout=(18 if smoke else 26) + (4 if fullscreen else 0),
            )
        assert (home / "bench.rs").read_text() == source
    lines = path.read_text(errors="replace").splitlines()
    counts = {
        k: sum(l.startswith(k + " ") for l in lines)
        for k in ("E", "K", "C", "R", "U", "P", "END")
    }
    if fixed_cadence:
        counts["DUE"] = sum(line.startswith("DUE ") for line in lines)
    if metal_timing:
        stages = [line.split()[2] for line in lines if line.startswith("G ")]
        counts["render"] = stages.count("render")
        counts["present"] = stages.count("present")
    routes = [line.split()[1:] for line in lines if line.startswith("ROUTE ")]
    for route in ("early", "fallback"):
        counts[route] = sum(label == route for _, label in routes)
    expected = 293 if typing else (131 if smoke else 509)
    bad = [l for l in lines if l.startswith("C ") and l.split()[-2] != "1"]
    print(name, result.returncode, counts, "bad states", len(bad), bad[:2], flush=True)
    return (
        result.returncode == 0
        and counts["P"]
        and counts["END"]
        and (not fullscreen or any(line.startswith("FULL ") for line in lines))
        and (not fixed_cadence or counts["DUE"] == counts["E"])
        and (not strict_timer or lines.count("TIMER strict") == 1)
        and (not metal_timing or (counts["render"] and counts["present"]))
        and counts["early"] + counts["fallback"] == counts["K"]
        and [int(seq) for seq, _ in routes] == list(range(1, counts["K"] + 1))
        and counts["K"] == expected
        and counts["C"] == expected + 1
        and not bad
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--prepare", action="store_true", help="Generate scratch sources only"
    )
    parser.add_argument(
        "--build", action="store_true", help="Build an isolated Revide executable"
    )
    parser.add_argument(
        "--foreground",
        action="store_true",
        help="Allow the scripted test to use the foreground window",
    )
    parser.add_argument(
        "--no-vsync",
        action="store_true",
        help="Request unsynchronized presentation in the disposable app only (may cause tearing)",
    )
    parser.add_argument(
        "--font-size",
        type=float,
        help="Override the editor font size in points for this test only",
    )
    parser.add_argument(
        "--no-auto-completion",
        action="store_true",
        help="Keep the document caret active by disabling automatic completion in the test profile",
    )
    parser.add_argument(
        "--fixed-cadence",
        action="store_true",
        help="Schedule each input on a fixed timeline within its phase",
    )
    parser.add_argument(
        "--strict-timer",
        action="store_true",
        help="Use a strict dispatch timer for the test driver. Implies --fixed-cadence",
    )
    parser.add_argument(
        "--metal-timing",
        action="store_true",
        help="Measure render and present command buffer completion separately",
    )
    parser.add_argument(
        "--fullscreen",
        action="store_true",
        help="Use native macOS full screen for the script and return before closing",
    )
    workload = parser.add_mutually_exclusive_group()
    workload.add_argument("--smoke", action="store_true")
    workload.add_argument(
        "--typing",
        action="store_true",
        help="Measure 240 typing and 40 paced keys on fixed deadlines, plus warmup",
    )
    parser.add_argument("--out", type=Path, default=TARGET / "lab/logs")
    parser.add_argument("names", nargs="*")
    opts = parser.parse_args()
    if opts.font_size is not None and not 8 <= opts.font_size <= 64:
        parser.error("--font-size must be between 8 and 64 points")
    if opts.names and not opts.foreground:
        parser.error(
            "Native runs take keyboard focus. Pass --foreground only when the desktop is free."
        )
    if opts.prepare or opts.build:
        src = prepare()
        if opts.build:
            build(src)
    if opts.names:
        opts.out.mkdir(exist_ok=True, parents=True)
        if opts.fullscreen or opts.typing or opts.strict_timer:
            binary = EXE.read_bytes()
            if (
                (opts.fullscreen and b"LAB_FULLSCREEN" not in binary)
                or (opts.typing and b"LAB_TYPING" not in binary)
                or (opts.strict_timer and b"LAB_STRICT_TIMER" not in binary)
            ):
                parser.error("Rebuild the probe with --build to use this workload.")
        countdown(EXE, len(opts.names))
        results = (
            run(
                name,
                opts.out,
                opts.smoke,
                opts.no_vsync,
                opts.fixed_cadence,
                opts.metal_timing,
                opts.typing,
                opts.fullscreen,
                no_auto_completion=opts.no_auto_completion,
                strict_timer=opts.strict_timer,
                font_size=opts.font_size,
            )
            for name in opts.names
        )
        raise SystemExit(0 if all(results) else 1)
