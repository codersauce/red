#!/usr/bin/env python3
"""Replay the stream-json fields Red consumes. No login or network required."""
import json
import os
import sys

args = sys.argv[1:]
if args == ["--version"]:
    print("2.1.322 (Claude Code)")
    sys.exit()


def arg(key):
    return args[args.index(key) + 1]


native = os.environ["CLAUDE_CODE_ENTRYPOINT"] == "red-native"
assert arg("--tools") == ("Bash" if native else "")
assert arg("--permission-mode") == ("manual" if native else "dontAsk")
assert "Bash" not in arg("--allowedTools")
if native:
    assert arg("--permission-prompt-tool") == "stdio"
    assert "--session-id" in args or "--resume" in args
assert {"--strict-mcp-config", "--restricted", "--disable-slash-commands",
        "--replay-user-messages", "--include-partial-messages"} <= set(args)
assert native or os.environ["CLAUDE_CODE_ENTRYPOINT"] == "red"
assert "mcp__red__write_file" in arg("--allowedTools").split(",")
if "--settings" in args:
    with open(arg("--settings")) as f:
        settings = json.load(f)
    if native:
        rules = settings.pop("permissions", {})
        assert rules in ({}, {"ask": ["Bash"]})
    assert not (settings.keys() - {"model", "env", "apiKeyHelper"})
    assert "fixture-api-key" not in " ".join(args)

session = (arg("--resume") if "--resume" in args else
           arg("--session-id") if "--session-id" in args else "")
model, effort = "test-model", "medium"


def frame(kind, **fields):
    print(json.dumps(dict(type=kind, session_id=session, **fields)), flush=True)


def reply(id_, response, subtype="success"):
    frame("control_response", response=dict(subtype=subtype, request_id=id_, response=response))


def result(error=False):
    frame("result", user_message_uuid=turn, is_error=error, subtype="success",
          terminal_reason="api_error" if error else "completed", result="Done")


def write_call(ident, mismatch=False):
    payload = dict(path="note", content="edit", expected_revision=2)
    frame("assistant", user_message_uuid=turn, message=dict(content=[
        dict(type="tool_use", id=ident, name="mcp__red__write_file", input=payload)
    ]))
    if mismatch:
        payload["content"] = "unauthorized"
    msg = dict(method="tools/call", id=ident, params=dict(
        name="write_file", arguments=payload, _meta={"claudecode/toolUseId": ident}))
    frame("control_request", request_id=ident,
          request=dict(subtype="mcp_message", server_name="red", message=msg))


for line in sys.stdin:
    f = json.loads(line)
    if f["type"] == "control_request":
        req = f["request"]
        k, id_ = req["subtype"], f["request_id"]
        if k == "initialize":
            assert req["sdkMcpServers"] == ["red"]
            reply(id_, dict(models=[dict(value="default", displayName="Default",
                resolvedModel=model, supportedEffortLevels=["medium", "high"])]))
        elif k == "get_settings":
            reply(id_, dict(applied=dict(model=model, effort=effort)))
        elif k == "set_model":
            model = req["model"]
            reply(id_, dict(model=model))
        elif k == "apply_flag_settings":
            effort = req["settings"]["effortLevel"]
            reply(id_, {})
        elif k == "interrupt":
            assert req["cancel_queued"]
            if prompt == "queued":
                reply(id_, dict(still_queued=[], cancelled=[turn]))
            elif prompt == "rejected":
                reply(id_, dict(still_queued=[turn]))
                write_call("after-rejection")
            elif prompt == "failure":
                result(error=True)
                reply(id_, {}, subtype="error")
            else:
                result(error=True)
                reply(id_, dict(still_queued=[]))
    elif f["type"] == "user":
        turn, prompt = f["uuid"], f["message"]["content"]
        if prompt == "queued":
            continue
        tools = ["mcp__red__write_file"]
        if native or prompt == "unsafe":
            tools.append("Bash")
        frame("system", subtype="init", model=model, tools=tools,
              permissionMode="bypassPermissions" if prompt == "bypass" else "default",
              mcp_servers=[dict(name="red", source="sdk", status="connected")],
              capabilities=["interrupt_receipt_v1", "interrupt_cancel_queued_v1"])
        frame("user", isReplay=True, uuid=turn)
        if prompt in ["automatic", "policy-denial"]:
            denied = prompt == "policy-denial"
            assert native and not rules
            frame("assistant", user_message_uuid=turn, message=dict(content=[
                dict(type="tool_use", id="auto", name="Bash", input=dict(command="pwd"))]))
            frame("user", message=dict(content=[dict(type="tool_result", tool_use_id="auto",
                  is_error=denied, content="Permission denied" if denied else "/workspace")]))
            result()
        elif prompt.startswith("bash"):
            if prompt == "bash-always":
                assert rules == {"ask": ["Bash"]}
            payload = dict(command="cargo test")
            if prompt == "bash-background":
                payload["run_in_background"] = True
            if prompt == "bash-override":
                payload["dangerouslyDisableSandbox"] = True
            frame("assistant", user_message_uuid=turn, message=dict(content=[
                dict(type="tool_use", id="cmd", name="Bash", input=payload)]))
            if prompt == "bash-mismatch":
                payload["command"] = "other"
            frame("control_request", request_id="ask", request=dict(
                subtype="can_use_tool", tool_name="Bash", tool_use_id="cmd", input=payload))
            if prompt == "bash-reused":
                frame("control_request", request_id="ask", request=dict(
                    subtype="can_use_tool", tool_name="Bash", tool_use_id="cmd", input=payload))
        elif prompt in ["unsafe", "write", "mismatch", "rejected", "hold"]:
            write_call("original", mismatch=prompt=="mismatch")
        elif prompt == "crash":
            sys.exit(1)
        elif prompt == "normal":
            frame("stream_event", event=dict(delta=dict(type="text_delta", text="Done")))
            result()
        elif prompt == "api-error":
            result(error=True)
    elif f["type"] == "control_response":
        answer = f["response"]
        if prompt.startswith("bash"):
            allowed = prompt in ["bash", "bash-error", "bash-always"]
            assert answer["request_id"] == "ask"
            assert answer["response"]["behavior"] == ("allow" if allowed else "deny")
            if allowed:
                assert answer["response"]["updatedInput"] == payload
            frame("user", message=dict(content=[dict(type="tool_result", tool_use_id="cmd",
                  is_error=not allowed or prompt == "bash-error",
                  content="Exit code 7" if prompt == "bash-error" else "passed" if allowed else "denied")]))
            result()
            continue
        if prompt == "rejected" and answer["request_id"] == "original":
            continue
        value = answer["response"]["mcp_response"]["result"]
        assert value["isError"] == (prompt == "mismatch")
        result()
