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
# second run's transcript holds the command's output), and the terminal is
# left idle for 20 s under netcheck with the server up (idle netcheck).
# ZISCHT_SERVER_BIN picks the server binary (default the release build), so
# a packaged binary can be checked too. Output: $ZISCHT_OUT (default
# /work/build/e2e-claude). Exit 0 only if everything passed.
#
# real <model>: the scenarios shell, read, edit and multi of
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
# scenarios' conversations to Anthropic under that login.
set -uo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
mode="${1:-mock}"

if [[ "$mode" == real ]]; then
    model="${2:?usage: e2e-claude.sh real <model>   (for example haiku or sonnet)}"
    if [[ -e /.dockerenv ]]; then
        echo "e2e-claude: run the real mode on the host; it starts its own isolated container" >&2
        exit 2
    fi
    exec "$root/scripts/e2e-real.sh" claude "$model" shell read edit multi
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

[[providers.models]]
id = "sonnet"
display_name = "Claude Sonnet (stand-in)"
context_window = 150000
CFG

failed=()
server_bin="${ZISCHT_SERVER_BIN:-/target/server/release/zischt-server}"
"$server_bin" --config "$config" --check-config >"$out/check-config.txt" 2>&1 || failed+=(check-config)
grep -q 'provider "claude": command .* found at' "$out/check-config.txt" || failed+=(check-config-command)

export FAKECLAUDE_SCRIPT="$root/tools/fakeclaude/e2e/core.json"
# Four conversations in sequence, each with its own server start (as the
# real mode runs its scenarios): the provider's working directory, the
# start-up sweep and config_dir are shared between them, like there.
for scenario in s1 s2 s3 s4; do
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
for p in problems:
    print("e2e-claude: " + p, file=sys.stderr)
print("record: %d runs, %d claude_call lines" % (len(runs), len(calls)))
sys.exit(1 if problems else 0)
PY
done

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
# One working directory for all four, still there, empty.
python3 -I - "$out" <<'PY' || failed+=(working-directory)
import json, os, sys
cwds = {json.load(open(os.path.join(sys.argv[1], s, "fakeclaude-capture.json")))["cwd"] for s in ["s1", "s2", "s3", "s4"]}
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
