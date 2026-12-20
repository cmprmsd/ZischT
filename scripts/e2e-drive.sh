#!/usr/bin/env bash
# End-to-end checks of the Drive store: the real terminal against the companion
# server, with the server's GraphQL capture switched on.
# Run inside the container. Usage: e2e-drive.sh <phase>...
#   create    fresh terminal home ($WARP_OUT/home) and a fresh database
#             ($WARP_OUT/drive.sqlite); ui-drive-create.sh creates the workflow
#             e2e-workflow and the notebook e2e-notebook. Pass: the capture has
#             CreateWorkflow and CreateNotebook answered with their ...Output
#             typenames, the database holds both, warp.log has no "Failed to create".
#   restart   same database, a new empty terminal home; ui-drive-show.sh opens
#             the panel. Pass: the first poll's answer contained both objects
#             and the panel shows four entries (MCP Servers, Rules and two more).
#   relaunch  same home as create and same database. First run: ui-drive-edit.sh
#             opens e2e-notebook, appends a line, then trashes e2e-workflow (not
#             answered until Task 4; the request is recorded). Second run:
#             ui-drive-show.sh opens the notebook. Pass: UpdateNotebook was
#             answered with UpdateNotebookOutput and the database holds the edit.
# Each phase writes $WARP_OUT/<phase>/ (graphql.jsonl, server.log, warp.log,
# screenshots); a relaunch writes relaunch-edit/ and relaunch/. Look at the
# screenshots: the checks above cannot see an error mark in the panel.
#   WARP_OUT          output directory (default /work/build/e2e-drive)
#   WARP_SERVER_BIN   server binary (default the release build)
#   E2E_UI_WAIT       seconds the terminal runs before the UI steps (default 15)
#   E2E_CHECK=0       skip the checks (for experiments); prints SKIPPED
# Exit 0 only if every phase passed.
set -uo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
out="${WARP_OUT:-/work/build/e2e-drive}"
server_bin="${WARP_SERVER_BIN:-/target/server/release/warp-local-server}"
server_addr="127.0.0.1:8787"
db="$out/drive.sqlite"
home="$out/home"
wait_s="${E2E_UI_WAIT:-15}"
[[ $# -gt 0 ]] || { echo "usage: e2e-drive.sh <phase>... (create restart relaunch)" >&2; exit 2; }
mkdir -p "$out"

config="$out/server.toml"
cat >"$config" <<EOF
# Written by e2e-drive.sh. The provider is never contacted in these runs.
listen = "$server_addr"
default_model = "mock/alpha"

[[providers]]
name = "mock"
kind = "openai"
base_url = "http://127.0.0.1:8899/v1"

[[providers.models]]
id = "alpha"
display_name = "Mock Alpha"

[drive]
database = "$db"
EOF

server_pid=""
stop_server() {
    [[ -n "$server_pid" ]] || return 0
    kill "$server_pid" 2>/dev/null
    for _ in $(seq 30); do
        kill -0 "$server_pid" 2>/dev/null || break
        sleep 0.1
    done
    kill -KILL "$server_pid" 2>/dev/null
    wait "$server_pid" 2>/dev/null
    server_pid=""
}
trap stop_server EXIT

# run <dir> <ui-script> [VAR=value...]: one server and one terminal run; the
# capture, the server log and the terminal's logs and screenshots land in <dir>.
run() {
    local dir="$1" ui="$2"
    shift 2
    rm -rf "$dir"
    mkdir -p "$dir"
    WARP_LOCAL_SERVER_CAPTURE_DIR="$dir" NO_COLOR=1 \
        WARP_LOCAL_SERVER_LOG="info,warp_local_server::http=debug" \
        "$server_bin" --config "$config" >"$dir/server.log" 2>&1 &
    server_pid=$!
    local up=1
    for _ in $(seq 100); do
        curl -fsS -o /dev/null "http://$server_addr/healthz" 2>/dev/null && { up=0; break; }
        kill -0 "$server_pid" 2>/dev/null || break
        sleep 0.1
    done
    if [[ $up -ne 0 ]]; then
        echo "e2e-drive: the server did not become healthy" >&2
        cat "$dir/server.log" >&2
        stop_server
        return 2
    fi
    env WARP_OUT="$dir" WARP_UI_SCRIPT="$ui" "$@" \
        "$root/scripts/run-headless.sh" "$wait_s" "WARP_SERVER_ROOT_URL=http://$server_addr"
    local alive=$?
    stop_server
    [[ $alive -eq 0 ]] || echo "e2e-drive: note: the terminal had exited before the end of the run" >&2
    echo "== $dir: operations (op status)"
    python3 - "$dir/graphql.jsonl" <<'PY'
import json, sys
try:
    lines = [json.loads(l) for l in open(sys.argv[1])]
except FileNotFoundError:
    lines = []
for l in lines:
    print(f"  {l['op']} {l['status']}")
PY
    grep -E 'unhandled|drive_|upgrade_attempt' "$dir/server.log" | sed 's/^/  server: /'
    return 0
}

# check <description> <command...>: runs the command, prints PASS/FAIL.
failures=0
check() {
    local what="$1"
    shift
    if "$@"; then
        echo "  PASS $what"
    else
        echo "  FAIL $what"
        failures=$((failures + 1))
    fi
}

# capture_has <file> <op> <typename-of-data-field>: some request <op> was
# answered 200 with data.<field>.__typename == typename.
capture_has() {
    python3 - "$@" <<'PY'
import json, sys
path, op, typename = sys.argv[1:4]
for line in open(path):
    entry = json.loads(line)
    if entry["op"] != op or entry["status"] != 200 or not entry["response"]:
        continue
    data = entry["response"].get("data") or {}
    if any(isinstance(v, dict) and v.get("__typename") == typename for v in data.values()):
        sys.exit(0)
sys.exit(1)
PY
}

# first_poll_lists <file> <title-or-text>...: the first answered
# GetUpdatedCloudObjects returned an object whose title or data contains each.
first_poll_lists() {
    python3 - "$@" <<'PY'
import json, sys
path, wanted = sys.argv[1], sys.argv[2:]
for line in open(path):
    entry = json.loads(line)
    if entry["op"] != "GetUpdatedCloudObjects" or entry["status"] != 200:
        continue
    out = entry["response"]["data"]["updatedCloudObjects"]
    texts = []
    for kind in ("notebooks", "workflows", "folders", "genericStringObjects"):
        for obj in out.get(kind) or []:
            texts.append(json.dumps(obj))
    missing = [w for w in wanted if not any(w in t for t in texts)]
    if missing:
        print("    first poll answer lacks:", missing)
        sys.exit(1)
    sys.exit(0)
print("    no answered poll in the capture")
sys.exit(1)
PY
}

db_has() { # db_has <kind> <text>: an object of that kind whose title or data contains text
    [[ "$(sqlite3 "$db" "SELECT count(*) FROM objects WHERE kind = '$1' AND (instr(coalesce(title, ''), '$2') > 0 OR instr(data, '$2') > 0)")" -ge 1 ]]
}
no_failed_create() { ! grep -q 'Failed to create' "$1/warp.log"; }
# The terminal's words for an answer it could not decode (crates/graphql/src/client.rs, serde).
no_decode_errors() { ! grep -qiE 'failed to deserialize|error decoding|invalid type: |missing field' "$1/warp.log"; }

# panel_has_rows <screenshot> <y>...: the Drive panel has an entry (bright
# text) on each row y. A stand-in for reading the names, which the screenshot
# review does.
panel_has_rows() {
    local png="$1" y max
    shift
    for y in "$@"; do
        max="$(magick "$png" -crop "120x16+80+$((y - 8))" -colorspace Gray -format '%[fx:maxima]' info: 2>/dev/null)"
        awk -v m="${max:-0}" 'BEGIN { exit !(m > 0.5) }' || { echo "    no entry on row $y"; return 1; }
    done
}

phase_create() {
    echo "=== phase create"
    rm -f "$db" "$db-wal" "$db-shm"
    run "$out/create" "$root/scripts/ui-drive-create.sh" WARP_HOME="$home" WARP_KEEP_HOME=0 || { failures=$((failures + 1)); return 1; }
    [[ "${E2E_CHECK:-1}" == 0 ]] && { echo "  checks SKIPPED"; return 0; }
    local c="$out/create/graphql.jsonl"
    check "CreateWorkflow answered with CreateWorkflowOutput" capture_has "$c" CreateWorkflow CreateWorkflowOutput
    check "CreateNotebook answered with CreateNotebookOutput" capture_has "$c" CreateNotebook CreateNotebookOutput
    check "database holds the workflow" db_has workflow e2e-workflow
    check "database holds the notebook" db_has notebook e2e-notebook
    check "warp.log has no 'Failed to create'" no_failed_create "$out/create"
    check "warp.log has no decode errors" no_decode_errors "$out/create"
}

phase_restart() {
    echo "=== phase restart"
    [[ -f "$db" ]] || { echo "  FAIL no database; run create first"; failures=$((failures + 1)); return 1; }
    run "$out/restart" "$root/scripts/ui-drive-show.sh" WARP_HOME=/tmp/warp-home-restart WARP_KEEP_HOME=0 || { failures=$((failures + 1)); return 1; }
    [[ "${E2E_CHECK:-1}" == 0 ]] && { echo "  checks SKIPPED"; return 0; }
    check "first poll returned e2e-workflow and e2e-notebook" \
        first_poll_lists "$out/restart/graphql.jsonl" e2e-workflow e2e-notebook
    check "panel shows two entries below MCP Servers and Rules" \
        panel_has_rows "$out/restart/drive-show-panel.png" 152 180 208 236
    check "warp.log has no decode errors" no_decode_errors "$out/restart"
}

phase_relaunch() {
    echo "=== phase relaunch"
    [[ -f "$db" && -d "$home" ]] || { echo "  FAIL no database or home; run create first"; failures=$((failures + 1)); return 1; }
    run "$out/relaunch-edit" "$root/scripts/ui-drive-edit.sh" WARP_HOME="$home" WARP_KEEP_HOME=1 || { failures=$((failures + 1)); return 1; }
    run "$out/relaunch" "$root/scripts/ui-drive-show.sh" WARP_HOME="$home" WARP_KEEP_HOME=1 UI_DRIVE_OPEN=notebook || { failures=$((failures + 1)); return 1; }
    [[ "${E2E_CHECK:-1}" == 0 ]] && { echo "  checks SKIPPED"; return 0; }
    check "UpdateNotebook answered with UpdateNotebookOutput" \
        capture_has "$out/relaunch-edit/graphql.jsonl" UpdateNotebook UpdateNotebookOutput
    check "database holds the edit" db_has notebook "e2e edit line"
    check "warp.log has no decode errors" no_decode_errors "$out/relaunch-edit"
    check "warp.log has no decode errors (second run)" no_decode_errors "$out/relaunch"
    echo "  trash request (unanswered until Task 4):"
    grep -E '"op": ?"TrashObject"' "$out/relaunch-edit/graphql.jsonl" | cut -c1-300 | sed 's/^/    /' \
        || echo "    none sent"
}

for phase in "$@"; do
    case "$phase" in
        create) phase_create ;;
        restart) phase_restart ;;
        relaunch) phase_relaunch ;;
        *) echo "e2e-drive: unknown phase $phase" >&2; exit 2 ;;
    esac
done
if [[ $failures -gt 0 ]]; then
    echo "e2e-drive: FAILED ($failures checks)" >&2
    exit 1
fi
if [[ "${E2E_CHECK:-1}" == 0 ]]; then
    echo "e2e-drive: checks skipped (E2E_CHECK=0): $*"
    exit 0
fi
echo "e2e-drive: all passed: $*"
