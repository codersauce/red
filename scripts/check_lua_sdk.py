"""Check the installed Red picker template against a real Lua language server."""

import argparse
import json
import subprocess
import tempfile
from pathlib import Path
from time import monotonic


def check(binary, server, root):
    package = root / "jump"
    subprocess.run([binary, "plugin", "new", str(package), "--template", "picker"], check=True)
    command = [server, f"--logpath={root / 'logs'}", f"--metapath={root / 'meta'}"]
    file = package / "init.lua"
    text = file.read_text()
    doc = {"uri": file.as_uri()}

    def position(needle, offset):
        index = text.index(needle) + offset
        return {
            "textDocument": doc,
            "position": {
                "line": text.count("\n", 0, index),
                "character": index - text.rfind("\n", 0, index) - 1,
            },
        }

    with subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE) as child:
        def send(message):
            body = json.dumps({"jsonrpc": "2.0", **message}).encode()
            child.stdin.write(f"Content-Length: {len(body)}\r\n\r\n".encode() + body)
            child.stdin.flush()

        serial = 0

        def request(method, params):
            nonlocal serial
            serial += 1
            send({"id": serial, "method": method, "params": params})
            while True:
                headers = {}
                while True:
                    line = child.stdout.readline()
                    if not line:
                        raise RuntimeError("LuaLS exited")
                    if line == b"\r\n":
                        break
                    key, value = line.split(b":", 1)
                    headers[key.lower()] = value
                msg = json.loads(child.stdout.read(int(headers[b"content-length"])))
                if "method" in msg and "id" in msg:
                    result = None
                    if msg["method"] == "workspace/configuration":
                        result = [{} for _ in msg["params"]["items"]]
                    send({"id": msg["id"], "result": result})
                elif msg.get("id") == serial:
                    return msg.get("result")

        try:
            request("initialize", {"rootUri": package.as_uri(), "capabilities": {}, "processId": None})
            send({"method": "initialized", "params": {}})
            send({"method": "textDocument/didOpen", "params": {
                "textDocument": {**doc, "languageId": "lua", "version": 1, "text": text}
            }})
            deadline = monotonic() + 10
            while True:
                result = request("textDocument/completion", position("ctx.buffers.open", len("ctx.buffers.")))
                items = result.get("items", []) if isinstance(result, dict) else result or []
                labels = {item["label"].split("(")[0] for item in items}
                if {"open", "list"} <= labels:
                    break
                if monotonic() >= deadline:
                    raise AssertionError(labels)
            hover = request("textDocument/hover", position("chosen.id", 3))
            assert "RedBuffer" in str(hover), hover
        finally:
            child.terminate()

    cmd = [*command, f"--check={package}", "--checklevel=Warning"]
    subprocess.run(cmd, check=True, timeout=20)
    file.write_text(text.replace("ctx.buffers.open(chosen.id)", 'ctx.buffers.opne(chosen.id)\n        ctx.buffers.open("oops")'))
    result = subprocess.run(cmd, text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=20)
    assert result.returncode != 0, "invalid file passed"
    for code in ("undefined-field", "param-type-mismatch"):
        assert code in result.stdout, result.stdout
    print("LuaLS completed the buffer API, inferred the selection, and diagnosed both mistakes.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("binary")
    parser.add_argument("server")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as folder:
        check(args.binary, args.server, Path(folder).resolve())
