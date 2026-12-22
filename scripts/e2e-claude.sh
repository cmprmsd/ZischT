#!/usr/bin/env bash
# End-to-end checks of the claude-code provider: terminal -> server ->
# `claude` (headless, stream-json) -> the server's MCP bridge.
#
# Usage:
#   e2e-claude.sh [mock]          inside the build container
#                                 (scripts/in-container.sh scripts/e2e-claude.sh)
#   e2e-claude.sh real <model>    on the HOST, for a machine with a Claude Code
#                                 login token; see below
#
# mock (default): the server runs a claude-code provider whose command is the
# stand-in tools/fakeclaude/fakeclaude.py, playing tools/fakeclaude/e2e/core.json
# (round 1: one run_shell_command call; round 2: the answer), four times in
# sequence with a server start each, as the real mode runs its scenarios
# (shared runtime directory and config_dir). Each terminal conversation is
# driven by the usual UI steps (prompt, approval, answer;
# scripts/ui-agent-prompt.sh) through scripts/e2e-agent.sh, which checks the
# server log and runs netcheck around the terminal. Then the stand-in's own
# record is checked (two runs; the bridge listed the terminal's tools; the
# second run's transcript holds the command's output). These four run with
# session_idle_secs = 0 (no live sessions: one process per model call);
# E2E_CLAUDE_STAGE1 runs fewer of them. Then, with live sessions on, one
# conversation of three tool rounds (a cd, a write, an append; three
# approvals) and a second prompt (tools/fakeclaude/e2e/sessions.json): it
# must take ONE claude process, the server log must show 1 session=new and
# 4 session=reused calls, the stand-in must have got the second prompt on
# stdin (no transcript) and the three results over the bridge, the first
# with the note of the changed working directory. Then a follow-up
# conversation (tools/fakeclaude/e2e/followup.json): one tool round and an
# answer, a typed second prompt whose turn has a tool round of its own (its
# tools/call comes without _meta, with the same arguments as the first
# turn's): again ONE process, 4 calls (1 new, 3 reused), the second prompt on
# stdin. A reused call after an answer also shows that the terminal gave the
# answer back unchanged (the session compares it). Last, the terminal is
# left idle for 20 s under netcheck with the server up (idle netcheck).
# ZISCHT_SERVER_BIN picks the server binary (default the release build), so
# a packaged binary can be checked too. Output: $ZISCHT_OUT (default
# /work/build/e2e-claude). Exit 0 only if everything passed.
#
# real <model>: the scenarios shell, read, edit, multi, long-output and ask of
# scripts/e2e-real.sh through the claude-code provider with the real client,
# in e2e-real.sh's isolation (its own container without the repository, the
# terminal as a second user, connection and key checks). The host's claude
# install (the @anthropic-ai/claude-code npm package; its bin/claude.exe is a
# native binary needing only glibc) is mounted read-only into that
# container (or a native claude binary). It is looked for as `claude` in
# PATH, ~/.npm-global/bin, ~/.local/bin and /usr/bin; E2E_CLAUDE_DIR names
# the package directory or the binary otherwise. The token goes by NAME: CLAUDE_CODE_OAUTH_TOKEN (from
# `claude setup-token`) must be set in the environment, or E2E_CLAUDE_KEY_ENV
# names another variable (ANTHROPIC_API_KEY); docker run -e passes it, it is
# never on a command line or in a file. The run refuses to start when
# `claude auth status` in the container does not report a login. It sends the
# scenarios' conversations to Anthropic under that login. With live sessions
# on (the default; E2E_CLAUDE_SESSION_IDLE_SECS=0 for none), each scenario
# also prints a SESSIONS line from the server log: processes started, calls
# that reused a session, misses by kind, the sums of cache_read_tokens and
# prompt_tokens, and whether a second user prompt reused the process. A COSTS
# line gives the server's summed estimate (cost_microusd) and the client's own
# total (client_cost_microusd), for comparison.
set -uo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
mode="${1:-mock}"

