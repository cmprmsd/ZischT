"""Tests for the scripted OpenAI-compatible mock provider."""
import json
import os
import sys
import tempfile
import threading
import unittest
import urllib.error
import urllib.request

sys.path.insert(0, os.path.dirname(__file__))


class MockLlmTest(unittest.TestCase):
    def start(self, script):
        import mockllm

        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        script_path = os.path.join(self.tmp.name, "script.json")
        with open(script_path, "w") as f:
            json.dump(script, f)
        self.log_path = os.path.join(self.tmp.name, "requests.jsonl")
        self.server = mockllm.make_server("127.0.0.1", 0, script_path, self.log_path)
        self.port = self.server.server_address[1]
        thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        thread.start()
        self.addCleanup(self.server.server_close)
        self.addCleanup(self.server.shutdown)

    def chat(self, messages, model="alpha", tools=None, usage=False):
        body = {"model": model, "stream": True, "messages": messages}
        if usage:
            body["stream_options"] = {"include_usage": True}
        if tools:
            body["tools"] = [
                {"type": "function", "function": {"name": name, "description": "", "parameters": {}}}
                for name in tools
            ]
        req = urllib.request.Request(
            f"http://127.0.0.1:{self.port}/v1/chat/completions",
            data=json.dumps(body).encode(),
            method="POST",
            headers={"Content-Type": "application/json"},
        )
        with urllib.request.urlopen(req) as resp:
            self.assertEqual(resp.status, 200)
            self.assertEqual(resp.headers.get_content_type(), "text/event-stream")
            raw = resp.read().decode()
        data = [line[len("data: "):] for line in raw.split("\n") if line.startswith("data: ")]
        return data

    @staticmethod
    def chunks(data):
        return [json.loads(item) for item in data if item != "[DONE]"]

    def lines(self):
        with open(self.log_path) as f:
            return [json.loads(line) for line in f]

    def test_streams_text_in_chunks_then_done(self):
        self.start([{"text": "Hello world"}])
        data = self.chat([{"role": "user", "content": "hi"}])
        self.assertEqual(data[-1], "[DONE]")
        chunks = self.chunks(data)
        texts = [c["choices"][0]["delta"].get("content") for c in chunks]
        self.assertEqual([t for t in texts if t], ["Hel", "lo ", "wor", "ld"])
        self.assertEqual(chunks[-1]["choices"][0]["finish_reason"], "stop")
        self.assertTrue(all(c["choices"][0]["finish_reason"] is None for c in chunks[:-1]))

    def test_usage_is_sent_last_only_when_asked_for(self):
        round_ = {"text": "hi", "usage": {"prompt_tokens": 40000, "completion_tokens": 1000}}
        self.start([round_, round_])
        chunks = self.chunks(self.chat([{"role": "user", "content": "q"}], usage=True))
        self.assertEqual(chunks[-1]["choices"], [])
        self.assertEqual(chunks[-1]["usage"],
                         {"prompt_tokens": 40000, "completion_tokens": 1000, "total_tokens": 41000})
        chunks = self.chunks(self.chat([{"role": "user", "content": "q"}]))
        self.assertTrue(all("usage" not in item for item in chunks))
        self.assertEqual([line["usage_asked"] for line in self.lines()], [True, False])

    def test_tool_call_arguments_arrive_in_fragments(self):
        arguments = {"queries": ["root"], "path": "/etc/passwd"}
        self.start([{"text": "Looking.", "tool_calls": [{"name": "grep", "arguments": arguments}]}])
        chunks = self.chunks(self.chat([{"role": "user", "content": "find root"}]))
        fragments = [
            call
            for c in chunks
            for call in c["choices"][0]["delta"].get("tool_calls", [])
        ]
        self.assertEqual(len(fragments), 2)
        self.assertTrue(all(f["index"] == 0 for f in fragments))
        self.assertTrue(fragments[0]["id"])
        self.assertEqual(fragments[0]["type"], "function")
        self.assertEqual(fragments[0]["function"]["name"], "grep")
        self.assertNotIn("id", fragments[1])
        parts = [f["function"]["arguments"] for f in fragments]
        self.assertTrue(all(parts))
        self.assertEqual(json.loads("".join(parts)), arguments)
        self.assertEqual(chunks[-1]["choices"][0]["finish_reason"], "tool_calls")

    def test_a_round_with_a_delay_holds_its_stream_open_that_long(self):
        import time
        self.start([{"text": "slow", "delay": 0.6}, {"text": "fast"}])
        started = time.monotonic()
        chunks = self.chunks(self.chat([{"role": "user", "content": "go"}]))
        self.assertGreaterEqual(time.monotonic() - started, 0.6)
        self.assertEqual("".join(c["choices"][0]["delta"].get("content") or "" for c in chunks), "slow")
        started = time.monotonic()
        self.chat([{"role": "user", "content": "go"}])
        self.assertLess(time.monotonic() - started, 0.5)

    def test_rounds_advance_per_request(self):
        self.start([{"text": "one"}, {"text": "two"}])
        answers = []
        for _ in range(3):
            chunks = self.chunks(self.chat([{"role": "user", "content": "go"}]))
            answers.append("".join(c["choices"][0]["delta"].get("content") or "" for c in chunks))
        self.assertEqual(answers, ["one", "two", "script exhausted"])

    def test_helper_requests_use_no_round_and_are_logged_apart(self):
        self.start({"rounds": [{"text": "agent"}],
                    "helpers": {"next_command": ["git status", "ls"], "title": "A title"}})

        def helper(kind):
            data = self.chat([{"role": "system", "content": f"# Something (helper: {kind})\nmore"},
                              {"role": "user", "content": f"data for {kind}"}])
            return "".join(c["choices"][0]["delta"].get("content") or "" for c in self.chunks(data))

        self.assertEqual([helper("next_command") for _ in range(3)], ["git status", "ls", "ls"])
        self.assertEqual(helper("title"), "A title")
        self.assertEqual(helper("commands"), "")
        chunks = self.chunks(self.chat([{"role": "user", "content": "go"}]))
        self.assertEqual("".join(c["choices"][0]["delta"].get("content") or "" for c in chunks), "agent")
        self.assertEqual([line["n"] for line in self.lines()], [1])
        with open(self.log_path[:-len(".jsonl")] + "-helpers.jsonl") as f:
            helpers = [json.loads(line) for line in f]
        self.assertEqual([(h["kind"], h["n"]) for h in helpers],
                         [("next_command", 1), ("next_command", 2), ("next_command", 3), ("title", 1), ("commands", 1)])
        self.assertEqual(helpers[0]["user_content"], "data for next_command")
        self.assertEqual(helpers[0]["system_first_line"], "# Something (helper: next_command)")

    def test_requests_are_logged(self):
        self.start([{"text": "ok"}])
        self.chat(
            [
                {"role": "system", "content": "be brief"},
                {"role": "user", "content": "run it"},
                {"role": "assistant", "content": "", "tool_calls": [{"id": "c1", "type": "function",
                    "function": {"name": "run_shell_command", "arguments": "{}"}}]},
                {"role": "tool", "tool_call_id": "c1", "content": "warp-local-proof"},
            ],
            model="beta",
            tools=["run_shell_command", "grep"],
        )
        lines = self.lines()
        self.assertEqual(len(lines), 1)
        self.assertEqual(lines[0]["n"], 1)
        self.assertEqual(lines[0]["model"], "beta")
        self.assertEqual(lines[0]["roles"], ["system", "user", "assistant", "tool"])
        self.assertEqual(lines[0]["tools"], ["run_shell_command", "grep"])
        self.assertEqual(lines[0]["last_content"], "warp-local-proof")
        self.assertEqual(lines[0]["user_contents"], ["run it"])

    def test_command_id_placeholder_is_filled_from_the_last_tool_message(self):
        self.start([
            {"tool_calls": [{"name": "wait_for_command", "arguments": {"command_id": "{{command_id}}"}}]},
        ])
        chunks = self.chunks(self.chat([
            {"role": "user", "content": "wait"},
            {"role": "assistant", "content": None, "tool_calls": [{"id": "c1", "type": "function",
                "function": {"name": "run_shell_command", "arguments": "{}"}}]},
            {"role": "tool", "tool_call_id": "c1",
             "content": "Still running (command_id abc-123). Output so far:\n\nCall wait_for_command"},
        ]))
        arguments = "".join(
            call["function"]["arguments"]
            for c in chunks
            for call in c["choices"][0]["delta"].get("tool_calls", [])
        )
        self.assertEqual(json.loads(arguments), {"command_id": "abc-123"})

    def test_command_id_placeholder_falls_back_to_the_last_user_message(self):
        self.start([
            {"tool_calls": [{"name": "send_input_to_command",
                             "arguments": {"command_id": "{{command_id}}", "input": "hello"}}]},
        ])
        chunks = self.chunks(self.chat([
            {"role": "user", "content": "answer it\n\nThe user wrote this while a command was "
                                        "still running in the terminal (command_id precmd-7-1). Use it."},
        ]))
        arguments = "".join(
            call["function"]["arguments"]
            for c in chunks
            for call in c["choices"][0]["delta"].get("tool_calls", [])
        )
        self.assertEqual(json.loads(arguments), {"command_id": "precmd-7-1", "input": "hello"})

    def test_document_id_placeholder_and_history_are_logged(self):
        plan = "0b9c3f9e-6a43-4c1e-9d55-2f1f3c8b7a10"
        self.start([
            {"tool_calls": [{"name": "read_plan", "arguments": {"document_id": "{{document_id}}"}}]},
        ])
        chunks = self.chunks(self.chat([
            {"role": "user", "content": "plan"},
            {"role": "assistant", "content": None, "tool_calls": [{"id": "c1", "type": "function",
                "function": {"name": "create_plan", "arguments": "{}"}}]},
            {"role": "tool", "tool_call_id": "c1", "content": f"Created the plan. document_id {plan} (use it)"},
            {"role": "assistant", "content": None, "tool_calls": [{"id": "c2", "type": "function",
                "function": {"name": "update_todos", "arguments": "{}"}}]},
            {"role": "tool", "tool_call_id": "c2", "content": "The todo list is updated."},
        ]))
        arguments = "".join(
            call["function"]["arguments"]
            for c in chunks
            for call in c["choices"][0]["delta"].get("tool_calls", [])
        )
        self.assertEqual(json.loads(arguments), {"document_id": plan})
        line = self.lines()[0]
        self.assertEqual(line["calls"], ["create_plan", "update_todos"])
        self.assertEqual(line["tool_contents"][1], "The todo list is updated.")


    def post(self, messages):
        """Posts a chat request; returns the status and the parsed body of an error."""
        body = json.dumps({"model": "alpha", "stream": True, "messages": messages}).encode()
        req = urllib.request.Request(
            f"http://127.0.0.1:{self.port}/v1/chat/completions",
            data=body,
            method="POST",
            headers={"Content-Type": "application/json"},
        )
        try:
            with urllib.request.urlopen(req) as resp:
                resp.read()
                return resp.status, None
        except urllib.error.HTTPError as err:
            return err.code, json.loads(err.read())

    def test_conversations_a_strict_provider_rejects_get_400(self):
        call = lambda id_: {"id": id_, "type": "function", "function": {"name": "grep", "arguments": "{}"}}
        user = {"role": "user", "content": "q"}
        cases = {
            "a tool message answering no call": [
                user, {"role": "tool", "tool_call_id": "c1", "content": "x"},
            ],
            "a tool message answering another message's call": [
                user,
                {"role": "assistant", "content": None, "tool_calls": [call("c1")]},
                {"role": "tool", "tool_call_id": "c1", "content": "x"},
                {"role": "user", "content": "more"},
                {"role": "tool", "tool_call_id": "c1", "content": "again"},
            ],
            "a tool call left unanswered": [
                user,
                {"role": "assistant", "content": None, "tool_calls": [call("c1"), call("c2")]},
                {"role": "tool", "tool_call_id": "c1", "content": "x"},
                {"role": "user", "content": "next"},
            ],
            "a tool call unanswered at the end": [
                user, {"role": "assistant", "content": None, "tool_calls": [call("c1")]},
            ],
            "consecutive assistant messages": [
                user,
                {"role": "assistant", "content": "a"},
                {"role": "assistant", "content": "b"},
                {"role": "user", "content": "next"},
            ],
            "an assistant message at the end": [user, {"role": "assistant", "content": "partial"}],
        }
        self.start([{"text": "ok"}])
        for name, messages in cases.items():
            with self.subTest(name):
                status, error = self.post(messages)
                self.assertEqual(status, 400)
                self.assertEqual(error["error"]["type"], "invalid_request_error")
                self.assertTrue(error["error"]["message"])
        rejected = [line for line in self.lines() if line.get("rejected")]
        self.assertEqual(len(rejected), len(cases))

    def test_a_valid_conversation_is_accepted_and_not_marked_rejected(self):
        self.start([{"text": "ok"}])
        status, _ = self.post([
            {"role": "system", "content": "s"},
            {"role": "user", "content": "q"},
            {"role": "assistant", "content": "Looking.", "tool_calls": [
                {"id": "c1", "type": "function", "function": {"name": "grep", "arguments": "{}"}},
                {"id": "c2", "type": "function", "function": {"name": "grep", "arguments": "{}"}},
            ]},
            {"role": "tool", "tool_call_id": "c2", "content": "y"},
            {"role": "tool", "tool_call_id": "c1", "content": "x"},
            {"role": "assistant", "content": "Found."},
            {"role": "user", "content": "thanks"},
        ])
        self.assertEqual(status, 200)
        self.assertNotIn("rejected", self.lines()[0])


class CheckE2eTest(unittest.TestCase):
    def run_check(self, requests):
        import subprocess

        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        expect = os.path.join(tmp.name, "expect.json")
        server_log = os.path.join(tmp.name, "server.log")
        mock_log = os.path.join(tmp.name, "mock.jsonl")
        with open(expect, "w") as f:
            json.dump({}, f)
        with open(server_log, "w") as f:
            f.write("")
        with open(mock_log, "w") as f:
            for request in requests:
                f.write(json.dumps(request) + "\n")
        checker = os.path.join(os.path.dirname(os.path.abspath(__file__)), "check_e2e.py")
        return subprocess.run(
            [sys.executable, checker, expect, "--server-log", server_log, "--mock-log", mock_log],
            capture_output=True, text=True,
        )

    def test_a_rejected_request_fails_the_check(self):
        result = self.run_check([{"n": 1, "roles": ["user"]},
                                 {"n": 2, "rejected": "consecutive assistant messages"}])
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn("consecutive assistant messages", result.stdout)

    def test_no_rejected_request_passes(self):
        result = self.run_check([{"n": 1, "roles": ["user"]}])
        self.assertEqual(result.returncode, 0, result.stdout)


if __name__ == "__main__":
    unittest.main()
