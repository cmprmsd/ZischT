#!/usr/bin/env python3
"""Scripted OpenAI-compatible provider for end-to-end checks.

Serves POST /v1/chat/completions as a stream. The script is a JSON list of
rounds; round n answers the n-th request:

    {"text": "...", "tool_calls": [{"name": "...", "arguments": {...}}]}

A round may also have "delay": seconds the stream stays open after its first
chunk before the rest follows (so the terminal is busy for that long), and
"usage": {"prompt_tokens": n, "completion_tokens": m}, sent as a last chunk
with empty "choices" when the request asks for it
(stream_options.include_usage), as OpenAI does.

Text is streamed in three-character chunks, each tool call's arguments in two
fragments. Requests beyond the script are answered {"text": "script exhausted"}.
A string argument "{{command_id}}" is replaced by the command_id named in the
request's last tool message ("... (command_id <id>) ..."), or, when no tool
message names one, in its last user message (a query typed while a command
runs names the command there), so a script can wait for a command whose id
the terminal chose. Likewise "{{document_id}}" is replaced by the last
"document_id <uuid>" any tool message names (a plan the terminal created).

Like a strict provider, the mock answers HTTP 400 with an OpenAI-style error
body, and uses up no round, when the conversation is not one such a provider
accepts: a tool message that answers no call of the assistant message it
follows, a tool call left unanswered, two assistant messages in a row, or a
conversation that ends with an assistant message.

Each request is appended to the log as one JSON line: its number, model,
message roles, offered tool names, the first message's content when it is a
system message, the names of the assistant messages' tool calls in order, the
user messages' contents (each cut to 4000 characters), the tool messages'
contents (each cut to 400 characters), and the last message's
role and content, and whether it asked for usage ("usage_asked");
a rejected request also has "rejected" with the reason.
"""
import argparse
import itertools
import json
import re
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

EXHAUSTED = {"text": "script exhausted"}
COMMAND_ID = re.compile(r"command_id ([^)\s]+)")
DOCUMENT_ID = re.compile(r"document_id ([0-9a-fA-F-]{36})")
TOOL_CONTENT_CHARS = 400
USER_CONTENT_CHARS = 4000


def last_id(messages, pattern, role="tool"):
    """The id pattern matches in the last message of role that names one, if any."""
    for message in reversed(messages):
        if message.get("role") == role:
            match = pattern.search(str(message.get("content") or ""))
            if match:
                return match.group(1)
    return None


def last_command_id(messages):
    """The command_id in the last tool message that names one, else in the
    last user message that does, if any."""
    return last_id(messages, COMMAND_ID) or last_id(messages, COMMAND_ID, "user")


def placeholder_values(messages):
    """Each placeholder with the id it stands for in these messages, or None."""
    return {"{{command_id}}": last_command_id(messages),
            "{{document_id}}": last_id(messages, DOCUMENT_ID)}


def fill(value, values):
    """Replaces the placeholders in every string of value. values is a dict
    from placeholder to id (None: left as it is), or one command_id."""
    if not isinstance(values, dict):
        values = {"{{command_id}}": values}
    if isinstance(value, str):
        for name, id_ in values.items():
            if id_ is not None:
                value = value.replace(name, id_)
        return value
    if isinstance(value, list):
        return [fill(item, values) for item in value]
    if isinstance(value, dict):
        return {key: fill(item, values) for key, item in value.items()}
    return value


def conversation_error(messages):
    """Why a strict provider would reject these messages, or None."""
    open_calls = set()
    previous = None
    for position, message in enumerate(messages):
        role = message.get("role")
        if role == "tool":
            call_id = message.get("tool_call_id")
            if call_id not in open_calls:
                return f"messages[{position}]: tool message {call_id!r} answers no call of the preceding assistant message"
            open_calls.discard(call_id)
        else:
            if open_calls:
                return f"messages[{position}]: tool calls {sorted(open_calls)} were not answered"
            if role == "assistant" and previous == "assistant":
                return f"messages[{position}]: two assistant messages in a row"
            open_calls = {call.get("id") for call in message.get("tool_calls") or []}
        previous = role
    if open_calls:
        return f"tool calls {sorted(open_calls)} were not answered"
    if previous == "assistant":
        return "the conversation ends with an assistant message"
    return None


def chunk(delta, finish_reason=None):
    return {
        "id": "chatcmpl-mock",
        "object": "chat.completion.chunk",
        "model": "mock",
        "choices": [{"index": 0, "delta": delta, "finish_reason": finish_reason}],
    }


def round_chunks(round_, number, command_id, usage_asked=False):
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
    if usage_asked and round_.get("usage"):
        usage = dict(round_["usage"])
        usage["total_tokens"] = usage.get("prompt_tokens", 0) + usage.get("completion_tokens", 0)
        chunks.append({"id": "chatcmpl-mock", "object": "chat.completion.chunk",
                       "model": "mock", "choices": [], "usage": usage})
    return chunks


def log_entry(number, body):
    messages = body.get("messages") or []
    last = messages[-1] if messages else {}
    return {
        "n": number,
        "model": body.get("model"),
        "roles": [message.get("role") for message in messages],
        "tools": [tool.get("function", {}).get("name") for tool in body.get("tools") or []],
        "system_content": messages[0].get("content")
        if messages and messages[0].get("role") == "system" else None,
        "calls": [call.get("function", {}).get("name")
                  for message in messages if message.get("role") == "assistant"
                  for call in message.get("tool_calls") or []],
        "user_contents": [str(message.get("content") or "")[:USER_CONTENT_CHARS]
                          for message in messages if message.get("role") == "user"],
        "tool_contents": [str(message.get("content") or "")[:TOOL_CONTENT_CHARS]
                          for message in messages if message.get("role") == "tool"],
        "last_role": last.get("role"),
        "last_content": last.get("content"),
        "usage_asked": bool((body.get("stream_options") or {}).get("include_usage")),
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
            messages = body.get("messages") or []
            error = conversation_error(messages)
            with lock:
                entry = log_entry(None, body)
                if error is None:
                    number = next(counter)
                    entry["n"] = number
                else:
                    entry["rejected"] = error
                with open(log_path, "a") as log:
                    log.write(json.dumps(entry) + "\n")
            if error is not None:
                payload = json.dumps({"error": {
                    "message": error, "type": "invalid_request_error", "param": "messages", "code": None,
                }}).encode()
                self._plain(400, payload)
                return
            round_ = script[number - 1] if number <= len(script) else EXHAUSTED
            command_id = placeholder_values(body.get("messages") or [])
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Cache-Control", "no-cache")
            self.send_header("Connection", "close")
            self.end_headers()
            usage_asked = bool((body.get("stream_options") or {}).get("include_usage"))
            for index, item in enumerate(round_chunks(round_, number, command_id, usage_asked)):
                self.wfile.write(f"data: {json.dumps(item)}\n\n".encode())
                self.wfile.flush()
                if index == 0 and round_.get("delay"):
                    time.sleep(float(round_["delay"]))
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