if [[ "$mode" == real ]]; then
    model="${2:?usage: e2e-claude.sh real <model>   (for example haiku or sonnet)}"
    if [[ -e /.dockerenv ]]; then
        echo "e2e-claude: run the real mode on the host; it starts its own isolated container" >&2
        exit 2
    fi
    exec "$root/scripts/e2e-real.sh" claude "$model" shell read edit multi long-output ask followup
fi
[[ "$mode" == mock ]] || { echo "usage: e2e-claude.sh [mock] | real <model>" >&2; exit 2; }

out="${ZISCHT_OUT:-/work/build/e2e-claude}"
rm -rf "$out"
mkdir -p "$out"
fake="$root/tools/fakeclaude/fakeclaude.py"
config="$out/config.toml"
cat >"$config" <<CFG
listen = "127.0.0.1:8787"
default_model = "claude/sonnet"

[helpers]
enabled = false

[[providers]]
name = "claude"
kind = "claude-code"
command = "$fake"
env = ["FAKECLAUDE_SCRIPT", "FAKECLAUDE_CAPTURE", "FAKECLAUDE_RUNS"]
config_dir = "$out/claude-config"
session_idle_secs = 0

[[providers.models]]
id = "sonnet"
display_name = "Claude Sonnet (stand-in)"
context_window = 150000
# Claude Haiku 5.5's: core.json's first round has the counts of a recorded run.
price = { input = 0.10, output = 0.50, cache_read = 0.01, cache_write = 0.125, cache_write_1h = 0.20 }
CFG

# The same with live sessions (the default).
sessions_config="$out/config-sessions.toml"
grep -v '^session_idle_secs' "$config" >"$sessions_config"

failed=()
server_bin="${ZISCHT_SERVER_BIN:-/target/server/release/zischt-server}"
"$server_bin" --config "$config" --check-config >"$out/check-config.txt" 2>&1 || failed+=(check-config)
grep -q 'provider "claude": command .* found at' "$out/check-config.txt" || failed+=(check-config-command)

export FAKECLAUDE_SCRIPT="$root/tools/fakeclaude/e2e/core.json"
# Four conversations in sequence, each with its own server start (as the
# real mode runs its scenarios): the provider's working directory, the
# start-up sweep and config_dir are shared between them, like there.
# E2E_CLAUDE_STAGE1 picks fewer of them (experiments; "" for none).
for scenario in ${E2E_CLAUDE_STAGE1-s1 s2 s3 s4}; do
    export FAKECLAUDE_CAPTURE="$out/$scenario/fakeclaude-capture.json"
    export FAKECLAUDE_RUNS="$out/$scenario/fakeclaude-runs.jsonl"
    mkdir -p "$out/$scenario"
    echo "=== conversation $scenario"
    ZISCHT_OUT="$out/$scenario/conversation" ZISCHT_SERVER_BIN="$server_bin" \
        "$root/scripts/e2e-agent.sh" "$config" || failed+=("conversation-$scenario")
    cp "$out/$scenario/conversation/server.log" "$out/$scenario/server.log" 2>/dev/null

    echo "=== the stand-in's record ($scenario)"
    python3 -I - "$FAKECLAUDE_RUNS" "$out/$scenario/server.log" <<'PY' || failed+=("record-$scenario")
import json, sys
runs = [json.loads(line) for line in open(sys.argv[1])]
log = open(sys.argv[2]).read()
problems = []
if len(runs) != 2:
    problems.append("%d claude runs, expected 2" % len(runs))
else:
    if "run_shell_command" not in runs[0]["tools"]:
        problems.append("run 1: run_shell_command was not listed by the bridge")
    if runs[0]["round_text_has_tool_result"] or "say hello and run the proof command" not in runs[0]["text"]:
        problems.append("run 1: not the prompt alone")
    if not runs[1]["round_text_has_tool_result"] or "zischt-proof" not in runs[1]["text"]:
        problems.append("run 2: the transcript lacks the command's result")
calls = [l for l in log.splitlines() if "claude_call " in l]
if not any("outcome=tool_calls" in l and "tool_calls=1" in l for l in calls):
    problems.append("no claude_call line with outcome=tool_calls")
if not any("outcome=answer" in l for l in calls):
    problems.append("no claude_call line with outcome=answer")
