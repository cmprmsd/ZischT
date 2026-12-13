#!/usr/bin/env python3
"""Logging stub server.

Accepts every request, appends one JSON line describing it to a log file and
answers 404 with an empty JSON object. Used to find out what the patched
terminal asks its companion server for.
"""
import argparse
import datetime
import json
import re
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlsplit

_OPERATION = re.compile(r"\b(?:query|mutation|subscription)\s+([A-Za-z_][A-Za-z0-9_]*)")


def operation_name(body: bytes):
    """Returns the GraphQL operation name in a JSON request body, if any."""
    try:
        doc = json.loads(body)
    except (ValueError, UnicodeDecodeError):
        return None
    if not isinstance(doc, dict):
        return None
    name = doc.get("operationName")
    if isinstance(name, str) and name:
        return name
    query = doc.get("query")
    if isinstance(query, str):
        match = _OPERATION.search(query)
        if match:
            return match.group(1)
    return None


def make_server(host: str, port: int, log_path: str) -> ThreadingHTTPServer:
    lock = threading.Lock()

    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def _handle(self):
            length = int(self.headers.get("Content-Length") or 0)
            body = self.rfile.read(length) if length else b""
            parts = urlsplit(self.path)
            entry = {
                "time": datetime.datetime.now(datetime.timezone.utc).isoformat(),
                "method": self.command,
                "path": parts.path,
                "query": parts.query,
                "authorization": self.headers.get("Authorization"),
                "content-type": self.headers.get("Content-Type"),
                "body_bytes": len(body),
                "operationName": operation_name(body) if body else None,
                "websocket_upgrade": (self.headers.get("Upgrade") or "").lower() == "websocket",
            }
            with lock, open(log_path, "a") as log:
                log.write(json.dumps(entry) + "\n")
            payload = b"{}"
            self.send_response(404)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(payload)))
            self.send_header("Connection", "close")
            self.end_headers()
            if self.command != "HEAD":
                self.wfile.write(payload)
            self.close_connection = True

        do_GET = do_POST = do_PUT = do_PATCH = do_DELETE = do_HEAD = do_OPTIONS = _handle

        def log_message(self, *_args):
            pass

    return ThreadingHTTPServer((host, port), Handler)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--host", default="127.0.0.1")
    parser.add_argument("--port", type=int, default=8787)
    parser.add_argument("--log", required=True)
    args = parser.parse_args()
    server = make_server(args.host, args.port, args.log)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass


if __name__ == "__main__":
    main()
