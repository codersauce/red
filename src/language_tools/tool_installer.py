"""Isolated transfer and probe worker shared by Red and Red K1 (Python 3.9+).

One JSON request in, one result out. The host owns consent, staging lifetime,
cancellation and publication. Never import a module or script from the pack.
"""

import base64
import concurrent.futures
import gzip
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import urllib.parse
import urllib.request

MIB = 1024 * 1024
REGISTRY = os.environ.get("RED_NPM_REGISTRY", "https://registry.npmjs.org").rstrip("/")
GITHUB = r"[A-Za-z0-9_-]+/[A-Za-z0-9_.-]+"
NPM = r"(?:@[a-z0-9_-]+/)?[a-z0-9][a-z0-9._-]*"


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def digest(path):
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(MIB), b""):
            h.update(chunk)
    return h.hexdigest()


def inside(root, name):
    # Validate Windows paths even on Unix so that archives behave consistently.
    require(
        name and not name.startswith("/") and not re.search(r"[:\\\x00-\x1f]", name),
        "unsafe relative path",
    )
    parts = [p for p in name.split("/") if p not in ("", ".")]
    for p in parts:
        require(
            not p.endswith((".", " "))
            and not re.fullmatch(r"(?i:con|prn|aux|nul|lpt\d|com\d)(?:\..*)?", p),
            "unsafe archive member",
        )
    path = root.joinpath(*parts)
    require(path.resolve().is_relative_to(root), "path leaves the installation")
    return path


class ReleaseRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        url = urllib.parse.urlsplit(newurl)
        require(
            url.scheme == "https"
            and url.netloc
            in (
                "github.com",
                "api.github.com",
                "objects.githubusercontent.com",
                "release-assets.githubusercontent.com",
                "registry.npmjs.org",
            ),
            "unexpected download redirect",
        )
        return super().redirect_request(req, fp, code, msg, headers, newurl)


def connect(url):
    return urllib.request.build_opener(ReleaseRedirect()).open(url, timeout=30)


def check(spec):
    if "github" in spec:
        repo = spec["github"]
        require(
            re.fullmatch(GITHUB, repo) and repo.split("/")[1] not in (".", ".."),
            "invalid GitHub repository",
        )
        url = "https://api.github.com/repos/" + repo + "/releases/latest"
        field = "tag_name"
    else:
        require(re.fullmatch(NPM, spec["package"]), "invalid npm package")
        url = REGISTRY + "/" + spec["package"] + "/latest"
        field = "version"
    with connect(url) as f:
        release = json.loads(f.read(2 * MIB))
    version = release[field]
    require(
        not release.get("prerelease")
        and re.fullmatch(r"[\w.+/-]{1,96}", version, re.ASCII),
        "invalid upstream release",
    )
    return {"version": version}


def copy_limited(source, dest, limit):
    while True:
        chunk = source.read(min(limit + 1, MIB))
        if not chunk:
            return
        limit -= len(chunk)
        require(limit >= 0, "distribution exceeds size limit")
        dest.write(chunk)


def unpack(path, root):
    # Bound the whole tar stream, including pax headers. Reject links,
    # devices, overwrites and sparse files. Never replay permissions or owners.
    with tempfile.TemporaryFile() as tar:
        with gzip.open(path) as compressed:
            copy_limited(compressed, tar, 768 * MIB)
        tar.seek(0)
        with tarfile.open(fileobj=tar, mode="r:") as bundle:
            total = 0
            for i, member in enumerate(bundle):
                require(i < 50000, "too many files in archive")
                dest = inside(root, member.name)
                if member.isdir():
                    dest.mkdir(parents=True, exist_ok=True)
                    continue
                total += member.size
                require(
                    member.isfile()
                    and not member.issparse()
                    and member.size >= 0
                    and total <= 768 * MIB,
                    "unsupported file in archive",
                )
                # BSD tar includes AppleDouble metadata as ._file. K1 scans
                # module directories and would parse ._*.k1 as source.
                if dest.name.startswith("._"):
                    continue
                dest.parent.mkdir(parents=True, exist_ok=True)
                with bundle.extractfile(member) as src, dest.open("xb") as dst:
                    copy_limited(src, dst, member.size)
                if member.mode & 0o111:
                    dest.chmod(0o700)


