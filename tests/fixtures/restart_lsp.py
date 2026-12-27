"""Scripted LSP peer for restart tests: restart_lsp.py <name> <folder>.

Files in the folder switch its behavior on, and `events.jsonl` records what it got:
- `<name>.starting`: it never answers the first request, so that it doesn't get ready.
- `<name>.stuck`: it never answers hovers or a shutdown, and ignores closed input.
- `<name>.late`: it holds hovers back and answers them when it is told to shut down.
- `<name>.crash`: it exits on the next change.
- `<name>.problem`: it writes the file's text to stderr when a document opens and after
  every change.

It finds no definitions.
"""
import json
import os
import pathlib
import sys
import time

name = sys.argv[1]
folder = pathlib.Path(sys.argv[2])
held = []


def on(switch):
    return (folder / f"{name}.{switch}").exists()


def record(event):
    # One write, because several servers append to the same file.
    line = json.dumps({"server": name, "pid": os.getpid(), **event}) + "\n"
    with open(folder / "events.jsonl", "ab", buffering=0) as events:
        events.write(line.encode())


def read_message():
    length = 0
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            return None
        if line in (b"\r\n", b"\n"):
            return json.loads(sys.stdin.buffer.read(length))
        key, value = line.decode().split(":", 1)
        if key.lower() == "content-length":
            length = int(value)


def send(message):
    body = json.dumps({"jsonrpc": "2.0", **message}).encode()
    sys.stdout.buffer.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
    sys.stdout.buffer.flush()


def publish(uri, text):
    place = {"line": 0, "character": 0}
    diagnostic = {"range": {"start": place, "end": place}, "severity": 1, "message": text}
    send({"method": "textDocument/publishDiagnostics", "params": {"uri": uri, "diagnostics": [diagnostic]}})


def report_problem():
    if on("problem"):
        problem = (folder / f"{name}.problem").read_text()
        print(f"{name} lsp: {problem} (request {time.time_ns()})", file=sys.stderr, flush=True)


def answer_hover(ident):
    send({"id": ident, "result": {"contents": f"{name} {os.getpid()}"}})


record({"method": "start"})
while True:
    message = read_message()
    if message is None:
        while on("stuck"):
            time.sleep(0.05)
        break
    method = message.get("method")
    params = message.get("params") or {}
    document = params.get("textDocument", {})
    changes = params.get("contentChanges") or [{}]
    record({"method": method, "uri": document.get("uri"), "text": document.get("text", changes[-1].get("text"))})
    if method == "initialize" and not on("starting"):
        capabilities = {"textDocumentSync": 1, "hoverProvider": True, "definitionProvider": True}
        send({"id": message["id"], "result": {"capabilities": capabilities}})
    elif method == "textDocument/didOpen":
        send({"method": "$/progress", "params": {"token": "load", "value": {"kind": "begin", "title": "Loading"}}})
        publish(document["uri"], f"{name} {os.getpid()}")
        report_problem()
    elif method == "textDocument/didChange":
        if on("crash"):
            sys.exit(3)
        report_problem()
    elif method == "textDocument/definition":
        send({"id": message["id"], "result": None})
    elif method == "textDocument/hover":
        if on("late"):
            held.append((message["id"], document["uri"]))
        elif not on("stuck"):
            answer_hover(message["id"])
    elif method == "shutdown" and not on("stuck"):
        for ident, uri in held:
            answer_hover(ident)
            publish(uri, f"late {name}")
        send({"id": message["id"], "result": None})
    elif method == "exit" and not on("stuck"):
        break