# 4 x 0.10 + 7541 x 0.01 + 864 x 0.20 + 360 x 0.50 = 428.61, and
# 4 x 0.10 + 8409 x 0.01 + 100 x 0.50 = 134.49 micro-dollars.
costs = [w for l in log.splitlines() if "agent_usage " in l for w in l.split() if w.startswith("cost_microusd=")]
if costs != ["cost_microusd=429", "cost_microusd=134"]:
    problems.append("estimated costs in the log: %r" % costs)
if not any("outcome=answer" in l and "client_cost_microusd=134" in l for l in calls):
    problems.append("the client's own cost is not in the log")
for p in problems:
    print("e2e-claude: " + p, file=sys.stderr)
print("record: %d runs, %d claude_call lines" % (len(runs), len(calls)))
sys.exit(1 if problems else 0)
PY
done

# Live sessions: one conversation of three tool rounds (a cd, a write, an
# append) and a second prompt, all of it in ONE claude process.
scenario=sessions
export FAKECLAUDE_SCRIPT="$root/tools/fakeclaude/e2e/sessions.json"
export FAKECLAUDE_CAPTURE="$out/$scenario/fakeclaude-capture.json"
export FAKECLAUDE_RUNS="$out/$scenario/fakeclaude-runs.jsonl"
mkdir -p "$out/$scenario"
echo "=== conversation $scenario"
ZISCHT_OUT="$out/$scenario/conversation" ZISCHT_SERVER_BIN="$server_bin" \
    UI_AGENT_PROMPT="change directory, write a file and add to it" \
    UI_AGENT_APPROVALS="Return Return Return" UI_AGENT_FOLLOWUP="and a second question" \
    "$root/scripts/e2e-agent.sh" "$sessions_config" || failed+=("conversation-$scenario")
cp "$out/$scenario/conversation/server.log" "$out/$scenario/server.log" 2>/dev/null
echo "=== the stand-in's record ($scenario)"
python3 -I - "$FAKECLAUDE_RUNS" "$FAKECLAUDE_CAPTURE" "$out/$scenario/server.log" <<'PY' || failed+=("record-$scenario")
import json, re, sys
runs = [json.loads(line) for line in open(sys.argv[1])]
capture = json.load(open(sys.argv[2]))
log = open(sys.argv[3]).read()
problems = []
calls = [l for l in log.splitlines() if "claude_call " in l]
new = sum("session=new" in l for l in calls)
reused = sum("session=reused" in l for l in calls)
print("sessions: %d process start(s), %d claude_call lines, %d new, %d reused" % (len(runs), len(calls), new, reused))
if len(runs) != 1:
    problems.append("%d claude processes, expected 1" % len(runs))
if (len(calls), new, reused) != (5, 1, 4):
    problems.append("expected 5 claude_call lines: 1 new, 4 reused")
texts = [m["message"]["content"][0]["text"] for m in capture.get("stdin", [])]
if len(texts) != 2 or "## User" in texts[0] or not texts[1].startswith("and a second question"):
    problems.append("stdin: expected the prompt and the second prompt, no transcript: %r" % [t[:60] for t in texts])
results = capture.get("tool_results", [])
if [r["id"] for r in results] != ["toolu_s1", "toolu_s2", "toolu_s3"]:
    problems.append("tool results over the bridge: %r" % [r["id"] for r in results])
elif "[Terminal note: the environment is now as follows]" not in results[1]["text"] + results[0]["text"]:
    problems.append("the working directory changed by cd was not noted")
for p in problems:
    print("e2e-claude: " + p, file=sys.stderr)
sys.exit(1 if problems else 0)
PY

# A follow-up that needs the first turn: one process, the second prompt on stdin.
scenario=followup
export FAKECLAUDE_SCRIPT="$root/tools/fakeclaude/e2e/followup.json"
export FAKECLAUDE_CAPTURE="$out/$scenario/fakeclaude-capture.json"
export FAKECLAUDE_RUNS="$out/$scenario/fakeclaude-runs.jsonl"
mkdir -p "$out/$scenario"
echo "=== conversation $scenario"
ZISCHT_OUT="$out/$scenario/conversation" ZISCHT_SERVER_BIN="$server_bin" \
    UI_AGENT_PROMPT="remember the word it prints" \
    UI_AGENT_APPROVALS="Return" UI_AGENT_FOLLOWUP="which word was it, and print it again" \
    UI_AGENT_FOLLOWUP_APPROVALS="Return" \
    "$root/scripts/e2e-agent.sh" "$sessions_config" || failed+=("conversation-$scenario")