def archive(spec, root):
    target = spec["target"]
    require(
        re.fullmatch(
            "https://github[.]com/"
            + GITHUB
            + r"/releases/download/[\w.+-]+/[\w.+-]+\.tar\.gz",
            target["url"],
            re.ASCII,
        )
        and ".." not in target["url"].split("/"),
        "expected a GitHub release tar.gz URL",
    )
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "release.tar.gz"
        with connect(target["url"]) as src, path.open("wb") as dst:
            copy_limited(src, dst, 256 * MIB)
        require(digest(path) == target["sha256"].lower(), "archive SHA-256 mismatch")
        unpack(path, root)
    executable = inside(root, target["executable"])
    require(executable.is_file(), "missing executable")
    if target.get("executable_sha256"):
        require(
            digest(executable) == target["executable_sha256"].lower(),
            "executable SHA-256 mismatch",
        )
    for name in target.get("required_paths", []):
        require(inside(root, name).exists(), "incomplete toolchain")
    result = {"executable": executable.relative_to(root).as_posix(), "plugins": {}}
    if target.get("k1_home"):
        home = inside(root, target["k1_home"])
        require((home / "modules/core").is_dir(), "missing K1 modules/core")
        result["k1_home"] = home.relative_to(root).as_posix()
    return result


def npm(spec, root):
    require(
        re.fullmatch(r"[a-zA-Z0-9_][a-zA-Z0-9_.-]*", spec["command"]),
        "invalid npm executable",
    )
    binary = shutil.which("npm")
    require(
        binary and shutil.which("node"), "Install Node.js with npm to use this package"
    )
    deps = [spec] + spec.get("plugins", [])
    require(len(deps) <= 16, "too many npm packages")
    versions = {}
    for dep in deps:
        name = dep["package"]
        require(
            re.fullmatch(NPM, name) and name not in versions,
            "invalid or duplicate npm package",
        )
        require(
            re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", dep["version"]),
            "expected an exact npm version",
        )
        require(
            dep["integrity"].startswith("sha512-")
            and len(base64.b64decode(dep["integrity"][7:], validate=True)) == 64,
            "missing npm integrity",
        )
        versions[name] = dep["version"]

    (root / "package.json").write_text(
        json.dumps({"private": True, "dependencies": versions})
    )
    env = {
        k: v for k, v in os.environ.items() if not k.lower().startswith("npm_config_")
    }
    # Do not inherit user npm settings or run postinstall scripts.
    for file in ("user", "global"):
        rc = root / (file + ".npmrc")
        rc.touch()
        env["npm_config_" + file + "config"] = str(rc)
    for name in ("cafile", "https_proxy", "http_proxy", "noproxy", "proxy"):
        setting = "npm_config_" + name
        if setting in os.environ:
            env[setting] = os.environ[setting]

    def run(*args):
        subprocess.run(
            [
                binary,
                *args,
                "--registry=" + REGISTRY,
                "--ignore-scripts",
                "--no-audit",
                "--no-fund",
                "--omit=dev",
            ],
            cwd=root,
            env=env,
            check=True,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            timeout=180,
        )

    run("install", "--package-lock-only", "--lockfile-version=3")
    locked = json.loads((root / "package-lock.json").read_bytes())["packages"]
    for dep in deps:
        entry = locked["node_modules/" + dep["package"]]
        require(
            entry.get("integrity") == dep["integrity"]
            and entry["version"] == dep["version"],
            "npm package integrity or version mismatch",
        )
    for name, entry in locked.items():
        if name:
            inside(root, name)
            require(
                entry.get("resolved", "").startswith(REGISTRY + "/")
                and entry.get("integrity", "").startswith("sha512-"),
                "npm dependency lacks registry URL or SHA-512 integrity",
            )
    run("ci")

    folder = root / "node_modules" / spec["package"]
    data = json.loads((folder / "package.json").read_bytes())
    bins = data["bin"]
    if isinstance(bins, str):
        bins = {spec["package"].split("/")[-1]: bins}
    entry = inside(folder, bins[spec["command"]])
    require(entry.is_file(), "missing npm executable")
    if os.name == "nt":
        entry = root / "node_modules/.bin" / (spec["command"] + ".cmd")
    plugins = {}
    for dep in deps[1:]:
        # Prettier resolves bare plugin names relative to the user's project.
        # Resolve the installed entry point instead, without importing it.
        resolved = subprocess.check_output(
            ["node", "-p", "require.resolve(process.argv[1])", dep["package"]],
            cwd=root,
            text=True,
            timeout=10,
        ).strip()
        plugins[dep["package"]] = Path(resolved).resolve().relative_to(root).as_posix()
    return {"executable": entry.relative_to(root).as_posix(), "plugins": plugins}


