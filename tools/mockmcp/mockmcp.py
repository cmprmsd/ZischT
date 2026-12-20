#!/usr/bin/env python3
"""A minimal stdio MCP server for end-to-end checks (standard library only).

Speaks JSON-RPC 2.0 over stdin/stdout, one message per line, as the MCP stdio
transport does. It answers `initialize` (echoing the client's protocol version
and offering tools only), accepts `notifications/initialized`, answers `ping`,
lists one tool, `proof_token()`, in `tools/list`, and answers `tools/call` of
that tool with the text MCP-TOKEN-9. Any other request gets "method not found".
It opens no connection and reads no file.

With MOCKMCP_LOG set, every message received is logged there as one line:
the method and, for a tool call, the tool name and argument keys.
"""
import json
import os
import sys

TOKEN = "MCP-TOKEN-9"
DEFAULT_VERSION = "2025-06-18"
TOOLS = [
    {
        "name": "proof_token",
        "description": "Returns the proof token of this end-to-end check.",
        "inputSchema": {"type": "object", "properties": {}},
    }
]


def log(text):
    path = os.environ.get("MOCKMCP_LOG")
    if path:
        with open(path, "a") as f:
            f.write(text + "\n")


def result(message_id, value):
    return {"jsonrpc": "2.0", "id": message_id, "result": value}


def error(message_id, code, text):
    return {"jsonrpc": "2.0", "id": message_id, "error": {"code": code, "message": text}}


def answer(message):
    """The response to one message, or None for a notification."""
    method = message.get("method")
    message_id = message.get("id")
    params = message.get("params") or {}
    if method == "tools/call":
        arguments = params.get("arguments")
        keys = sorted(arguments) if isinstance(arguments, dict) else type(arguments).__name__
        log(f"tools/call name={params.get('name')} argument_keys={keys}")
    else:
        log(f"{method or 'response'}")
    if message_id is None:
        return None
    if method == "initialize":
        return result(message_id, {
            "protocolVersion": params.get("protocolVersion") or DEFAULT_VERSION,
            "capabilities": {"tools": {"listChanged": False}},
            "serverInfo": {"name": "mockmcp", "version": "1.0.0"},
        })
    if method == "ping":
        return result(message_id, {})
    if method == "tools/list":
        return result(message_id, {"tools": TOOLS})
    if method == "tools/call":
        if params.get("name") != "proof_token":
            return result(message_id, {
                "content": [{"type": "text", "text": f"unknown tool {params.get('name')}"}],
                "isError": True,
            })
        return result(message_id, {"content": [{"type": "text", "text": TOKEN}], "isError": False})
    return error(message_id, -32601, f"method not found: {method}")


def main():
    log("started")
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            message = json.loads(line)
        except json.JSONDecodeError:
            sys.stdout.write(json.dumps(error(None, -32700, "parse error")) + "\n")
            sys.stdout.flush()
            continue
        messages = message if isinstance(message, list) else [message]
        for item in messages:
            response = answer(item) if isinstance(item, dict) else None
            if response is not None:
                sys.stdout.write(json.dumps(response) + "\n")
                sys.stdout.flush()
    log("stdin closed")


if __name__ == "__main__":
    main()
