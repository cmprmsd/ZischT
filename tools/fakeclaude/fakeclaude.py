#!/usr/bin/env python3
"""Stand-in for the `claude` command-line client in zischt-server's tests.

Takes the argv zischt-server gives `claude` and refuses anything else (an
unknown flag, a prompt on argv, a missing file). Reads the one stream-json
user message from stdin, performs the MCP handshake against the bridge named
in `--mcp-config` the way claude-code 2.1.353 was seen to (server/discover,
then initialize, notifications/initialized, a GET for events, tools/list),
and prints stream-json lines in the shapes recorded in the plan's "Facts",
driven by a script file.

Environment (pass the names through the provider's `env`):
  FAKECLAUDE_SCRIPT   JSON file: a list of steps (see STEPS below).
  FAKECLAUDE_RUNS     optional: a JSON line per run is appended here (the
                      message text, the tools listed, argv).
  FAKECLAUDE_CAPTURE  file this writes what it received to (JSON): argv,
                      environment variable names, working directory and its
                      files with their modes (it should hold none), the
                      directory of the files it was given and their modes,
                      CLAUDE_CONFIG_DIR, stdin, the appended system text,
                      the tools listed, the pids of itself and of a child
                      it started.

The script is a list of steps, or {"rounds": [steps, ...]}: round n plays
a conversation that holds n tool results.

STEPS, each an object with one of these keys:
  {"text": "..."}                      a text block (partial events + assistant line)
  {"thinking": true}                   a thinking block with empty text, as observed
  {"tool": NAME, "input": {...}, "id": ID}  a tool_use block (name gets the mcp__zischt__ prefix)
  {"stop": "tool_use" | "end_turn"}    message_delta + message_stop; the next block starts a new message
  {"call_tool": NAME, "input": {...}, "id": ID}  a tools/call to the bridge (it is held). Like
                                       the real client, calls go one after another: the
                                       next is sent when the one before is answered
  {"parallel_calls": true}             later call_tool steps each go at once, in a thread
  {"result": "..."}                    a successful result line
  {"error_result": "..."}              a result line with is_error
  {"not_logged_in": true}              the observed not-logged-in lines, then exit 1
  {"usage": {...}}                     usage counts for the next message_start/delta/result
  {"line": {...}} / {"raw": "..."}     a JSON line / a raw line as given
  {"garbage": N}                       N lines that are not JSON
  {"big_line": BYTES}                  one line of BYTES bytes
  {"stderr": "..."}                    text on stderr
  {"spawn_child": true}                start `sleep 300` (same process group)
  {"ignore_term": true}                SIGTERM is ignored from here on
  {"trap_term": true}                  on SIGTERM: note "terminated" in the capture, exit 0
  {"sleep": SECONDS}
  {"exit": CODE}                       exit now
Without an exit step, the script ends with exit 0.
"""
import json
import os
import queue
import signal
import stat
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request

VALUE_FLAGS = {
    "--model",
    "--input-format",
    "--output-format",
    "--tools",
    "--mcp-config",
    "--allowedTools",
    "--setting-sources",
    "--append-system-prompt-file",
}
BARE_FLAGS = {
    "-p",
    "--print",
    "--verbose",
    "--include-partial-messages",
    "--strict-mcp-config",
    "--disable-slash-commands",
    "--no-session-persistence",
}
PREFIX = "mcp__zischt__"
PROTOCOL = "2025-11-25"
DISCOVER_PROTOCOL = "2026-07-28"
USER_AGENT = "claude-code/2.1.353 (sdk-cli)"

capture = {}
# Reentrant: the SIGTERM handler may run while the main thread holds it.
capture_lock = threading.RLock()


def fail(message, code=2):
    sys.stderr.write("error: " + message + "\n")
    sys.stderr.flush()
    write_capture()
    sys.exit(code)


def write_capture():
    path = os.environ.get("FAKECLAUDE_CAPTURE")
    if not path:
        return
    with capture_lock:
        tmp = path + ".tmp"
        with open(tmp, "w") as f:
            json.dump(capture, f)
        os.replace(tmp, path)


