"""Tests for the logging stub server."""
import json
import os
import sys
import tempfile
import threading
import unittest
import urllib.error
import urllib.request

sys.path.insert(0, os.path.dirname(__file__))


class LogStubTest(unittest.TestCase):
    def setUp(self):
        import logstub

        self.tmp = tempfile.TemporaryDirectory()
        self.log_path = os.path.join(self.tmp.name, "stub.jsonl")
        self.server = logstub.make_server("127.0.0.1", 0, self.log_path)
        self.port = self.server.server_address[1]
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    def tearDown(self):
        self.server.shutdown()
        self.server.server_close()
        self.tmp.cleanup()

    def request(self, method, path, body=None, headers=None):
        req = urllib.request.Request(
            f"http://127.0.0.1:{self.port}{path}", data=body, method=method, headers=headers or {}
        )
        try:
            with urllib.request.urlopen(req) as resp:
                return resp.status, resp.read()
        except urllib.error.HTTPError as err:
            return err.code, err.read()

    def lines(self):
        with open(self.log_path) as f:
            return [json.loads(line) for line in f]

    def test_graphql_post_is_logged_with_operation_and_auth_and_answered_404(self):
        status, body = self.request(
            "POST",
            "/graphql/v2",
            body=json.dumps({"operationName": "GetUser", "query": "query GetUser { user }"}).encode(),
            headers={"Authorization": "Bearer t", "Content-Type": "application/json"},
        )
        self.assertEqual(status, 404)
        self.assertEqual(json.loads(body), {})
        lines = self.lines()
        self.assertEqual(len(lines), 1)
        self.assertEqual(lines[0]["method"], "POST")
        self.assertEqual(lines[0]["path"], "/graphql/v2")
        self.assertEqual(lines[0]["operationName"], "GetUser")
        self.assertEqual(lines[0]["authorization"], "Bearer t")
        self.assertEqual(lines[0]["content-type"], "application/json")
        self.assertGreater(lines[0]["body_bytes"], 0)

    def test_operation_name_is_taken_from_query_text_when_field_is_absent(self):
        self.request("POST", "/graphql/v2", body=json.dumps({"query": "mutation CreateFolder($i: X) { a }"}).encode())
        self.assertEqual(self.lines()[0]["operationName"], "CreateFolder")

    def test_query_string_is_split_from_path(self):
        self.request("GET", "/client_version?channel=oss&x=1")
        line = self.lines()[0]
        self.assertEqual(line["path"], "/client_version")
        self.assertEqual(line["query"], "channel=oss&x=1")
        self.assertIsNone(line["operationName"])

    def test_non_json_body_is_logged_without_failing(self):
        status, _ = self.request("POST", "/ai/multi-agent", body=b"\x08\x01\xff\xfe", headers={"Content-Type": "application/x-protobuf"})
        self.assertEqual(status, 404)
        line = self.lines()[0]
        self.assertEqual(line["body_bytes"], 4)
        self.assertIsNone(line["operationName"])

    def test_websocket_upgrade_is_logged_and_refused(self):
        status, _ = self.request("GET", "/graphql/v2", headers={"Upgrade": "websocket", "Connection": "Upgrade"})
        self.assertEqual(status, 404)
        self.assertTrue(self.lines()[0]["websocket_upgrade"])


if __name__ == "__main__":
    unittest.main()
