#!/usr/bin/env python3
"""Talk to the companion server's Drive store the way the terminal does.

Commands:
  poll                         forced GetUpdatedCloudObjects; one line per object
  create-notebook TITLE TEXT   CreateNotebook in the personal drive; prints the uid
  update-notebook UID TEXT     replace a notebook's text (title kept) with UpdateNotebook,
                               sending the revision the server holds now (GetCloudObject);
                               prints whether it was accepted or rejected
  listen SECONDS               open the live-update websocket (graphql-transport-ws),
                               subscribe like the terminal and print every message

Options (before the command):
  --server URL                 default http://127.0.0.1:8787
  --token-file PATH            file holding the token (first line)

The token comes from WARP_LOCAL_TOKEN or --token-file, never from the command
line, where `ps` would show it. It is never printed. Object content is not
printed either: only typenames, uids and titles.

Python standard library only; the websocket client is the minimum the server
needs (one text message per frame or fragmented, ping and close frames).
"""

import argparse
import base64
import hashlib
import http.client
import json
import os
import socket
import struct
import sys
import time
import urllib.parse

PROTOCOL = "graphql-transport-ws"
WS_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
OWNER = {"uid": "test_user_uid", "type": "User"}
REQUEST_CONTEXT = {"clientContext": {"version": "drivecheck"}, "osContext": {}}


def read_token(path):
    if path:
        with open(path, encoding="utf-8") as handle:
            line = handle.readline().strip()
        return line or None
    return os.environ.get("WARP_LOCAL_TOKEN") or None


def split_server(url):
    parsed = urllib.parse.urlsplit(url)
    if parsed.scheme != "http" or not parsed.hostname:
        sys.exit(f"--server must be http://host:port, got {url!r}")
    return parsed.hostname, parsed.port or 80


def graphql(server, token, operation, variables):
    host, port = split_server(server)
    body = json.dumps({"query": "-", "variables": variables, "operationName": operation})
    headers = {"Content-Type": "application/json"}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    connection = http.client.HTTPConnection(host, port, timeout=30)
    try:
        connection.request("POST", f"/graphql/v2?op={operation}", body=body, headers=headers)
        response = connection.getresponse()
        payload = response.read()
    finally:
        connection.close()
    if response.status != 200:
        sys.exit(f"{operation}: HTTP {response.status}")
    return json.loads(payload)


def describe(kind, item):
    metadata = item.get("metadata") or {}
    label = item.get("title", item.get("name", item.get("format", "")))
    trashed = " trashed" if metadata.get("trashedTs") else ""
    return f"{kind} {metadata.get('uid')} {label!r} revision={metadata.get('revisionTs')}{trashed}"


def cmd_poll(args, token):
    variables = {
        "input": {"folders": [], "forceRefresh": True, "genericStringObjects": [], "notebooks": [], "workflows": []},
        "requestContext": REQUEST_CONTEXT,
    }
    answer = graphql(args.server, token, "GetUpdatedCloudObjects", variables)
    output = answer["data"]["updatedCloudObjects"]
    count = 0
    for key, kind in (("folders", "Folder"), ("genericStringObjects", "GenericStringObject"),
                      ("notebooks", "Notebook"), ("workflows", "Workflow")):
        for item in output.get(key) or []:
            print(describe(kind, item))
            count += 1
    print(f"poll: {count} objects")
    return 0


def cmd_create_notebook(args, token):
    # "DriveIndex", not the pane's "Unknown": the server counts no creator edit
    # hold for it, since drivecheck never gives the notebook up.
    variables = {
        "input": {"aiDocumentId": None, "conversationId": None, "data": args.text, "entrypoint": "DriveIndex",
                  "initialFolderId": None, "owner": OWNER, "title": args.title},
        "requestContext": REQUEST_CONTEXT,
    }
    answer = graphql(args.server, token, "CreateNotebook", variables)
    output = answer["data"]["createNotebook"]
    if output.get("__typename") != "CreateNotebookOutput":
        print(f"create-notebook: refused: {output.get('__typename')}")
        return 1
    print(f"created {describe('Notebook', output['notebook'])}")
    return 0


