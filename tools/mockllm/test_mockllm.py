"""Tests for the scripted OpenAI-compatible mock provider."""
import json
import os
import sys
import tempfile
import threading
import unittest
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

    def chat(self, messages, model="alpha", tools=None):
        body = {"model": model, "stream": True, "messages": messages}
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

    def test_rounds_advance_per_request(self):
        self.start([{"text": "one"}, {"text": "two"}])
        answers = []
        for _ in range(3):
            chunks = self.chunks(self.chat([{"role": "user", "content": "go"}]))
            answers.append("".join(c["choices"][0]["delta"].get("content") or "" for c in chunks))
        self.assertEqual(answers, ["one", "two", "script exhausted"])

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

    def test_command_id_placeholder_is_filled_from_the_last_tool_message(self):
        self.start([
            {"tool_calls": [{"name": "wait_for_command", "arguments": {"command_id": "{{command_id}}"}}]},
        ])
        chunks = self.chunks(self.chat([
            {"role": "user", "content": "wait"},
            {"role": "tool", "tool_call_id": "c1",
             "content": "Still running (command_id abc-123). Output so far:\n\nCall wait_for_command"},
        ]))
        arguments = "".join(
            call["function"]["arguments"]
            for c in chunks
            for call in c["choices"][0]["delta"].get("tool_calls", [])
        )
        self.assertEqual(json.loads(arguments), {"command_id": "abc-123"})


if __name__ == "__main__":
    unittest.main()
