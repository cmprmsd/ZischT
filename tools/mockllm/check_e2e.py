#!/usr/bin/env python3
"""Checks an end-to-end run against an expectations file.

Usage: check_e2e.py <expect.json> --server-log <path> --mock-log <path>

The expectations file is a JSON object; every key is optional:

  "server_log":        regexes that must match server.log lines in this order,
                       each on a line after the previous match
  "server_log_counts": {regex: n}, the exact number of matching lines
  "requests":          the exact number of requests the mock received
  "request":           list of checks on one logged mock request:
                       {"n": 2, "model": "beta", "last_role": "tool",
                        "contains": [text...], "excludes": [text...],
                        "matches": [regex...], "contains_file": [path...],
                        "system_contains": [text...],
                        "system_excludes": [text...],
                        "system_matches": [regex...],
                        "tools_contains": [name...], "tools": [name...],
                        "roles": [role...], "calls": [name...],
                        "tool_contains": [text...],
                        "user_contains": [text...],
                        "user_excludes": [text...]},
                       applied to last_content (system_*: to the request's
                       system message); contains_file means the
                       file's content (without its final newline) as read
                       here, numbered as read_files renders it; tools_contains:
                       function names the request offered; tools: the exact
                       offered function names, in order; roles: the exact
                       message roles; calls: the exact function names of the
                       assistant messages' tool calls; tool_contains: texts
                       each found in some tool message (first 400 characters);
                       user_contains: texts each found in some user message
                       (first 4000 characters); user_excludes: texts found
                       in no user message (first 4000 characters)
  "files":             list of {"path": ..., "content": ...}: the file exists
                       with exactly this content
  "show":              mock request numbers whose last message is printed,
                       for recording what the model was given
  "helper_requests_min": {kind: n}, at least n helper requests of that kind
                       (the mock's <log>-helpers.jsonl)
  "helper_user_contains": {kind: [text...]}, each text in the user message
                       of some helper request of that kind
  "helper_user_not_contains": {kind: [text...]}, no helper request of that
                       kind has the text in its user message
  "helper_requests":   {kind: n}, exactly n helper requests of that kind

Always checked: the mock rejected no request (a conversation a strict
provider would refuse; the mock logs such a request with "rejected").

Prints one line per check and exits 1 if any failed.
"""
import argparse
import json
import re
import sys


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("expect")
    parser.add_argument("--server-log", required=True)
    parser.add_argument("--mock-log", required=True)
    args = parser.parse_args()

    with open(args.expect) as f:
        expect = json.load(f)
    with open(args.server_log, errors="replace") as f:
        server_lines = f.read().splitlines()
    try:
        with open(args.mock_log) as f:
            requests = [json.loads(line) for line in f if line.strip()]
    except FileNotFoundError:
        requests = []
    rejected = [request for request in requests if request.get("rejected")]
    requests = [request for request in requests if not request.get("rejected")]
    by_number = {request["n"]: request for request in requests}

    helper_log = args.mock_log[:-len(".jsonl")] if args.mock_log.endswith(".jsonl") else args.mock_log
    try:
        with open(helper_log + "-helpers.jsonl") as f:
            helper_requests = [json.loads(line) for line in f if line.strip()]
    except FileNotFoundError:
        helper_requests = []

    failures = []

    def check(ok, description):
        print(("ok    " if ok else "FAIL  ") + description)
        if not ok:
            failures.append(description)

    check(not rejected, f"mock rejected no request (rejected {len(rejected)})")
    for request in rejected:
        print(f"      rejected: {request['rejected']} (roles {request.get('roles')})")

    line = 0
    for pattern in expect.get("server_log", []):
        regex = re.compile(pattern)
        found = next((i for i in range(line, len(server_lines)) if regex.search(server_lines[i])), None)
        check(found is not None, f"server.log matches {pattern!r} after line {line}")
        if found is None:
            break
        line = found + 1

    for pattern, count in expect.get("server_log_counts", {}).items():
        regex = re.compile(pattern)
        actual = sum(1 for text in server_lines if regex.search(text))
        check(actual == count, f"server.log has {count} line(s) matching {pattern!r} (found {actual})")

    if "requests" in expect:
        check(len(requests) == expect["requests"],
              f"mock received {expect['requests']} request(s) (found {len(requests)})")

    for spec in expect.get("request", []):
        number = spec["n"]
        request = by_number.get(number)
        if request is None:
            check(False, f"mock request {number} exists")
            continue
        content = request.get("last_content") or ""
        if "model" in spec:
            check(request.get("model") == spec["model"],
                  f"request {number} model is {spec['model']!r} (found {request.get('model')!r})")
        if "last_role" in spec:
            check(request.get("last_role") == spec["last_role"],
                  f"request {number} last message role is {spec['last_role']!r} "
                  f"(found {request.get('last_role')!r})")
        for text in spec.get("contains", []):
            check(text in content, f"request {number} last message contains {text!r}")
        for text in spec.get("excludes", []):
            check(text not in content, f"request {number} last message does not contain {text!r}")
        for path in spec.get("contains_file", []):
            try:
                with open(path) as f:
                    lines = f.read().rstrip("\n").split("\n")
            except OSError as err:
                check(False, f"{path} is readable ({err})")
                continue
            numbered = "\n".join(f"{i}|{line}" for i, line in enumerate(lines, 1))
            check(numbered in content, f"request {number} last message holds {path} as numbered lines")
        system = request.get("system_content") or ""
        for text in spec.get("system_contains", []):
            check(text in system, f"request {number} system message contains {text!r}")
        for text in spec.get("system_excludes", []):
            check(text not in system, f"request {number} system message lacks {text!r}")
        for pattern in spec.get("system_matches", []):
            check(re.search(pattern, system) is not None,
                  f"request {number} system message matches {pattern!r}")
        if "roles" in spec:
            check(request.get("roles") == spec["roles"],
                  f"request {number} roles are {spec['roles']} (found {request.get('roles')})")
        if "calls" in spec:
            check(request.get("calls") == spec["calls"],
                  f"request {number} calls are {spec['calls']} (found {request.get('calls')})")
        for text in spec.get("tool_contains", []):
            check(any(text in content for content in request.get("tool_contents") or []),
                  f"request {number} has a tool message containing {text!r}")
        for text in spec.get("user_contains", []):
            check(any(text in content for content in request.get("user_contents") or []),
                  f"request {number} has a user message containing {text!r}")
        for text in spec.get("user_excludes", []):
            check(all(text not in content for content in request.get("user_contents") or []),
                  f"request {number} has no user message containing {text!r}")
        for name in spec.get("tools_contains", []):
            check(name in (request.get("tools") or []), f"request {number} offers the function {name!r}")
        if "tools" in spec:
            check(request.get("tools") == spec["tools"],
                  f"request {number} offers exactly {spec['tools']} (found {request.get('tools')})")
        for pattern in spec.get("matches", []):
            check(re.search(pattern, content) is not None,
                  f"request {number} last message matches {pattern!r}")

    for kind, count in expect.get("helper_requests_min", {}).items():
        actual = sum(1 for request in helper_requests if request.get("kind") == kind)
        check(actual >= count, f"mock received at least {count} {kind} helper request(s) (found {actual})")
    for kind, count in expect.get("helper_requests", {}).items():
        actual = sum(1 for request in helper_requests if request.get("kind") == kind)
        check(actual == count, f"mock received exactly {count} {kind} helper request(s) (found {actual})")
    for kind, texts in expect.get("helper_user_not_contains", {}).items():
        contents = [request.get("user_content") or "" for request in helper_requests if request.get("kind") == kind]
        for text in texts:
            check(all(text not in content for content in contents),
                  f"no {kind} helper request's user message contains {text!r}")
    for kind, texts in expect.get("helper_user_contains", {}).items():
        contents = [request.get("user_content") or "" for request in helper_requests if request.get("kind") == kind]
        for text in texts:
            check(any(text in content for content in contents),
                  f"a {kind} helper request's user message contains {text!r}")

    for spec in expect.get("files", []):
        try:
            with open(spec["path"]) as f:
                actual = f.read()
        except OSError as err:
            check(False, f"{spec['path']} is readable ({err})")
            continue
        check(actual == spec["content"],
              f"{spec['path']} holds {spec['content']!r} (found {actual!r})")

    for number in expect.get("show", []):
        request = by_number.get(number, {})
        print(f"== request {number} last message ({request.get('last_role')}):")
        print(request.get("last_content"))

    if failures:
        print(f"check_e2e: {len(failures)} check(s) failed", file=sys.stderr)
        return 1
    print("check_e2e: all checks passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
