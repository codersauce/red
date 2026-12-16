"""Measure the complete macOS Revide app without editing the shipping crate.

Run product.py --build once, then product.py product-1 direct-1 --out DIR.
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
import tomllib

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
TARGET = ROOT / "target"
OUT = TARGET / "lab" / "product"
PRODUCT = ROOT / "crates/revide"
EXE = OUT / "revide-product"

# Only generated in the disposable target directory. The control sends the
# native events to eframe as usual. The direct arm intercepts just the lab
# key set, publishing through the existing bridge with a single repaint.
PROBE = r"""
use crate::bridge::Request;
use eframe::UserEvent;
use red::headless::{InputEvent, KeyCode, KeyKind, RenderDelta};
use std::{cell::{Cell, RefCell}, io::Write};
use tokio::sync::mpsc;
use winit::{application::ApplicationHandler, event::{ElementState, StartCause, WindowEvent},
            event_loop::{ActiveEventLoop, EventLoop}, window::WindowId};

extern "C" {
    fn observe_init();
    fn observe_paint(seq: u64);
    fn observe_now() -> f64;
}
pub fn now() -> f64 { unsafe { observe_now() } }
pub fn init() { unsafe { observe_init() } }
pub fn paint(seq:u64) { unsafe { observe_paint(seq) } }

pub fn direct() -> bool {
    static MODE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| std::env::var_os("LAB_DIRECT").is_some())
}

