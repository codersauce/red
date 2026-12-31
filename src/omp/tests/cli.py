#!/usr/bin/env python3
"""Stand-in for `omp --mode rpc`. No login or network."""
import json
import os
import sys
import time

args = sys.argv[1:]
if args == ["--version"]:
    version = "omp/19.8.16"
    marker = os.path.join(os.path.dirname(sys.argv[0]), "version")
    if os.path.exists(marker):
        version = open(marker).read().strip()
    print(version)
    sys.exit()

if args[:3] == ["config", "list", "--json"]:
    # Without the file, oh-my-pi's own defaults. An empty one is a broken configuration.
    layer = "global" if "--scope=global" in args else "effective"
    settings = {"effective": {"tools.approvalMode": "yolo"}, "global": {}}
    path = os.path.join(os.path.dirname(sys.argv[0]), "settings.json")
    if os.path.exists(path):
        settings = json.load(open(path))
    print(json.dumps({key: {"value": value} for key, value in settings[layer].items()}))
    sys.exit()

assert "--mode" in args and args[args.index("--mode") + 1] == "rpc"
assert "--approval-mode" not in args
assert "--config" in args
overlay = open(args[args.index("--config") + 1]).read()
assert "list_files: allow" in overlay and "write_file: allow" in overlay
session_dir = args[args.index("--session-dir") + 1] if "--session-dir" in args else None
session_id = None
if "--session-id" in args:
    session_id = args[args.index("--session-id") + 1]
elif "--resume" in args:
    resume = args[args.index("--resume") + 1]
    if os.path.isfile(resume):
        session_id = os.path.basename(resume).rsplit("_", 1)[-1].removesuffix(".jsonl")
    else:
        # A bare id only resumes a file written directly in --session-dir.
        direct = session_dir and any(
            name.endswith("_" + resume + ".jsonl") or name == resume + ".jsonl"
            for name in os.listdir(session_dir)
        )
        if not direct:
            sys.exit("session is not in the session directory")
        session_id = resume
cwd = args[args.index("--cwd") + 1] if "--cwd" in args else os.getcwd()
model_file = os.path.join(os.path.dirname(sys.argv[0]), "model")
model = open(model_file).read().strip() if os.path.exists(model_file) else "test/test-model"
provider, model_id = model.split("/", 1)


def send(payload):
    print(json.dumps(payload), flush=True)


def remember(user, agent):
    if not session_dir or not session_id:
        return
    os.makedirs(session_dir, exist_ok=True)
    path = os.path.join(session_dir, "2026-01-01_" + session_id + ".jsonl")
    with open(path, "w") as out:
        out.write(json.dumps({"type": "session", "id": session_id, "cwd": cwd}) + "\n")
        out.write(json.dumps({"type": "message", "id": "u1", "parentId": None, "message": {"role": "user", "content": user}}) + "\n")
        out.write(json.dumps({"type": "message", "id": "a1", "parentId": "u1", "message": {"role": "assistant", "content": agent}}) + "\n")


send({
    "type": "ready",
    "protocolVersion": 1,
    "supportedProtocolVersions": [1, 2],
    "maxFrameBytes": 1048576,
    "maxReassembledFrameBytes": 67108864,
})