cp "$out/$scenario/conversation/server.log" "$out/$scenario/server.log" 2>/dev/null
echo "=== the stand-in's record ($scenario)"
python3 -I - "$FAKECLAUDE_RUNS" "$FAKECLAUDE_CAPTURE" "$out/$scenario/server.log" <<'PY' || failed+=("record-$scenario")
import json, sys
runs = [json.loads(line) for line in open(sys.argv[1])]
capture = json.load(open(sys.argv[2]))
log = open(sys.argv[3]).read()
problems = []
calls = [l for l in log.splitlines() if "claude_call " in l]
new = sum("session=new" in l for l in calls)
reused = sum("session=reused" in l for l in calls)
misses = sorted({w for l in calls for w in l.split() if w.startswith("miss=")})
print("followup: %d process start(s), %d claude_call lines, %d new, %d reused, %s" % (len(runs), len(calls), new, reused, misses))
if len(runs) != 1:
    problems.append("%d claude processes, expected 1" % len(runs))
if (len(calls), new, reused) != (4, 1, 3):
    problems.append("expected 4 claude_call lines: 1 new, 3 reused")
texts = [m["message"]["content"][0]["text"] for m in capture.get("stdin", [])]
if len(texts) != 2 or not texts[1].startswith("which word was it"):
    problems.append("stdin: expected the prompt and the second prompt: %r" % [t[:60] for t in texts])
if [r["id"] for r in capture.get("tool_results", [])] != ["toolu_f1", "toolu_f2"]:
    problems.append("tool results over the bridge: %r" % [r["id"] for r in capture.get("tool_results", [])])
for p in problems:
    print("e2e-claude: " + p, file=sys.stderr)
sys.exit(1 if problems else 0)
PY

echo "=== idle netcheck"
NO_COLOR=1 "$server_bin" --config "$config" >"$out/idle-server.log" 2>&1 &
server_pid=$!
for _ in $(seq 100); do
    curl -fsS -o /dev/null http://127.0.0.1:8787/healthz 2>/dev/null && break
    sleep 0.1
done
ZISCHT_OUT="$out/idle" "$root/scripts/netcheck.sh" WARP_SERVER_ROOT_URL=http://127.0.0.1:8787 NETCHECK_SECONDS=20 \
    >"$out/idle-netcheck.out" 2>&1 || failed+=(idle-netcheck)
kill "$server_pid" 2>/dev/null
wait "$server_pid" 2>/dev/null
# The provider's config_dir was created private and handed over.
[[ "$(stat -c %a "$out/claude-config" 2>/dev/null)" == 700 ]] || failed+=(config-dir)
grep -q "\"config_dir\": \"$out/claude-config\"" "$FAKECLAUDE_CAPTURE" || failed+=(config-dir-passed)
# One working directory for all conversations, still there, empty.
python3 -I - "$out" ${E2E_CLAUDE_STAGE1-s1 s2 s3 s4} sessions followup <<'PY' || failed+=(working-directory)
import json, os, sys
cwds = {json.load(open(os.path.join(sys.argv[1], s, "fakeclaude-capture.json")))["cwd"] for s in sys.argv[2:]}
ok = len(cwds) == 1 and all(os.path.isdir(c) and not os.listdir(c) for c in cwds)
print("working directories: %s" % sorted(cwds))
sys.exit(0 if ok else 1)
PY
# No claude may outlive the calls.
if pgrep -f fakeclaude.py >/dev/null; then
    failed+=(claude-left-running)
fi

if [[ ${#failed[@]} -gt 0 ]]; then
    echo "e2e-claude: FAILED: ${failed[*]}" >&2
    exit 1
fi
echo "e2e-claude: mock passed"