def parse_argv(argv):
    flags = {}
    i = 0
    while i < len(argv):
        arg = argv[i]
        if arg in BARE_FLAGS:
            flags[arg] = True
            i += 1
        elif arg in VALUE_FLAGS:
            if i + 1 >= len(argv):
                fail("option '%s' argument missing" % arg)
            flags[arg] = argv[i + 1]
            i += 2
        elif arg.startswith("-"):
            fail("unknown option '%s'" % arg)
        else:
            fail("a prompt on argv is refused by the stand-in")
    if "-p" not in flags and "--print" not in flags:
        fail("-p missing")
    for flag, value in [("--input-format", "stream-json"), ("--output-format", "stream-json")]:
        if flags.get(flag) != value:
            fail("%s must be %s" % (flag, value))
    if "--verbose" not in flags:
        fail("--output-format=stream-json requires --verbose")
    if not flags.get("--model"):
        fail("--model missing")
    for flag in ["--mcp-config", "--append-system-prompt-file"]:
        if flag in flags and not os.path.isfile(flags[flag]):
            fail("%s: file not found" % flag)
    return flags


def exec_env_names():
    """The names of the environment this process was started with. Read from
    /proc, because Python itself may add a variable (LC_CTYPE, PEP 538)."""
    try:
        with open("/proc/self/environ", "rb") as f:
            entries = f.read().split(b"\0")
        return sorted({entry.split(b"=", 1)[0].decode() for entry in entries if entry})
    except OSError:
        return sorted(os.environ.keys())


def mode_of(path):
    return "%o" % stat.S_IMODE(os.stat(path).st_mode)


