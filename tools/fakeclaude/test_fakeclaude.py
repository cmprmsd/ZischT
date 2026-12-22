"""Tests for the `claude` stand-in. Run: python3 tools/fakeclaude/test_fakeclaude.py"""
import http.server
import json
import os
import subprocess
import sys
import tempfile
import threading
import time
import unittest

FAKE = os.path.join(os.path.dirname(os.path.abspath(__file__)), "fakeclaude.py")
BASE = ["-p", "--model", "haiku", "--input-format", "stream-json", "--output-format", "stream-json",
        "--verbose", "--include-partial-messages", "--tools", "", "--strict-mcp-config",
        "--setting-sources", "", "--disable-slash-commands", "--no-session-persistence"]
USER = json.dumps({"type": "user", "message": {"role": "user", "content": [{"type": "text", "text": "hi"}]}}) + "\n"


class Bridge(http.server.BaseHTTPRequestHandler):
    """A minimal bridge: answers like zischt-server's, records the methods.
    A tools/call takes 0.3 s; its start and end are recorded."""
    seen = []
    calls = []

    def log_message(self, *args):
        pass

    def answer(self, status, body=None, headers=()):
        data = json.dumps(body).encode() if body is not None else b""
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        for name, value in headers:
            self.send_header(name, value)
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        Bridge.seen.append("GET")
        self.answer(405)

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        Bridge.seen.append(body.get("method"))
        if self.headers.get("Authorization") != "Bearer s3":
            return self.answer(401)
        if "id" not in body:
            return self.answer(202)
        method = body["method"]
        if method == "initialize":
            result = {"protocolVersion": body["params"]["protocolVersion"], "capabilities": {"tools": {}},
                      "serverInfo": {"name": "zischt", "version": "0"}}
            return self.answer(200, {"jsonrpc": "2.0", "id": body["id"], "result": result}, [("Mcp-Session-Id", "abc")])
        if method == "tools/list":
            tools = [{"name": "grep", "description": "", "inputSchema": {"type": "object"}}]
            return self.answer(200, {"jsonrpc": "2.0", "id": body["id"], "result": {"tools": tools}})
        if method == "tools/call":
            Bridge.calls.append(("start", body["params"]["name"], time.monotonic()))
            time.sleep(0.3)
            Bridge.calls.append(("end", body["params"]["name"], time.monotonic()))
            text = "result of %s" % body["params"]["name"]
            return self.answer(200, {"jsonrpc": "2.0", "id": body["id"],
                                     "result": {"content": [{"type": "text", "text": text}], "isError": False}})
        self.answer(200, {"jsonrpc": "2.0", "id": body["id"], "error": {"code": -32601, "message": "nope"}})


class FakeClaudeTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)

    def run_fake(self, args, steps, stdin=USER):
        script = os.path.join(self.tmp.name, "script.json")
        with open(script, "w") as f:
            json.dump(steps, f)
        capture = os.path.join(self.tmp.name, "capture.json")
        env = {"PATH": os.environ.get("PATH", "/usr/bin"), "FAKECLAUDE_SCRIPT": script, "FAKECLAUDE_CAPTURE": capture}
        done = subprocess.run([sys.executable, FAKE] + args, input=stdin, capture_output=True, text=True,
                              env=env, cwd=self.tmp.name, timeout=20)
        lines = [json.loads(line) for line in done.stdout.splitlines() if line.strip()]
        captured = json.load(open(capture)) if os.path.exists(capture) else None
        return done.returncode, lines, captured

    def test_unknown_flags_prompts_on_argv_and_missing_files_are_refused(self):
        for args in [BASE + ["--dangerously-skip-permissions"], BASE + ["say hi"], BASE + ["--mcp-config", "/nope.json"],
                     [a for a in BASE if a != "--verbose"]]:
            code, lines, _ = self.run_fake(args, [])
            self.assertEqual(code, 2, args)
            self.assertEqual(lines, [])

    def test_a_text_answer_in_the_observed_order(self):
        code, lines, captured = self.run_fake(BASE, [{"text": "Hello"}, {"stop": "end_turn"}, {"result": "Hello"}])
        self.assertEqual(code, 0)
        kinds = [(l["type"], l.get("subtype") or l.get("event", {}).get("type")) for l in lines]
        self.assertEqual(kinds[:3], [("system", "init"), ("system", "status"), ("stream_event", "message_start")])
        # The block's assistant line comes before its content_block_stop.
        self.assertLess(kinds.index(("assistant", None)), kinds.index(("stream_event", "content_block_stop")))
        self.assertEqual(kinds[-1], ("result", "success"))
        self.assertEqual(captured["stdin"][0]["message"]["content"][0]["text"], "hi")
        self.assertIn("FAKECLAUDE_SCRIPT", captured["env_names"])

    def test_the_reported_cost_is_the_scripts(self):
        for steps, cost in [([], 0), ([{"total_cost_usd": 0.00042861}], 0.00042861)]:
            _, lines, _ = self.run_fake(BASE, steps + [{"text": "x"}, {"stop": "end_turn"}, {"result": "x"}])
            self.assertEqual(lines[-1]["total_cost_usd"], cost)

    def test_without_partial_messages_only_assistant_lines_come(self):
        args = [a for a in BASE if a != "--include-partial-messages"]
        _, lines, _ = self.run_fake(args, [{"text": "Hi"}, {"stop": "end_turn"}])
        self.assertNotIn("stream_event", [l["type"] for l in lines])

    def test_the_handshake_and_a_tool_call_against_a_bridge(self):
        Bridge.seen = []
        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Bridge)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.shutdown)
        config = os.path.join(self.tmp.name, "mcp.json")
        with open(config, "w") as f:
            json.dump({"mcpServers": {"zischt": {"type": "http", "url": "http://127.0.0.1:%d/mcp/x" % server.server_address[1],
                                                 "headers": {"Authorization": "Bearer s3"}}}}, f)
        args = BASE + ["--mcp-config", config, "--allowedTools", "mcp__zischt"]
        code, lines, captured = self.run_fake(args, [{"call_tool": "grep", "input": {}, "id": "t1"}, {"sleep": 1}])
        self.assertEqual(code, 0)
        self.assertEqual(lines[0]["tools"], ["mcp__zischt__grep"])
        self.assertEqual(lines[0]["mcp_servers"], [{"name": "zischt", "status": "connected"}])
        self.assertEqual(Bridge.seen[:6], ["server/discover", "initialize", "notifications/initialized", "GET",
                                           "tools/list", "tools/call"])
        self.assertEqual(captured["tool_call_outcomes"], [["answered", 200]])

    def bridge_args(self):
        Bridge.seen = []
        Bridge.calls = []
        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Bridge)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.shutdown)
        config = os.path.join(self.tmp.name, "mcp.json")
        with open(config, "w") as f:
            json.dump({"mcpServers": {"zischt": {"type": "http", "url": "http://127.0.0.1:%d/mcp/x" % server.server_address[1],
                                                 "headers": {"Authorization": "Bearer s3"}}}}, f)
        return BASE + ["--mcp-config", config, "--allowedTools", "mcp__zischt"]

    def test_tool_calls_go_one_after_another_unless_parallel(self):
        steps = [{"call_tool": "a", "id": "t1"}, {"call_tool": "b", "id": "t2"}, {"sleep": 1.5}]
        self.run_fake(self.bridge_args(), steps)
        order = [(kind, name) for kind, name, _ in Bridge.calls]
        self.assertEqual(order, [("start", "a"), ("end", "a"), ("start", "b"), ("end", "b")])
        self.run_fake(self.bridge_args(), [{"parallel_calls": True}] + steps)
        starts = [name for kind, name, _ in Bridge.calls[:2]]
        self.assertEqual(sorted(starts), ["a", "b"])
        self.assertEqual([kind for kind, _, _ in Bridge.calls[:2]], ["start", "start"])

    def test_message_delta_carries_all_four_counts(self):
        _, lines, _ = self.run_fake(BASE, [{"usage": {"input_tokens": 7}}, {"text": "x"}, {"stop": "end_turn"}])
        delta = [l["event"] for l in lines if l["type"] == "stream_event" and l["event"]["type"] == "message_delta"][0]
        self.assertEqual(sorted(delta["usage"]), ["cache_creation_input_tokens", "cache_read_input_tokens",
                                                  "input_tokens", "output_tokens"])
        self.assertEqual(delta["usage"]["input_tokens"], 7)

    def test_rounds_follow_the_tool_results_in_the_transcript(self):
        script = {"rounds": [[{"result": "first"}], [{"result": "second"}]]}
        transcript = "This is the conversation so far\n\n## User\n\nhi\n\n## Tool result (grep, call c)\n\n```\nx\n```"
        stdin = json.dumps({"type": "user", "message": {"role": "user", "content": [{"type": "text", "text": transcript}]}}) + "\n"
        _, lines, _ = self.run_fake(BASE, script)
        self.assertEqual(lines[-1]["result"], "first")
        _, lines, _ = self.run_fake(BASE, script, stdin)
        self.assertEqual(lines[-1]["result"], "second")

    def test_a_session_waits_for_results_then_takes_the_next_user_message(self):
        script = {"turns": [
            {"rounds": [[{"tool": "grep", "id": "t1"}, {"stop": "tool_use"}, {"call_tool": "grep", "id": "t1"},
                         {"await_results": True}],
                        [{"text": "found"}, {"stop": "end_turn"}, {"result": "found"}]]},
            {"rounds": [[{"text": "again"}, {"stop": "end_turn"}, {"result": "second turn"}]]},
        ]}
        second = json.dumps({"type": "user", "message": {"role": "user", "content": [{"type": "text", "text": "more"}]}}) + "\n"
        code, lines, captured = self.run_fake(self.bridge_args(), script, USER + second)
        self.assertEqual(code, 0)
        users = [l for l in lines if l["type"] == "user"]
        self.assertEqual(users[0]["message"]["content"][0]["tool_use_id"], "t1")
        self.assertEqual(users[0]["message"]["content"][0]["content"][0]["text"], "result of grep")
        self.assertEqual([l["result"] for l in lines if l["type"] == "result"], ["found", "second turn"])
        starts = [l["event"]["message"]["usage"] for l in lines
                  if l["type"] == "stream_event" and l["event"]["type"] == "message_start"]
        self.assertEqual(starts[0]["cache_read_input_tokens"], 0)
        self.assertGreater(starts[1]["cache_read_input_tokens"], 0)
        self.assertEqual([m["message"]["content"][0]["text"] for m in captured["stdin"]], ["hi", "more"])
        self.assertEqual(captured["tool_results"], [{"id": "t1", "text": "result of grep", "is_error": False}])
        # Nothing sent: nothing to wait for.
        code, _, _ = self.run_fake(BASE, [{"await_results": True}, {"result": "x"}])
        self.assertEqual(code, 0)

    def test_a_replayed_transcript_starts_at_the_turn_of_its_last_user_heading(self):
        script = {"turns": [{"rounds": [[{"result": "t0"}]]}, {"rounds": [[{"result": "t1r0"}], [{"result": "t1r1"}]]}]}
        transcript = ("Preface\n\n## User\n\nhi\n\n## Assistant\n\nok\n\n## User\n\nmore"
                      "\n\n## Tool result (grep, call c)\n\n```\nx\n```")
        stdin = json.dumps({"type": "user", "message": {"role": "user", "content": [{"type": "text", "text": transcript}]}}) + "\n"
        _, lines, _ = self.run_fake(BASE, script, stdin)
        self.assertEqual(lines[-1]["result"], "t1r1")

    def test_not_logged_in_prints_the_observed_lines_and_exits_1(self):
        code, lines, _ = self.run_fake(BASE, [{"not_logged_in": True}])
        self.assertEqual(code, 1)
        self.assertEqual(lines[-2]["message"]["model"], "<synthetic>")
        self.assertEqual(lines[-1]["result"], "Not logged in \u00b7 Please run /login")
        self.assertTrue(lines[-1]["is_error"])


if __name__ == "__main__":
    unittest.main()
