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
# Screenshots and logs land in $WARP_OUT/<phase> (default /work/build/e2e-extras).
# Exit 0 only if every phase passed.
set -uo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
fixtures="$root/tools/mockllm/e2e"
base="${WARP_OUT:-/work/build/e2e-extras}"
all=(context rules)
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
        *) echo "e2e-extras: unknown phase $phase" >&2; return 2 ;;
    esac
    echo "=== phase $phase"
    env "${ui[@]}" WARP_OUT="$base/$phase" MOCKLLM_SCRIPT="$fixtures/$phase.script.json" \
        E2E_EXPECT="$fixtures/$phase.expect.json" \
        "$root/scripts/e2e-agent.sh" "$config" || return 1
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