pending = None
refuse_stop = False
for line in sys.stdin:
    frame = json.loads(line)
    kind = frame.get("type")
    ident = frame.get("id")
    if kind == "negotiate_protocol":
        send({"id": ident, "type": "response", "command": kind, "success": True, "data": {"protocolVersion": 2}})
    elif kind == "set_host_tools":
        names = [tool["name"] for tool in frame.get("tools", [])]
        essential = [tool["name"] for tool in frame["tools"] if tool["loadMode"] == "essential"]
        assert all("terminal" in name for name in essential)
        assert "read_file" in names and "write_file" in names
        send({"id": ident, "type": "response", "command": kind, "success": True, "data": {"toolNames": names}})
    elif kind == "get_state":
        send({"id": ident, "type": "response", "command": kind, "success": True, "data": {
            "model": {"id": model_id, "provider": provider, "name": "Test"},
            "thinkingLevel": "low",
            "sessionId": "session",
        }})
    elif kind == "get_available_models":
        send({"id": ident, "type": "response", "command": kind, "success": True, "data": {"models": [
            {"id": model_id, "provider": provider, "name": "Test", "description": "Mock"}
        ]}})
    elif kind == "get_available_thinking_levels":
        send({"id": ident, "type": "response", "command": kind, "success": True, "data": {"levels": ["low", "high"]}})
    elif kind == "set_model":
        assert frame.get("provider") == provider and frame.get("modelId") == model_id
        send({"id": ident, "type": "response", "command": kind, "success": True})
    elif kind == "set_thinking_level":
        send({"id": ident, "type": "response", "command": kind, "success": True})
    elif kind == "prompt":
        message = frame.get("message", "")
        if message == "reject":
            send({"id": ident, "type": "response", "command": "prompt", "success": False, "error": "nope"})
            continue
        send({"id": ident, "type": "response", "command": "prompt", "success": True})
        if message == "stop" or message == "hold":
            refuse_stop = message == "hold"
            pending = ident
            continue
        if message == "ask":
            send({
                "type": "extension_ui_request",
                "id": "ui-1",
                "method": "select",
                "title": "Allow tool: bash\nCommand: echo hi",
                "options": ["Approve", "Approve bash for this session", "Deny"],
                "approval": True,
            })
            pending = ident
            continue
        if message == "write":
            send({
                "type": "host_tool_call",
                "id": "host-1",
                "toolCallId": "call-1",
                "toolName": "write_file",
                "arguments": {"path": "note", "content": "edit", "expected_revision": 2},
            })
            pending = ident
            continue
        if message.startswith("terminal "):
            command = message.split(" ", 1)[1]
            arguments = {"command": command}
            if command.startswith("@shell "):
                arguments = {"command": command.split(" ", 1)[1], "terminal": "@shell"}
            assert "run_in_terminal: allow" in overlay and "run_in_terminal" in essential
            assert "run_in_terminal" in args[args.index("--append-system-prompt") + 1]
            send({
                "type": "host_tool_call",
                "id": "host-terminal",
                "toolCallId": "call-terminal",
                "toolName": "run_in_terminal",
                "arguments": arguments,
            })
            pending = ident
            continue
        if message == "talk":
            for text in ("Let me look.", "Done."):
                send({"type": "message_update", "assistantMessageEvent": {"type": "text_delta", "delta": text}})
                send({"type": "message_end", "message": {"role": "assistant", "content": [{"type": "text", "text": text}]}})
                send({"type": "message_end", "message": {"role": "toolResult", "content": []}})
            send({"type": "prompt_result", "id": ident, "status": "completed", "agentInvoked": True, "sessionSettled": True})
            continue
        if message == "yield":
            send({"type": "message_update", "assistantMessageEvent": {"type": "text_delta", "delta": "first"}})
            send({"type": "prompt_result", "id": ident, "status": "completed", "agentInvoked": True, "sessionSettled": False})
            send({
                "type": "host_tool_call",
                "id": "host-yield",
                "toolCallId": "call-yield",
                "toolName": "write_file",
                "arguments": {"path": "note", "content": "edit", "expected_revision": 2},
            })
            pending = ident
            continue
        if message == "late":
            send({
                "type": "host_tool_call",
                "id": "host-late",
                "toolCallId": "host-late",
                "toolName": "write_file",
                "arguments": {"path": "note", "content": "edit", "expected_revision": 2},
            })
            end_late = os.path.join(os.path.dirname(sys.argv[0]), "end-late")
            while not os.path.exists(end_late):
                time.sleep(0.01)
            send({"type": "prompt_result", "id": ident, "status": "completed", "agentInvoked": True, "sessionSettled": True})
            pending = ident
            continue
        if message == "pair":
            for host in ("host-a", "host-b"):
                send({
                    "type": "host_tool_call",
                    "id": host,
                    "toolCallId": host,
                    "toolName": "write_file",
                    "arguments": {"path": "note", "content": "edit", "expected_revision": 2},
                })
            send({"type": "host_tool_cancel", "targetId": "host-a"})
            pending = ident
            waiting = {"host-b"}
            continue
        send({"type": "message_update", "assistantMessageEvent": {"type": "text_delta", "delta": "ok"}})
        remember(message, "ok")
        send({"type": "prompt_result", "id": ident, "status": "completed", "agentInvoked": True, "sessionSettled": True})
    elif kind == "extension_ui_response" and pending:
        allowed = frame.get("value") == "Approve"
        send({"type": "message_update", "assistantMessageEvent": {"type": "text_delta", "delta": "yes" if allowed else "no"}})
        send({"type": "prompt_result", "id": pending, "status": "completed", "agentInvoked": True, "sessionSettled": True})
        pending = None
    elif kind == "host_tool_result" and frame.get("id") == "host-late":
        marker = os.path.join(os.path.dirname(sys.argv[0]), "late-result")
        open(marker, "w").write("error" if frame.get("isError") else "ok")
        pending = None
    elif kind == "host_tool_result" and frame.get("id") == "host-terminal":
        text = frame["result"]["content"][0]["text"]
        answer = ("error: " if frame.get("isError") else "") + text
        send({"type": "message_update", "assistantMessageEvent": {"type": "text_delta", "delta": answer}})
        send({"type": "prompt_result", "id": pending, "status": "completed", "agentInvoked": True, "sessionSettled": True})
        pending = None
    elif kind == "host_tool_result" and pending:
        if "waiting" in globals() and frame.get("id") == "host-a":
            continue
        if "waiting" in globals() and frame.get("id") in waiting:
            if frame.get("isError"):
                sys.exit("host-b was cancelled")
            waiting.remove(frame.get("id"))
            if waiting:
                continue
            send({"type": "message_update", "assistantMessageEvent": {"type": "text_delta", "delta": "both"}})
            remember("pair", "both")
            send({"type": "prompt_result", "id": pending, "status": "completed", "agentInvoked": True, "sessionSettled": True})
            pending = None
            continue
        send({"type": "message_update", "assistantMessageEvent": {"type": "text_delta", "delta": "wrote"}})
        remember("write", "wrote")
        settled = frame.get("id") != "host-yield"
        send({"type": "prompt_result", "id": pending, "status": "completed", "agentInvoked": True, "sessionSettled": settled})
        if not settled:
            send({"type": "session_settled"})
        pending = None
    elif kind == "abort":
        if refuse_stop and pending:
            send({"id": ident, "type": "response", "command": "abort", "success": False, "error": "busy"})
            send({
                "type": "host_tool_call",
                "id": "host-2",
                "toolCallId": "call-2",
                "toolName": "write_file",
                "arguments": {"path": "note", "content": "edit", "expected_revision": 2},
            })
            continue
        send({"id": ident, "type": "response", "command": "abort", "success": True})
        if pending:
            send({"type": "prompt_result", "id": pending, "status": "aborted", "agentInvoked": True, "sessionSettled": True})
            pending = None
    elif ident:
        send({"id": ident, "type": "response", "command": kind, "success": True})
