#!/usr/bin/env python3
"""Stands in for `codex app-server`.

It names a turn late, answers twice, and refuses a stop when the next turn runs already.
"""
import json, os, sys, time


def read():
    line = sys.stdin.readline()
    if not line:
        sys.exit(0)
    return json.loads(line)


def send(**message):
    print(json.dumps(message), flush=True)


def wait_for(method):
    while True:
        message = read()
        if message["method"] == method:
            return message


SETUP = {
    "initialize": {},
    "config/read": {"config": {"mcp_servers": {}}},
    "configRequirements/read": {"requirements": None},
    "model/list": {"data": []},
    "thread/start": {"thread": {"id": "thread"}, "model": "stand-in"},
}
for method, result in SETUP.items():
    send(id=wait_for(method)["id"], result=result)

turn, stop = 0, None
while True:
    question = wait_for("turn/start")["params"]["input"][0]["text"]
    turn += 1
    name = f"turn-{turn}"
    if question == "stop me":
        time.sleep(0.2)
    send(method="turn/started", params={"turn": {"id": name}})
    if stop:
        send(id=stop, error={"message": "no active turn"})
    if question != "stop me":
        for item, text in ("note", os.getcwd()), ("final", "again"):
            send(method="item/agentMessage/delta", params={"itemId": item, "delta": text})
            send(method="item/completed", params={"item": {"type": "agentMessage", "id": item}})
    interrupt = wait_for("turn/interrupt")
    assert interrupt["params"]["turnId"] == name
    stop = interrupt["id"]
    send(method="turn/completed", params={"turn": {"id": name, "status": "interrupted"}})