def cmd_update_notebook(args, token):
    variables = {"input": {"uid": args.uid}, "requestContext": REQUEST_CONTEXT}
    answer = graphql(args.server, token, "GetCloudObject", variables)
    output = answer["data"]["cloudObject"] or {}
    notebook = output.get("object") or {}
    if notebook.get("__typename") != "Notebook":
        print(f"update-notebook: no notebook {args.uid}: {output.get('__typename')} {notebook.get('__typename')}")
        return 1
    revision = notebook["metadata"]["revisionTs"]
    variables = {
        "input": {"data": args.text, "revisionTs": revision, "title": notebook.get("title"), "uid": args.uid},
        "requestContext": REQUEST_CONTEXT,
    }
    answer = graphql(args.server, token, "UpdateNotebook", variables)
    update = answer["data"]["updateNotebook"].get("update") or {}
    kind = update.get("__typename")
    print(f"update-notebook: {kind} from revision={revision} to revision={update.get('revisionTs')}")
    return 0 if kind == "ObjectUpdateSuccess" else 1


class WebSocket:
    """A minimal RFC 6455 client: masked text frames out, text/ping/close in."""

    def __init__(self, host, port, path):
        self.sock = socket.create_connection((host, port), timeout=10)
        key = base64.b64encode(os.urandom(16)).decode()
        request = (
            f"GET {path} HTTP/1.1\r\nHost: {host}:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
            f"Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Protocol: {PROTOCOL}\r\n\r\n"
        )
        self.sock.sendall(request.encode())
        self.buffer = b""
        while b"\r\n\r\n" not in self.buffer:
            chunk = self.sock.recv(4096)
            if not chunk:
                raise ConnectionError("connection closed during the handshake")
            self.buffer += chunk
        head, self.buffer = self.buffer.split(b"\r\n\r\n", 1)
        lines = head.decode("latin-1").split("\r\n")
        status = lines[0]
        headers = {}
        for line in lines[1:]:
            name, _, value = line.partition(":")
            headers[name.strip().lower()] = value.strip()
        if " 101 " not in f"{status} ":
            raise ConnectionError(f"upgrade refused: {status}")
        expected = base64.b64encode(hashlib.sha1((key + WS_GUID).encode()).digest()).decode()
        if headers.get("sec-websocket-accept") != expected:
            raise ConnectionError("bad Sec-WebSocket-Accept")
        if headers.get("sec-websocket-protocol") != PROTOCOL:
            raise ConnectionError(f"subprotocol {headers.get('sec-websocket-protocol')!r}")

    def _send_frame(self, opcode, payload):
        header = bytes([0x80 | opcode])
        length = len(payload)
        if length < 126:
            header += bytes([0x80 | length])
        elif length < 1 << 16:
            header += bytes([0x80 | 126]) + struct.pack("!H", length)
        else:
            header += bytes([0x80 | 127]) + struct.pack("!Q", length)
        mask = os.urandom(4)
        masked = bytes(b ^ mask[i % 4] for i, b in enumerate(payload))
        self.sock.sendall(header + mask + masked)

    def send_json(self, value):
        self._send_frame(0x1, json.dumps(value).encode())

    def close(self, code=1000):
        try:
            self._send_frame(0x8, struct.pack("!H", code))
        except OSError:
            pass

    def _read_exact(self, count):
        while len(self.buffer) < count:
            chunk = self.sock.recv(65536)
            if not chunk:
                raise ConnectionError("connection closed")
            self.buffer += chunk
        data, self.buffer = self.buffer[:count], self.buffer[count:]
        return data

    def _read_frame(self):
        first, second = self._read_exact(2)
        fin, opcode = first & 0x80, first & 0x0F
        length = second & 0x7F
        if length == 126:
            (length,) = struct.unpack("!H", self._read_exact(2))
        elif length == 127:
            (length,) = struct.unpack("!Q", self._read_exact(8))
        mask = self._read_exact(4) if second & 0x80 else None
        payload = self._read_exact(length)
        if mask:
            payload = bytes(b ^ mask[i % 4] for i, b in enumerate(payload))
        return bool(fin), opcode, payload

    def receive(self):
        """("text", str) or ("close", (code, reason)); answers ping frames itself."""
        message = b""
        while True:
            fin, opcode, payload = self._read_frame()
            if opcode == 0x9:
                self._send_frame(0xA, payload)
            elif opcode == 0xA:
                continue
            elif opcode == 0x8:
                code = struct.unpack("!H", payload[:2])[0] if len(payload) >= 2 else None
                return "close", (code, payload[2:].decode("utf-8", "replace"))
            else:
                message += payload
                if fin:
                    return "text", message.decode("utf-8")