def emit(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()


class Mcp:
    """The client side of the bridge, as claude-code 2.1.353 speaks it."""

    def __init__(self, config_path):
        with open(config_path) as f:
            config = json.load(f)
        server = config["mcpServers"]["zischt"]
        if server.get("type") != "http":
            raise ValueError("not an http server")
        self.url = server["url"]
        self.headers = dict(server.get("headers", {}))
        self.session = None
        self.next_id = 0

    def request(self, method, body=None, extra_headers=None):
        headers = {
            "Accept": "application/json, text/event-stream",
            "User-Agent": USER_AGENT,
        }
        headers.update(self.headers)
        if self.session:
            headers["Mcp-Session-Id"] = self.session
            headers["Mcp-Protocol-Version"] = PROTOCOL
        data = None
        if body is not None:
            data = json.dumps(body).encode()
            headers["Content-Type"] = "application/json"
        headers.update(extra_headers or {})
        req = urllib.request.Request(self.url, data=data, headers=headers, method=method)
        try:
            with urllib.request.urlopen(req, timeout=None) as response:
                return response.status, response.headers, response.read()
        except urllib.error.HTTPError as error:
            return error.code, error.headers, error.read()

    def rpc(self, method, params=None):
        body = {"jsonrpc": "2.0", "id": self.next_id, "method": method}
        self.next_id += 1
        if params is not None:
            body["params"] = params
        status, headers, raw = self.request("POST", body)
        try:
            answer = json.loads(raw) if raw else None
        except ValueError:
            answer = None
        return status, headers, answer

    def handshake(self):
        log = []
        status, _, answer = self.rpc("server/discover", {"protocolVersion": DISCOVER_PROTOCOL})
        log.append(["server/discover", status, (answer or {}).get("error", {}).get("code")])
        status, headers, answer = self.rpc(
            "initialize",
            {
                "protocolVersion": PROTOCOL,
                "capabilities": {"roots": {}, "elicitation": {}},
                "clientInfo": {"name": "claude-code", "version": "2.1.353"},
            },
        )
        log.append(["initialize", status])
        if status != 200 or not answer or "result" not in answer:
            raise RuntimeError("initialize failed")
        if answer["result"].get("protocolVersion") != PROTOCOL:
            raise RuntimeError("protocol not echoed")
        self.session = headers.get("Mcp-Session-Id")
        status, _, _ = self.request("POST", {"jsonrpc": "2.0", "method": "notifications/initialized"})
        log.append(["notifications/initialized", status])
        status, _, _ = self.request("GET", None, {"Accept": "text/event-stream"})
        log.append(["GET", status])
        status, _, answer = self.rpc("tools/list", {})
        log.append(["tools/list", status])
        if status != 200 or not answer or "result" not in answer:
            raise RuntimeError("tools/list failed")
        return answer["result"]["tools"], log

    def call_tool(self, name, arguments, tool_use_id):
        params = {"name": name, "arguments": arguments, "_meta": {"claudecode/toolUseId": tool_use_id, "progressToken": self.next_id}}
        try:
            status, _, answer = self.rpc("tools/call", params)
            outcome = ["answered", status]
        except Exception as error:  # the bridge drops the held call
            outcome = ["dropped", type(error).__name__]
        with capture_lock:
            capture.setdefault("tool_call_outcomes", []).append(outcome)
        write_capture()


class Output:
    """Prints the stream-json lines of one model answer."""

    def __init__(self, partial, model):
        self.partial = partial
        self.model = model
        self.message = None
        self.index = 0
        self.count = 0
        self.usage = {"input_tokens": 3, "cache_read_input_tokens": 0, "cache_creation_input_tokens": 0, "output_tokens": 1}

    def event(self, event):
        if self.partial:
            emit({"type": "stream_event", "event": event, "session_id": "fake", "uuid": "u%d" % self.count})
        self.count += 1

    def start(self):
        if self.message is None:
            self.message = "msg_fake_%d" % self.count
            self.index = 0
            self.event({"type": "message_start", "message": {
                "id": self.message, "type": "message", "role": "assistant", "model": self.model,
                "content": [], "stop_reason": None, "usage": self.usage}})

    def assistant(self, block, stop_reason=None):
        emit({"type": "assistant", "session_id": "fake", "message": {
            "id": self.message, "type": "message", "role": "assistant", "model": self.model,
            "content": [block], "stop_reason": stop_reason, "usage": self.usage}})

    # The order is the one claude-code 2.1.353 printed: a block's
    # `assistant` line (that block alone, stop_reason null) comes before its
    # content_block_stop.
    def text(self, text):
        self.start()
        i = self.index
        self.index += 1
        self.event({"type": "content_block_start", "index": i, "content_block": {"type": "text", "text": ""}})
        half = len(text) // 2
        for part in [text[:half], text[half:]]:
            if part:
                self.event({"type": "content_block_delta", "index": i, "delta": {"type": "text_delta", "text": part}})
        self.assistant({"type": "text", "text": text})
        self.event({"type": "content_block_stop", "index": i})

    def thinking(self):
        self.start()
        i = self.index
        self.index += 1
        self.event({"type": "content_block_start", "index": i,
                    "content_block": {"type": "thinking", "thinking": "", "signature": ""}})
        emit({"type": "system", "subtype": "thinking_tokens", "estimated_tokens": 40, "estimated_tokens_delta": 40})
        self.event({"type": "content_block_delta", "index": i,
                    "delta": {"type": "thinking_delta", "thinking": "", "estimated_tokens": 40}})
        self.event({"type": "content_block_delta", "index": i, "delta": {"type": "signature_delta", "signature": "ZmFrZQ=="}})
        self.assistant({"type": "thinking", "thinking": "", "signature": "ZmFrZQ=="})
        self.event({"type": "content_block_stop", "index": i})

    def tool(self, name, arguments, tool_id):
        self.start()
        i = self.index
        self.index += 1
        self.event({"type": "content_block_start", "index": i, "content_block": {
            "type": "tool_use", "id": tool_id, "name": PREFIX + name, "input": {}, "caller": {"type": "direct"}}})
        raw = json.dumps(arguments)
        third = max(1, len(raw) // 3)
        fragments = [""] + [raw[start:start + third] for start in range(0, len(raw), third)]
        for fragment in fragments:
            self.event({"type": "content_block_delta", "index": i, "delta": {
                "type": "input_json_delta", "partial_json": fragment}})
        self.assistant({"type": "tool_use", "id": tool_id, "name": PREFIX + name, "input": arguments,
                        "caller": {"type": "direct"}})
        self.event({"type": "content_block_stop", "index": i})

    def stop(self, reason):
        self.start()
        # As observed: message_delta carries all four counts.
        self.event({"type": "message_delta", "delta": {"stop_reason": reason, "stop_sequence": None},
                    "usage": dict(self.usage)})
        self.event({"type": "message_stop"})
        self.message = None
        emit({"type": "rate_limit_event", "rate_limit_info": {"status": "allowed"}})


def main():
    flags = parse_argv(sys.argv[1:])
    cwd = os.getcwd()
    capture.update({
        "argv": sys.argv[1:],
        "env_names": exec_env_names(),
        "cwd": cwd,
        "cwd_mode": mode_of(cwd),
        "files": sorted([[name, mode_of(os.path.join(cwd, name))] for name in os.listdir(cwd)]),
        "pid": os.getpid(),
        "pgid": os.getpgid(0),
        "config_dir": os.environ.get("CLAUDE_CONFIG_DIR"),
    })
    given = flags.get("--mcp-config") or flags.get("--append-system-prompt-file")
    if given:
        call_dir = os.path.dirname(given)
        capture["call_dir"] = call_dir
        capture["call_dir_mode"] = mode_of(call_dir)
        capture["call_files"] = sorted([[name, mode_of(os.path.join(call_dir, name))] for name in os.listdir(call_dir)])
    append = flags.get("--append-system-prompt-file")
    if append:
        with open(append) as f:
            capture["append_text"] = f.read()
    mcp = None
    if "--mcp-config" in flags:
        with open(flags["--mcp-config"]) as f:
            capture["mcp_config"] = json.load(f)
    write_capture()

    lines = sys.stdin.read().splitlines()
    messages = [json.loads(line) for line in lines if line.strip()]
    capture["stdin"] = messages
    write_capture()
    if len(messages) != 1 or messages[0].get("type") != "user":
        fail("stdin must hold exactly one user message", 1)

    tools = []
    status = "connected"
    if "--mcp-config" in flags:
        try:
            mcp = Mcp(flags["--mcp-config"])
            listed, log = mcp.handshake()
            tools = [PREFIX + tool["name"] for tool in listed]
            capture["tools"] = listed
            capture["handshake"] = log
        except Exception as error:
            status = "failed"
            capture["handshake_error"] = type(error).__name__ + ": " + str(error)
        write_capture()
    model = flags["--model"]
    emit({"type": "system", "subtype": "init", "cwd": cwd, "session_id": "fake", "tools": tools,
          "mcp_servers": ([{"name": "zischt", "status": status}] if "--mcp-config" in flags else []),
          "model": model, "permissionMode": "default", "apiKeySource": "none"})
    emit({"type": "system", "subtype": "status", "status": "requesting"})

    script_path = os.environ.get("FAKECLAUDE_SCRIPT")
    steps = []
    if script_path:
        with open(script_path) as f:
            steps = json.load(f)
    # {"rounds": [steps, steps, ...]}: round n answers a conversation holding
    # n tool results (the last round repeats), so one script plays a whole
    # agent turn across its fresh processes.
    text = "".join(block.get("text", "") for block in messages[0]["message"]["content"] if block.get("type") == "text")
    if isinstance(steps, dict):
        rounds = steps["rounds"]
        steps = rounds[min(text.count("\n## Tool result ("), len(rounds) - 1)]
    runs = os.environ.get("FAKECLAUDE_RUNS")
    if runs:
        with open(runs, "a") as f:
            f.write(json.dumps({"round_text_has_tool_result": "## Tool result (" in text,
                                "text": text, "tools": [t[len(PREFIX):] for t in tools],
                                "argv": sys.argv[1:]}) + "\n")
    out = Output("--include-partial-messages" in flags, model)
    calls = queue.Queue()
    parallel = False

    def call_worker():
        while True:
            args = calls.get()
            mcp.call_tool(*args)

    worker = None

    def on_term(signum, frame):
        capture["terminated"] = True
        write_capture()
        os._exit(0)

    for step in steps:
        if "text" in step:
            out.text(step["text"])
        elif "thinking" in step:
            out.thinking()
        elif "tool" in step:
            out.tool(step["tool"], step.get("input", {}), step.get("id", "toolu_fake"))
        elif "stop" in step:
            out.stop(step["stop"])
        elif "call_tool" in step:
            if mcp is None:
                fail("call_tool without --mcp-config", 1)
            with capture_lock:
                capture.setdefault("tool_calls_sent", []).append(step["call_tool"])
            write_capture()
            args = (step["call_tool"], step.get("input", {}), step.get("id", "toolu_fake"))
            if parallel:
                threading.Thread(target=mcp.call_tool, args=args, daemon=True).start()
            else:
                if worker is None:
                    worker = threading.Thread(target=call_worker, daemon=True)
                    worker.start()
                calls.put(args)
        elif "parallel_calls" in step:
            parallel = True
        elif "ignore_term" in step:
            signal.signal(signal.SIGTERM, signal.SIG_IGN)
        elif "trap_term" in step:
            signal.signal(signal.SIGTERM, on_term)
        elif "result" in step:
            emit({"type": "result", "subtype": "success", "is_error": False, "duration_ms": 5,
                  "num_turns": 1, "result": step["result"], "session_id": "fake",
                  "terminal_reason": "completed",
                  "total_cost_usd": 0, "usage": out.usage})
        elif "error_result" in step:
            emit({"type": "result", "subtype": "success", "is_error": True, "duration_ms": 5,
                  "result": step["error_result"], "terminal_reason": "api_error", "session_id": "fake",
                  "usage": {"input_tokens": 0, "cache_creation_input_tokens": 0,
                            "cache_read_input_tokens": 0, "output_tokens": 0}})
        elif "not_logged_in" in step:
            text = "Not logged in \u00b7 Please run /login"
            emit({"type": "assistant", "session_id": "fake", "message": {
                "id": "msg_synthetic", "model": "<synthetic>", "role": "assistant", "type": "message",
                "stop_reason": "stop_sequence", "content": [{"type": "text", "text": text}],
                "usage": {"input_tokens": 0, "output_tokens": 0}}})
            emit({"type": "result", "subtype": "success", "is_error": True, "duration_ms": 5,
                  "result": text, "terminal_reason": "api_error", "session_id": "fake",
                  "usage": {"input_tokens": 0, "cache_creation_input_tokens": 0,
                            "cache_read_input_tokens": 0, "output_tokens": 0}})
            sys.exit(1)
        elif "usage" in step:
            out.usage = dict(out.usage, **step["usage"])
        elif "line" in step:
            emit(step["line"])
        elif "raw" in step:
            sys.stdout.write(step["raw"] + "\n")
            sys.stdout.flush()
        elif "garbage" in step:
            for i in range(step["garbage"]):
                sys.stdout.write("garbage line %d {\n" % i)
            sys.stdout.flush()
        elif "big_line" in step:
            sys.stdout.write("x" * step["big_line"] + "\n")
            sys.stdout.flush()
        elif "stderr" in step:
            sys.stderr.write(step["stderr"] + "\n")
            sys.stderr.flush()
        elif "spawn_child" in step:
            child = subprocess.Popen(["sleep", "300"])
            capture["child_pid"] = child.pid
            write_capture()
        elif "sleep" in step:
            time.sleep(step["sleep"])
        elif "exit" in step:
            sys.exit(step["exit"])
        else:
            fail("unknown step %r" % sorted(step.keys()), 1)
    sys.exit(0)


if __name__ == "__main__":
    main()