def initialize(proc, cwd):
    payload = json.dumps(
        {
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {"processId": None, "rootUri": cwd.as_uri(), "capabilities": {}},
        }
    ).encode()
    proc.stdin.write(b"Content-Length: %d\r\n\r\n" % len(payload) + payload)
    proc.stdin.flush()
    # Some servers send notifications before replying.
    for _ in range(64):
        length = 0
        for _ in range(32):
            line = proc.stdout.readline(4096)
            require(line, "language server closed stdout before initialization")
            if line.strip() == b"":
                break
            if line.lower().startswith(b"content-length:"):
                length = int(line.split(b":")[1])
        require(0 < length <= 8 * MIB, "invalid initialize response")
        result = json.loads(proc.stdout.read(length))
        if result.get("id") == 1 and "method" not in result:
            require(
                isinstance(result.get("result", {}).get("capabilities"), dict),
                "server did not provide LSP capabilities",
            )
            return
    raise ValueError("no LSP initialize response")


def probe(spec, root, result):
    executable = inside(root, result["executable"])
    result["sha256"] = digest(executable)
    # Run the downloaded program only after consent, in a scratch project,
    # without inherited credentials, plugins, or arbitrary probe arguments.
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp).resolve()
        env = {
            k: v
            for k, v in os.environ.items()
            if k.upper() in ("PATH", "SYSTEMROOT", "COMSPEC", "PATHEXT", "LANG")
        }
        env.update(HOME=tmp, USERPROFILE=tmp, TMP=tmp, TEMP=tmp, TMPDIR=tmp)
        if result.get("k1_home"):
            env["K1_HOME"] = str(inside(root, result["k1_home"]))
        if spec["role"] == "lsp":
            args = spec.get("args") or []
            require(
                args in ([], ["--stdio"])
                or (spec.get("command") == "rust-glancer" and args == ["lsp"]),
                "unsupported LSP probe arguments",
            )
            with subprocess.Popen(
                [str(executable), *args],
                cwd=tmp,
                env=env,
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                stderr=subprocess.DEVNULL,
            ) as proc:
                with concurrent.futures.ThreadPoolExecutor(1) as reader:
                    try:
                        reader.submit(initialize, proc, work).result(timeout=30)
                    finally:
                        proc.kill()
                        proc.wait()
        elif spec["role"] == "formatter" and spec.get("package") == "prettier":
            samples = {
                "css": "p{color:red}",
                "html": "<div>  hi </div>",
                "json": '{"n":1}',
                "php": "<?php echo  1;",
                "vue": "<template><b>Hello</b></template>",
                "svelte": "<p>Hello</p>",
            }
            language = spec["language"]
            args = []
            for plugin in result["plugins"].values():
                args.extend(["--plugin", str(inside(root, plugin))])
            args += ["--stdin-filepath", "probe." + language]
            with tempfile.TemporaryFile() as output:
                subprocess.run(
                    [str(executable), *args],
                    input=samples[language].encode(),
                    cwd=tmp,
                    env=env,
                    stdout=output,
                    stderr=subprocess.DEVNULL,
                    timeout=30,
                    check=True,
                )
                require(
                    0 < output.tell() < MIB, "formatter probe returned no usable output"
                )
        elif spec["role"] != "dependency":
            raise ValueError("unsupported formatter probe")
    require(result["sha256"] == digest(executable), "executable changed during test")


def main(spec):
    if spec.get("package"):
        require(
            re.fullmatch(
                r"https://[A-Za-z0-9.-]+(?::[0-9]+)?(?:/[A-Za-z0-9_./-]+)?", REGISTRY
            )
            and ".." not in REGISTRY.split("/"),
            "invalid RED_NPM_REGISTRY (expected HTTPS without credentials)",
        )
    if spec["action"] == "check":
        return check(spec)
    require(spec["action"] == "install", "unknown action")
    root = Path(spec["directory"]).resolve(strict=True)
    require(not any(root.iterdir()), "staging directory must be empty")
    if spec["method"] == "archive":
        result = archive(spec, root)
    elif spec["method"] == "npm":
        result = npm(spec, root)
    else:
        raise ValueError("unsupported installation method")
    if spec["method"] == "npm":
        tracked = [
            "package-lock.json",
            "node_modules/" + spec["package"] + "/package.json",
        ]
        tracked += list(result["plugins"].values())
        result["hashes"] = {name: digest(inside(root, name)) for name in tracked}
    probe(spec, root, result)
    return result


if __name__ == "__main__":
    try:
        print(json.dumps(main(json.loads(sys.stdin.buffer.readline(MIB)))))
    except Exception as error:
        print(f"{type(error).__name__}: {str(error)[:400]}", file=sys.stderr)
        sys.exit(1)
