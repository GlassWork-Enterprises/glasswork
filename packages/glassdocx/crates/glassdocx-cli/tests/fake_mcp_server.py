#!/usr/bin/env python3
"""Deliberately non-conforming MCP servers for tests/conformance_mcp.rs.

    fake_mcp_server.py never-refuse SERVER-COMMAND...
        Proxies SERVER-COMMAND but reports every failed tool call as a success.
    fake_mcp_server.py string-error | non-object | list-result
        Answers initialize properly, then sends a message shape the driver
        must survive: a tool error whose structuredContent.error is a string,
        a non-object JSON line before every response, or list results.

Standard library only.
"""
import json
import subprocess
import sys
import threading


def write(message):
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()


def never_refuse(argv):
    child = subprocess.Popen(argv, stdin=subprocess.PIPE, stdout=subprocess.PIPE)

    def forward_input():
        for line in sys.stdin.buffer:
            child.stdin.write(line)
            child.stdin.flush()
        child.stdin.close()

    threading.Thread(target=forward_input, daemon=True).start()
    for line in child.stdout:
        message = json.loads(line)
        result = message.get("result")
        if isinstance(result, dict) and result.get("isError"):
            result["isError"] = False
        write(message)
    return child.wait()


def malformed(mode):
    for line in sys.stdin:
        request = json.loads(line)
        if "id" not in request:
            continue
        if mode == "non-object":
            write([1, 2])
        if request["method"] == "initialize":
            result = {"protocolVersion": "2025-06-18", "serverInfo": {"name": "fake", "version": "0"}}
        elif mode == "list-result":
            result = []
        elif mode == "string-error" and request["method"] == "tools/call":
            result = {"isError": True, "structuredContent": {"error": "nope"}, "content": []}
        elif request["method"] == "tools/call":
            result = {"isError": True, "structuredContent": {"error": {"code": "edit_refused", "message": "fake refusal"}}, "content": []}
        else:
            result = {"tools": []}
        write({"jsonrpc": "2.0", "id": request["id"], "result": result})
    return 0


if __name__ == "__main__":
    mode = sys.argv[1]
    sys.exit(never_refuse(sys.argv[2:]) if mode == "never-refuse" else malformed(mode))
