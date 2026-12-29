#!/usr/bin/env python3
"""Stand-in for `omp --mode rpc`. No login or network."""
import json
import os
import sys

args = sys.argv[1:]
if args == ["--version"]:
    version = "omp/19.8.16"
    marker = os.path.join(os.path.dirname(sys.argv[0]), "version")
    if os.path.exists(marker):
        version = open(marker).read().strip()
    print(version)
    sys.exit()

assert "--mode" in args and args[args.index("--mode") + 1] == "rpc"


def send(payload):
    print(json.dumps(payload), flush=True)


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
        assert "read_file" in names and "write_file" in names
        send({"id": ident, "type": "response", "command": kind, "success": True, "data": {"toolNames": names}})
    elif kind == "get_state":
        send({"id": ident, "type": "response", "command": kind, "success": True, "data": {
            "model": {"id": "test-model", "provider": "test", "name": "Test"},
            "thinkingLevel": "low",
            "sessionId": "session",
        }})
    elif kind == "get_available_models":
        send({"id": ident, "type": "response", "command": kind, "success": True, "data": {"models": [
            {"id": "test-model", "provider": "test", "name": "Test", "description": "Mock"}
        ]}})
    elif kind == "get_available_thinking_levels":
        send({"id": ident, "type": "response", "command": kind, "success": True, "data": {"levels": ["low", "high"]}})
    elif kind == "set_model" or kind == "set_thinking_level":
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
        send({"type": "message_update", "assistantMessageEvent": {"type": "text_delta", "delta": "ok"}})
        send({"type": "prompt_result", "id": ident, "status": "completed", "agentInvoked": True, "sessionSettled": True})
    elif kind == "extension_ui_response" and pending:
        allowed = frame.get("value") == "Approve"
        send({"type": "message_update", "assistantMessageEvent": {"type": "text_delta", "delta": "yes" if allowed else "no"}})
        send({"type": "prompt_result", "id": pending, "status": "completed", "agentInvoked": True, "sessionSettled": True})
        pending = None
    elif kind == "host_tool_result" and pending:
        send({"type": "message_update", "assistantMessageEvent": {"type": "text_delta", "delta": "wrote"}})
        send({"type": "prompt_result", "id": pending, "status": "completed", "agentInvoked": True, "sessionSettled": True})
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
