#!/usr/bin/env bash
# Run the companion server and the terminal together, drive one agent
# conversation and check the server saw the whole exchange.
# Run inside the container. Usage: e2e-agent.sh <server-config> [VAR=value...]
# The VAR=value arguments go to netcheck.sh (and from there to the terminal).
#   WARP_SERVER_ROOT_URL  address the terminal is given (default http://127.0.0.1:8787)
#   ZISCHT_UI_SCRIPT        UI steps (default scripts/ui-agent-prompt.sh)
# Environment of this script:
#   ZISCHT_SERVER_ADDR      host:port polled for /healthz before the terminal starts
#                         (default 127.0.0.1:8787; must match the config's listen)
#   ZISCHT_SERVER_BIN       server binary or wrapper (default the release build)
#   MOCKLLM_SCRIPT        when set, start tools/mockllm on 127.0.0.1:8899 with this
#                         script before the server; its request log is
#                         $ZISCHT_OUT/mockllm.jsonl and its pid is exported to the UI
#                         steps as MOCKLLM_PID
#   E2E_EXPECT            expectations file for tools/mockllm/check_e2e.py, which
#                         then replaces the built-in server log check
#   E2E_CHECK=0           skip the log check (for experiments); prints SKIPPED
# Without E2E_EXPECT, exit 0 only if netcheck passes and server.log shows, in
# order: the prompt, the proposed command, its result and the final reply.
set -uo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
config="${1:?usage: e2e-agent.sh <server-config> [VAR=value...]}"
shift
out="${ZISCHT_OUT:-/work/build}"
server_bin="${ZISCHT_SERVER_BIN:-/target/server/release/zischt-server}"
server_addr="${ZISCHT_SERVER_ADDR:-127.0.0.1:8787}"
server_log="$out/server.log"
mock_log="$out/mockllm.jsonl"
url="${WARP_SERVER_ROOT_URL:-http://127.0.0.1:8787}"
mkdir -p "$out"
# The mock logs helper requests apart, to mockllm-helpers.jsonl.
rm -f "$mock_log" "$out/mockllm-helpers.jsonl"

# TERM, then KILL after a short grace period: a wrapper that does not pass the
# signal on must not hang the run.
stop() {
    local pid="$1"
    kill "$pid" 2>/dev/null || return 0
    for _ in $(seq 30); do
        kill -0 "$pid" 2>/dev/null || { wait "$pid" 2>/dev/null; return 0; }
        sleep 0.1
    done
    echo "e2e-agent: pid $pid ignored TERM; sending KILL" >&2
    kill -KILL "$pid" 2>/dev/null
    wait "$pid" 2>/dev/null
    return 0
}

server_pid=""
mock_pid=""
trap 'stop_all' EXIT
stop_all() {
    [[ -n "$server_pid" ]] && stop "$server_pid"
    [[ -n "$mock_pid" ]] && stop "$mock_pid"
    server_pid=""
    mock_pid=""
}

# Polls url until it answers or pid has exited.
await() {
    local url="$1" pid="$2"
    for _ in $(seq 100); do
        curl -sS -o /dev/null "$url" 2>/dev/null && return 0
        kill -0 "$pid" 2>/dev/null || return 1
        sleep 0.1
    done
    return 1
}

if [[ -n "${MOCKLLM_SCRIPT:-}" ]]; then
    python3 "$root/tools/mockllm/mockllm.py" --host 127.0.0.1 --port 8899 \
        --script "$MOCKLLM_SCRIPT" --log "$mock_log" >"$out/mockllm.out" 2>&1 &
    mock_pid=$!
    if ! await http://127.0.0.1:8899/ "$mock_pid"; then
        echo "e2e-agent: the mock provider did not start" >&2
        cat "$out/mockllm.out" >&2
        exit 2
    fi
    export MOCKLLM_PID="$mock_pid"
fi

NO_COLOR=1 "$server_bin" --config "$config" >"$server_log" 2>&1 &
server_pid=$!

if ! await "http://$server_addr/healthz" "$server_pid" \
    || ! curl -fsS "http://$server_addr/healthz" >/dev/null 2>&1; then
    echo "e2e-agent: the server did not become healthy at $server_addr" >&2
    cat "$server_log" >&2
    exit 2
fi

ZISCHT_UI_SCRIPT="${ZISCHT_UI_SCRIPT:-$root/scripts/ui-agent-prompt.sh}" \
    "$root/scripts/netcheck.sh" "WARP_SERVER_ROOT_URL=$url" NETCHECK_SECONDS=20 "$@"
netcheck=$?

stop_all
trap - EXIT

echo "== server.log agent lines"
grep -E 'agent_request|agent_finished|unhandled' "$server_log"

if [[ "${E2E_CHECK:-1}" == 0 ]]; then
    echo "e2e-agent: log check SKIPPED (E2E_CHECK=0); netcheck exit $netcheck"
    exit "$netcheck"
fi

if [[ -n "${E2E_EXPECT:-}" ]]; then
    python3 "$root/tools/mockllm/check_e2e.py" "$E2E_EXPECT" \
        --server-log "$server_log" --mock-log "$mock_log" || exit 1
else
    # Each pattern must match a line after the line the previous one matched.
    patterns=(
        'agent_request .*inputs=user_query( |$)'
        'agent_finished .*tool_calls=run_shell_command( |$)'
        'agent_request .*inputs=tool_call_result:run_shell_command( |$)'
        'agent_finished .*reason=done .*tool_calls=-( |$)'
    )
    line=0
    for pattern in "${patterns[@]}"; do
        found="$(tail -n "+$((line + 1))" "$server_log" | grep -nE "$pattern" | head -1 | cut -d: -f1)"
        if [[ -z "$found" ]]; then
            echo "e2e-agent: server.log has no line matching '$pattern' after line $line" >&2
            exit 1
        fi
        line=$((line + found))
    done
fi

[[ $netcheck -eq 0 ]] || { echo "e2e-agent: netcheck failed" >&2; exit 1; }
echo "e2e-agent: ok"