pub fn character(message: &Request) -> Option<char> {
    match message {
        Request::Input(InputEvent::Key { code:KeyCode::Character(ch), .. }) => Some(*ch),
        _ => None,
    }
}
pub fn sent(ch:char) {
    std::io::stderr().write_all(format!("K {ch} {:.9}\n",now()).as_bytes()).unwrap();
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

thread_local! {
    static CHANNEL: RefCell<Option<mpsc::WeakSender<Request>>> = const {RefCell::new(None)};
    static ACK: Cell<Option<u64>> = const {Cell::new(None)};
}
pub fn register(tx:&mpsc::Sender<Request>) { CHANNEL.with(|t|t.replace(Some(tx.downgrade()))); }
fn sender() -> Option<mpsc::Sender<Request>> {
    CHANNEL.with(|t|t.borrow().as_ref().and_then(|tx|tx.upgrade()))
}
pub fn acknowledge(rev:u64) { ACK.with(|a|a.set(Some(rev))); }

fn dispatch(event:&WindowEvent) -> bool {
    let WindowEvent::KeyboardInput {event,is_synthetic:false,..}=event else {return false};
    let Some(text)=event.text.as_deref().or_else(|| event.logical_key.to_text()) else {return false};
    if !matches!(text,"h"|"j"|"k"|"l"|"i"|"a"|"x") {return false;}
    let Some(tx)=sender() else {return false;};
    if event.state==ElementState::Pressed {
        let ch=text.as_bytes()[0] as char;
        sent(ch);
        let key=InputEvent::Key {code:KeyCode::Character(ch),modifiers:vec![],key_kind:KeyKind::Press};
        assert!(tx.try_send(key.into()).is_ok(), "direct input queue full");
    }
    true
}

pub fn run(name:&str, options:eframe::NativeOptions, create:eframe::AppCreator<'static>) -> eframe::Result {
    if !direct() { return eframe::run_native(name,options,create); }
    let el=EventLoop::with_user_event().build()?;
    let app=eframe::create_native(name,options,create,&el);
    el.run_app(&mut Host(app))?;
    Ok(())
}

struct Host(eframe::EframeWinitApplication<'static>);
impl ApplicationHandler<UserEvent> for Host {
    fn window_event(&mut self,el:&ActiveEventLoop,id:WindowId,event:WindowEvent) {
        if dispatch(&event) {return}
        let redraw=matches!(event, WindowEvent::RedrawRequested);
        self.0.window_event(el,id,event);
        // The drawing pass has returned. Acknowledge just this revision
        // without drawing a second frame solely to send the acknowledgement.
        if redraw {
            if let Some(rev)=ACK.with(|a|a.take()) {
                if let Some(tx)=sender() {
                    assert!(tx.try_send(Request::Presented(rev)).is_ok(), "ack queue full");
                }
            }
        }
    }
    fn resumed(&mut self,el:&ActiveEventLoop){self.0.resumed(el)}
    fn suspended(&mut self,el:&ActiveEventLoop){self.0.suspended(el)}
    fn new_events(&mut self,el:&ActiveEventLoop,cause:StartCause){self.0.new_events(el,cause)}
    fn user_event(&mut self,el:&ActiveEventLoop,event:UserEvent){self.0.user_event(el,event)}
    fn about_to_wait(&mut self,el:&ActiveEventLoop){self.0.about_to_wait(el)}
    fn exiting(&mut self,el:&ActiveEventLoop){self.0.exiting(el)}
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
    patch(app, "    eframe::run_native(", "    probe::run(")
    patch(
        app,
        '        centered: cfg!(windows) && !eframe::storage_dir("Revide").is_some_and(|p| p.exists()),',
        """        centered: true,
        persist_window: false,
        persistence_path: Some(std::env::current_dir().unwrap().join("product.ron")),
        wgpu_options: eframe::egui_wgpu::WgpuConfiguration {
            desired_maximum_frame_latency: std::env::var("LAB_QUEUE").ok().map(|v|v.parse().unwrap()),
            ..Default::default()
        },""",
    )
    patch(app, ".with_inner_size([1100., 740.])", ".with_inner_size([1120., 740.])")
    patch(app, "struct App {", "struct App {\n    probe_seq: u64,")
    patch(
        app,
        "                Ok(b) => self.bridge = Some(b),",
        "                Ok(b) => { probe::register(&b.tx); self.bridge = Some(b) },",
    )
    patch(
        app,
        "                    self.retained = Some(rev);",
        "                    self.retained = Some(rev);\n                    self.probe_seq = frame.probe_seq;",
    )
    patch(
        app,
        """                    if let Some(last) = self.presented.replace(rev) {
                        self.pending.push_back(Request::Presented(last));
                    }
                    ctx.request_repaint();""",
        """                    if probe::direct() {
                        probe::acknowledge(rev);
                    } else {
                        if let Some(last) = self.presented.replace(rev) {
                            self.pending.push_back(Request::Presented(last));
                        }
                        ctx.request_repaint();
                    }""",
    )
    patch(
        app,
        "                if let Err(e) = b.tx.try_send(message) {",
        """                if let Some(ch)=probe::character(&message) {probe::sent(ch);}
                if let Err(e) = b.tx.try_send(message) {""",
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
        drop(pending);
        ctx.request_repaint_of(eframe::egui::ViewportId::ROOT);""",
        """        pending.scene = Some(scene);
        pending.probe_seq = trace.seq;
        drop(pending);
        if let Some(line)=log {trace.ready(line);}
        let root=eframe::egui::ViewportId::ROOT;
        if crate::probe::direct() {
            ctx.request_repaint_after_for(Duration::from_micros(1), root);
        } else {
            ctx.request_repaint_of(root);
        }""",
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
    for _, name, _, digest in [*dependencies, (0, "winit", False, None)]:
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


def run(name, out, smoke):
    backend = name.split("-")[0]
    if backend not in ("product", "direct"):
        raise ValueError("Use product-... or direct-... as the run name")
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
            HOME=tmp,
            XDG_CONFIG_HOME=tmp + "/config",
            XDG_CACHE_HOME=tmp + "/cache",
            XDG_DATA_HOME=tmp + "/data",
            XDG_STATE_HOME=tmp + "/state",
        )
        if backend == "direct":
            env.update(LAB_DIRECT="1", LAB_QUEUE="1")
        if "q1" in name or "q2" in name:
            env["LAB_QUEUE"] = "1" if "q1" in name else "2"
        if smoke:
            env["LAB_SMOKE"] = "1"
        with path.open("x") as f:
            print(
                f"BIN {EXE.stat().st_size} {time.monotonic():.9f}", file=f, flush=True
            )
            motion_flags = [] if "motion" in name else ["--no-motion"]
            result = subprocess.run(
                [EXE, *motion_flags, "--root", tmp, "bench.rs"],
                cwd=home,
                env=env,
                stdout=f,
                stderr=subprocess.STDOUT,
                timeout=18 if smoke else 45,
            )
        assert (home / "bench.rs").read_text() == source
    lines = path.read_text(errors="replace").splitlines()
    counts = {
        k: sum(l.startswith(k + " ") for l in lines)
        for k in ("E", "K", "C", "R", "U", "P", "END")
    }
    bad = [l for l in lines if l.startswith("C ") and l.split()[-2] != "1"]
    print(name, result.returncode, counts, "bad states", len(bad), bad[:2], flush=True)
    return (
        result.returncode == 0
        and counts["P"]
        and counts["END"]
        and counts["C"] == counts["K"] + 1 == (132 if smoke else 510)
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
    parser.add_argument("--smoke", action="store_true")
    parser.add_argument("--out", type=Path, default=TARGET / "lab/logs")
    parser.add_argument("names", nargs="*")
    opts = parser.parse_args()
    if opts.prepare or opts.build:
        src = prepare()
        if opts.build:
            build(src)
    if opts.names:
        opts.out.mkdir(exist_ok=True, parents=True)
        results = [run(name, opts.out, opts.smoke) for name in opts.names]
        raise SystemExit(0 if all(results) else 1)
