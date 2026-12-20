#!/usr/bin/env bash
# End-to-end checks of the agent extras: the real terminal against the
# companion server and the scripted mock provider (tools/mockllm). Each phase
# is one e2e-agent.sh run with tools/mockllm/e2e/<phase>.script.json as the
# mock's script and <phase>.expect.json as the pass conditions (check_e2e.py).
# Run inside the container. Usage: e2e-extras.sh <phase>... | all
#   context   ui-attach-block.sh runs `echo block-token-$((100+23))`, selects
#             its block (ctrl+Up), opens a new agent conversation with the
#             block attached (ctrl+shift+Return) and sends a prompt. Pass: the
#             server logged the query with one attached block, and the mock's
#             request ends with a user message holding the prompt, the note
#             that attachments are data, "Exit code: 0", and the block's
#             command and its output block-token-123 each fenced (only the
#             output contains the token).
#   rules     fresh Drive database; ui-rules.sh opens the Warp Drive panel,
#             clicks "Rules", adds the rule e2e-rule "Always end answers with
#             RULE-TOKEN-7" in the terminal's own rule editor, saves it, then
#             starts an agent conversation ("say hello"). Pass: the database
#             holds exactly one live JsonAIFact object with that text (printed);
#             the server logged the request with rules=1 and no rule text (log
#             level trace for the server's own modules); the mock's system
#             message has the rule fenced under "## Rules from Warp Drive" and
#             the user message does not.
#   mcp       a fresh terminal home whose global MCP file
#             (~/.warp-local/.mcp.json) starts tools/mockmcp/mockmcp.py, a stdio
#             MCP server with one tool, proof_token(), answering MCP-TOKEN-9;
#             ui-agent-prompt.sh asks "get the mcp token" and approves the call
#             (UI_AGENT_APPROVALS, default Return). Pass: the server logged the
#             request with mcp_tools=1/1, the turn's tool_calls=mcp, then a
#             call_mcp_tool result and a final answer; no token, tool or server
#             name in server.log; the mock was offered mcp__mockmcp__proof_token
#             and got MCP-TOKEN-9 back as fenced data; the MCP server's own log
#             (mockmcp.log, method names only) shows the tools/call.
#   input     ui-extras-input.sh asks "answer the prompt of a command" and
#             approves two calls (UI_AGENT_APPROVALS, default "Return Return"):
#             the mock runs `sh -c 'read x; echo got-$x'`, which is still
#             running after two seconds, then sends `hello` to it with
#             send_input_to_command (line mode) using the command_id of that
#             result. Pass: the server logged the three turns by kind
#             (run_shell_command, send_input_to_command, then a
#             write_to_long_running_shell_command result and the final
#             answer) and nothing of the command or its output; the mock got
#             the snapshot without got-hello, then a result holding got-hello.
#             The block showing got-hello is checked on the screenshot
#             input-1-block-expanded.
# Screenshots and logs land in $WARP_OUT/<phase> (default /work/build/e2e-extras).
# Exit 0 only if every phase passed.
set -uo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
fixtures="$root/tools/mockllm/e2e"
base="${WARP_OUT:-/work/build/e2e-extras}"
all=(context rules mcp input)
[[ $# -gt 0 ]] || { echo "usage: e2e-extras.sh <phase>... | all" >&2; exit 2; }
[[ "$1" == all ]] && set -- "${all[@]}"

# drive_config <dir>: mock.toml with a fresh Drive database in <dir>; prints its path.
drive_config() {
    local dir="$1"
    mkdir -p "$dir"
    rm -f "$dir/drive.sqlite" "$dir/drive.sqlite-wal" "$dir/drive.sqlite-shm"
    { cat "$fixtures/mock.toml"; printf '\n[drive]\ndatabase = "%s"\n' "$dir/drive.sqlite"; } >"$dir/server.toml"
    echo "$dir/server.toml"
}

# rules_stored <db>: prints the live rule objects; true when exactly one holds
# the rule text and it is a JsonAIFact generic string object.
rules_stored() {
    local db="$1"
    echo "== stored rule objects (kind format parent trashed uniqueness_key data)"
    sqlite3 -separator ' | ' "$db" \
        "SELECT kind, format, coalesce(parent, '-'), coalesce(trashed_ts, '-'), coalesce(uniqueness_key, '-'), data FROM objects WHERE format = 'JsonAIFact'"
    [[ "$(sqlite3 "$db" "SELECT count(*) FROM objects WHERE kind = 'generic_string_object' AND format = 'JsonAIFact' AND trashed_ts IS NULL AND instr(data, 'RULE-TOKEN-7') > 0")" == 1 ]]
}

# mcp_home <out>: a fresh terminal home, outside the repository, whose global
# Warp MCP file starts the mock MCP server; prints its path. The terminal
# starts a command-line MCP server only with a PATH it stored from an earlier
# shell session (MCPExecutionPath): a first launch on an empty home fails with
# "PATH required to launch MCP server", so the home is seeded with one, as a
# returning user's would be.
mcp_home() {
    local out="$1" home=/tmp/warp-home-mcp
    rm -rf "$home"
    mkdir -p "$home/.warp-local" "$home/.config/warp-terminal-local" "$out"
    rm -f "$out/mockmcp.log"
    cat >"$home/.warp-local/.mcp.json" <<JSON
{"mcpServers": {"mockmcp": {"command": "/usr/bin/python3",
  "args": ["-I", "$root/tools/mockmcp/mockmcp.py"],
  "env": {"MOCKMCP_LOG": "$out/mockmcp.log"}}}}
JSON
    printf '{"prefs": {"MCPExecutionPath": "\\"/usr/local/bin:/usr/bin:/bin\\""}}\n' \
        >"$home/.config/warp-terminal-local/user_preferences.json"
    cp "$home/.warp-local/.mcp.json" "$out/mcp.json"
    echo "$home"
}

run() {
    local phase="$1"
    local config="$fixtures/mock.toml"
    local -a ui
    case "$phase" in
        context) ui=(WARP_UI_SCRIPT="$root/scripts/ui-attach-block.sh") ;;
        rules)
            ui=(WARP_UI_SCRIPT="$root/scripts/ui-rules.sh"
                WARP_LOCAL_SERVER_LOG="info,warp_local_server=trace")
            config="$(drive_config "$base/$phase")"
            ;;
        mcp)
            ui=(WARP_UI_SCRIPT="$root/scripts/ui-agent-prompt.sh"
                UI_AGENT_PROMPT="get the mcp token"
                UI_AGENT_APPROVALS="${UI_AGENT_APPROVALS:-Return}"
                WARP_HOME="$(mcp_home "$base/$phase")" WARP_KEEP_HOME=1)
            ;;
        input)
            ui=(WARP_UI_SCRIPT="$root/scripts/ui-extras-input.sh"
                UI_AGENT_PROMPT="answer the prompt of a command"
                UI_AGENT_APPROVALS="${UI_AGENT_APPROVALS:-Return Return}"
                UI_AGENT_FINAL_WAIT=3)
            ;;
        *) echo "e2e-extras: unknown phase $phase" >&2; return 2 ;;
    esac
    echo "=== phase $phase"
    env "${ui[@]}" WARP_OUT="$base/$phase" MOCKLLM_SCRIPT="$fixtures/$phase.script.json" \
        E2E_EXPECT="$fixtures/$phase.expect.json" \
        "$root/scripts/e2e-agent.sh" "$config" || return 1
    if [[ "$phase" == mcp ]]; then
        echo "== mockmcp.log"
        cat "$base/$phase/mockmcp.log" 2>/dev/null
        grep -q '^tools/call name=proof_token' "$base/$phase/mockmcp.log" 2>/dev/null \
            || { echo "e2e-extras: the MCP server was not called" >&2; return 1; }
    fi
    if [[ "$phase" == rules ]]; then
        rules_stored "$base/$phase/drive.sqlite" || { echo "e2e-extras: the rule is not stored as expected" >&2; return 1; }
    fi
}

failed=()
for phase in "$@"; do
    run "$phase" || failed+=("$phase")
done
if [[ ${#failed[@]} -gt 0 ]]; then
    echo "e2e-extras: FAILED: ${failed[*]}" >&2
    exit 1
fi
echo "e2e-extras: all passed: $*"