def summarize(message):
    kind = message.get("type")
    if kind != "next":
        rest = f" id={message['id']}" if "id" in message else ""
        return f"{kind}{rest}"
    update = ((message.get("payload") or {}).get("data") or {}).get("warpDriveUpdates") or {}
    name = update.get("__typename")
    detail = ""
    if name == "ObjectContentUpdated":
        obj = update.get("object") or {}
        detail = f" {obj.get('__typename')} {(obj.get('metadata') or {}).get('uid')}"
    elif name == "ObjectMetadataUpdated":
        metadata = update.get("metadata") or {}
        detail = f" {metadata.get('uid')} trashed={bool(metadata.get('trashedTs'))}"
    elif name == "ObjectDeleted":
        detail = f" {update.get('objectUid')}"
    elif name == "ObjectActionOccurred":
        detail = f" {(update.get('history') or {}).get('uid')}"
    elif name == "TeamMembershipsChanged":
        detail = f" {update.get('teamMembershipsLastUpdatedTs')}"
    return f"next id={message.get('id')} {name}{detail}"


def cmd_listen(args, token):
    host, port = split_server(args.server)
    started = time.monotonic()

    def say(text):
        print(f"[{time.monotonic() - started:7.2f}s] {text}", flush=True)

    try:
        ws = WebSocket(host, port, "/graphql/v2")
    except (OSError, ConnectionError) as err:
        say(f"connect failed: {err}")
        return 1
    say("upgraded, subprotocol graphql-transport-ws")
    ws.send_json({"type": "connection_init", "payload": {"authorization": f"Bearer {token}"} if token else {}})
    acked = False
    deadline = started + args.seconds
    while True:
        left = deadline - time.monotonic()
        if left <= 0:
            say("time is up; closing")
            ws.close()
            break
        ws.sock.settimeout(left)
        try:
            kind, body = ws.receive()
        except socket.timeout:
            continue
        except (OSError, ConnectionError) as err:
            say(f"connection ended: {err}")
            break
        if kind == "close":
            say(f"close code={body[0]} reason={body[1]!r}")
            ws.close(body[0] or 1000)
            break
        message = json.loads(body)
        say(summarize(message))
        if message.get("type") == "connection_ack":
            acked = True
            ws.send_json({"id": "0", "type": "subscribe", "payload": {
                "query": "subscription GetWarpDriveUpdates { warpDriveUpdates { __typename } }",
                "variables": None, "operationName": "GetWarpDriveUpdates"}})
            say("sent subscribe id=0")
        elif message.get("type") == "ping":
            ws.send_json({"type": "pong"})
            say("sent pong")
    ws.sock.close()
    return 0 if acked else 1


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--server", default="http://127.0.0.1:8787")
    parser.add_argument("--token-file")
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("poll")
    create = commands.add_parser("create-notebook")
    create.add_argument("title")
    create.add_argument("text")
    update = commands.add_parser("update-notebook")
    update.add_argument("uid")
    update.add_argument("text")
    listen = commands.add_parser("listen")
    listen.add_argument("seconds", type=float)
    args = parser.parse_args(argv)
    token = read_token(args.token_file)
    handler = {"poll": cmd_poll, "create-notebook": cmd_create_notebook,
               "update-notebook": cmd_update_notebook, "listen": cmd_listen}[args.command]
    return handler(args, token)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
