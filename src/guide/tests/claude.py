#!/usr/bin/env python3
"""Stands in for `claude -p` with JSON lines.

It answers "stop me" and "cancel me" only when stopped: the first like a running prompt,
with late text and a result, the second like one in the queue, with neither.
"""
import json, os, sys

briefing = sys.argv[sys.argv.index("--system-prompt-file") + 1]
assert open(briefing).read() == "briefing"
model = sys.argv[sys.argv.index("--model") + 1]


def send(**message):
    print(json.dumps(message), flush=True)


def say(text):
    send(type="stream_event", event={"delta": {"type": "text_delta", "text": text}})


last = None
for line in sys.stdin:
    message = json.loads(line)
    if message["type"] == "user":
        last = message
        if model != "sonnet":
            send(type="result", is_error=True, api_error_status=404, result=f"no {model}")
        elif message["message"]["content"] not in ("stop me", "cancel me"):
            say(os.getcwd())
            send(type="result", is_error=False, result="")
        continue
    receipt = {"still_queued": [], "cancelled": []}
    queued = last and last["message"]["content"] == "cancel me"
    if queued:
        receipt["cancelled"].append(last["uuid"])
    reply = {"request_id": message["request_id"], "subtype": "success", "response": receipt}
    send(type="control_response", response=reply)
    if message["request"]["subtype"] == "interrupt" and not queued:
        say("late")
        send(type="result", is_error=True, result="interrupted")
