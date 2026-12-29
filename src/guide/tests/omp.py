#!/usr/bin/env python3
"""Stands in for `omp --mode rpc` with no tools. Flare only needs streamed text."""
import json
import os
import sys

args = sys.argv[1:]
assert args[args.index("--mode") + 1] == "rpc"
assert "--no-tools" in args and "--no-session" in args
assert args[args.index("--system-prompt") + 1] == "briefing"
model = args[args.index("--model") + 1] if "--model" in args else "default"


def send(payload):
    print(json.dumps(payload), flush=True)


send({"type": "ready", "protocolVersion": 1, "supportedProtocolVersions": [1, 2]})
pending = None
for line in sys.stdin:
    frame = json.loads(line)
    kind = frame.get("type")
    ident = frame.get("id")
    if kind == "negotiate_protocol":
        send({"id": ident, "type": "response", "command": kind, "success": True})
    elif kind == "prompt":
        if model != "default":
            send({
                "id": ident,
                "type": "response",
                "command": "prompt",
                "success": False,
                "error": f"no {model}",
            })
            continue
        send({"id": ident, "type": "response", "command": "prompt", "success": True})
        if frame.get("message") == "stop me":
            pending = ident
            continue
        send({"type": "message_update", "assistantMessageEvent": {"type": "text_delta", "delta": os.getcwd()}})
        send({"type": "prompt_result", "id": ident, "status": "completed"})
    elif kind == "abort":
        send({"id": ident, "type": "response", "command": "abort", "success": True})
        if pending:
            send({"type": "message_update", "assistantMessageEvent": {"type": "text_delta", "delta": "late"}})
            send({"type": "prompt_result", "id": pending, "status": "aborted"})
            pending = None
