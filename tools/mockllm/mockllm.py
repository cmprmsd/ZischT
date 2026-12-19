#!/usr/bin/env python3
"""Scripted OpenAI-compatible provider for end-to-end checks.

Serves POST /v1/chat/completions as a stream. The script is a JSON list of
rounds; round n answers the n-th request:

    {"text": "...", "tool_calls": [{"name": "...", "arguments": {...}}]}

Text is streamed in three-character chunks, each tool call's arguments in two
fragments. Requests beyond the script are answered {"text": "script exhausted"}.
A string argument "{{command_id}}" is replaced by the command_id named in the
request's last tool message ("... (command_id <id>) ..."), so a script can wait
for a command whose id the terminal chose.

Each request is appended to the log as one JSON line: its number, model,
message roles, offered tool names, and the last message's role and content.
"""
import argparse
import itertools
import json
import re
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

EXHAUSTED = {"text": "script exhausted"}
COMMAND_ID = re.compile(r"command_id ([^)\s]+)")
PLACEHOLDER = "{{command_id}}"


def last_command_id(messages):
    """The command_id in the last tool message that names one, if any."""
    for message in reversed(messages):
        if message.get("role") == "tool":
            match = COMMAND_ID.search(str(message.get("content") or ""))
            if match:
                return match.group(1)
    return None


def fill(value, command_id):
    """Replaces the command_id placeholder in every string of value."""
    if isinstance(value, str):
        return value.replace(PLACEHOLDER, command_id) if command_id is not None else value
    if isinstance(value, list):
        return [fill(item, command_id) for item in value]
    if isinstance(value, dict):
        return {key: fill(item, command_id) for key, item in value.items()}
    return value


def chunk(delta, finish_reason=None):
    return {
        "id": "chatcmpl-mock",
        "object": "chat.completion.chunk",
        "model": "mock",
        "choices": [{"index": 0, "delta": delta, "finish_reason": finish_reason}],
    }


def round_chunks(round_, number, command_id):
    """The stream chunks answering one request with this round."""
    chunks = [chunk({"role": "assistant"})]
    text = round_.get("text") or ""
    for start in range(0, len(text), 3):
        chunks.append(chunk({"content": text[start:start + 3]}))
    calls = round_.get("tool_calls") or []
    for index, call in enumerate(calls):
        arguments = json.dumps(fill(call.get("arguments", {}), command_id))
        middle = max(1, len(arguments) // 2)
        chunks.append(chunk({"tool_calls": [{
            "index": index,
            "id": f"call_{number}_{index}",
            "type": "function",
            "function": {"name": call["name"], "arguments": arguments[:middle]},
        }]}))
        chunks.append(chunk({"tool_calls": [{
            "index": index,
            "function": {"arguments": arguments[middle:]},
        }]}))
    chunks.append(chunk({}, "tool_calls" if calls else "stop"))
    return chunks


def log_entry(number, body):
    messages = body.get("messages") or []
    last = messages[-1] if messages else {}
    return {
        "n": number,
        "model": body.get("model"),
        "roles": [message.get("role") for message in messages],
        "tools": [tool.get("function", {}).get("name") for tool in body.get("tools") or []],
        "last_role": last.get("role"),
        "last_content": last.get("content"),
    }


def make_server(host: str, port: int, script_path: str, log_path: str) -> ThreadingHTTPServer:
    with open(script_path) as f:
        script = json.load(f)
    if not isinstance(script, list):
        raise ValueError(f"{script_path}: the script must be a JSON list of rounds")
    lock = threading.Lock()
    counter = itertools.count(1)

    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def do_POST(self):
            length = int(self.headers.get("Content-Length") or 0)
            raw = self.rfile.read(length) if length else b""
            if self.path.rstrip("/") != "/v1/chat/completions":
                self._plain(404, b"{}")
                return
            try:
                body = json.loads(raw)
            except ValueError:
                self._plain(400, b'{"error":{"message":"body is not JSON"}}')
                return
            with lock:
                number = next(counter)
                with open(log_path, "a") as log:
                    log.write(json.dumps(log_entry(number, body)) + "\n")
            round_ = script[number - 1] if number <= len(script) else EXHAUSTED
            command_id = last_command_id(body.get("messages") or [])
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Cache-Control", "no-cache")
            self.send_header("Connection", "close")
            self.end_headers()
            for item in round_chunks(round_, number, command_id):
                self.wfile.write(f"data: {json.dumps(item)}\n\n".encode())
                self.wfile.flush()
            self.wfile.write(b"data: [DONE]\n\n")
            self.wfile.flush()
            self.close_connection = True

        def _plain(self, status, payload):
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(payload)))
            self.send_header("Connection", "close")
            self.end_headers()
            self.wfile.write(payload)
            self.close_connection = True

        def log_message(self, *_args):
            pass

    return ThreadingHTTPServer((host, port), Handler)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--host", default="127.0.0.1")
    parser.add_argument("--port", type=int, default=8899)
    parser.add_argument("--script", required=True)
    parser.add_argument("--log", required=True)
    args = parser.parse_args()
    server = make_server(args.host, args.port, args.script, args.log)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass


if __name__ == "__main__":
    main()
