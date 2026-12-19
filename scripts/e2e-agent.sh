#!/usr/bin/env bash
# Run the companion server and the terminal together, drive one agent
# conversation and check the server saw the whole exchange.
# Run inside the container. Usage: e2e-agent.sh <server-config> [VAR=value...]
# The VAR=value arguments go to netcheck.sh (and from there to the terminal).
#   WARP_SERVER_ROOT_URL  address the terminal is given (default http://127.0.0.1:8787)
#   WARP_UI_SCRIPT        UI steps (default scripts/ui-agent-prompt.sh)
#   E2E_CHECK=0           skip the server log check (for experiments)
# Exit 0 only if netcheck passes and server.log shows, in order: the prompt,
# the proposed command, its result and the final reply.
set -uo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
config="${1:?usage: e2e-agent.sh <server-config> [VAR=value...]}"
shift
out="${WARP_OUT:-/work/build}"
server_bin="${WARP_SERVER_BIN:-/target/server/release/warp-local-server}"
server_log="$out/server.log"
url="${WARP_SERVER_ROOT_URL:-http://127.0.0.1:8787}"
mkdir -p "$out"

NO_COLOR=1 "$server_bin" --config "$config" >"$server_log" 2>&1 &
server_pid=$!
trap 'kill "$server_pid" 2>/dev/null' EXIT

ready=0
for _ in $(seq 100); do
    if curl -fsS http://127.0.0.1:8787/healthz >/dev/null 2>&1; then ready=1; break; fi
    kill -0 "$server_pid" 2>/dev/null || break
    sleep 0.1
done
if [[ $ready -ne 1 ]]; then
    echo "e2e-agent: the server did not become healthy" >&2
    cat "$server_log" >&2
    exit 2
fi

WARP_UI_SCRIPT="${WARP_UI_SCRIPT:-$root/scripts/ui-agent-prompt.sh}" \
    "$root/scripts/netcheck.sh" "WARP_SERVER_ROOT_URL=$url" NETCHECK_SECONDS=20 "$@"
netcheck=$?

kill "$server_pid" 2>/dev/null
wait "$server_pid" 2>/dev/null
trap - EXIT

echo "== server.log agent lines"
grep -E 'agent_request|agent_finished|unhandled' "$server_log"

[[ "${E2E_CHECK:-1}" == 0 ]] && exit "$netcheck"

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

[[ $netcheck -eq 0 ]] || { echo "e2e-agent: netcheck failed" >&2; exit 1; }
echo "e2e-agent: ok"
