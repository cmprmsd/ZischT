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
#             opens e2e-notebook, appends a line, then trashes e2e-workflow.
#             Second run: ui-drive-show.sh opens the notebook. Pass:
#             UpdateNotebook was answered with UpdateNotebookOutput and the
#             database holds the edit; TrashObject was answered with
#             TrashObjectOutput and the workflow is in the database's trash; the
#             panel of the second run lists three entries (the notebook still on
#             the row ui-drive-show.sh clicks, the workflow gone); each run
#             answered GrabNotebookEditAccess exactly once (the restored notebook).
#   trash     same home as create and same database (run it after create, not
#             after relaunch). First run: ui-drive-trash.sh trashes e2e-workflow
#             and restores it from the Trash view, then trashes e2e-notebook and
#             deletes it forever. Second run: ui-drive-show.sh. Pass: TrashObject,
#             UntrashObject and DeleteObject were answered with their ...Output
#             typenames and GrabNotebookEditAccess exactly once; the database
#             holds the workflow untrashed and a tombstone instead of the
#             notebook; no "Failed to" toast text in warp.log; the second run's
#             panel lists the workflow only.
# Each phase writes $WARP_OUT/<phase>/ (graphql.jsonl, server.log, warp.log,
# screenshots); a relaunch writes relaunch-edit/ and relaunch/, trash writes
# trash/ and trash-relaunch/. Look at the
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
[[ $# -gt 0 ]] || { echo "usage: e2e-drive.sh <phase>... (create restart relaunch trash)" >&2; exit 2; }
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

# capture_count <file> <op> <typename>: prints how many requests <op> were sent
# and how many of them were answered 200 with data.<field>.__typename == typename.
capture_count() {
    python3 - "$@" <<'PY'
import json, sys
path, op, typename = sys.argv[1:4]
sent = answered = 0
for line in open(path):
    entry = json.loads(line)
    if entry["op"] != op:
        continue
    sent += 1
    if entry["status"] != 200 or not entry["response"]:
        continue
    data = entry["response"].get("data") or {}
    if any(isinstance(v, dict) and v.get("__typename") == typename for v in data.values()):
        answered += 1
print(sent, answered)
PY
}
# answered_n <n> <file> <op> <typename>: <op> was sent n times, each answered with typename.
answered_n() {
    local n="$1" counts
    shift
    counts="$(capture_count "$@")"
    [[ "$counts" == "$n $n" ]] || { echo "    $2: sent, answered with $3: $counts"; return 1; }
}
answered_once() { answered_n 1 "$@"; }

# The objects of a kind whose title or data contains a text, with an extra condition.
db_count() { # db_count <kind> <text> [<sql condition>]
    sqlite3 "$db" "SELECT count(*) FROM objects WHERE kind = '$1' AND (instr(coalesce(title, ''), '$2') > 0 OR instr(data, '$2') > 0) AND (${3:-1})"
}
db_has() { [[ "$(db_count "$1" "$2")" -ge 1 ]]; } # db_has <kind> <text>
db_lacks() { [[ "$(db_count "$1" "$2")" -eq 0 ]]; }
db_trashed() { [[ "$(db_count "$1" "$2" "trashed_ts IS NOT NULL")" -ge 1 ]]; }
db_untrashed() { [[ "$(db_count "$1" "$2" "trashed_ts IS NULL")" -ge 1 && "$(db_count "$1" "$2" "trashed_ts IS NOT NULL")" -eq 0 ]]; }
db_tombstones() { [[ "$(sqlite3 "$db" "SELECT count(*) FROM tombstones WHERE kind = '$1'")" -ge 1 ]]; } # <kind>
no_failed_toasts() { ! grep -qE 'Failed to (trash|restore|delete|move|empty)' "$1/warp.log"; }
no_failed_create() { ! grep -q 'Failed to create' "$1/warp.log"; }
# A run that only looks at objects must not start creating one (a stray click
# on a "+"/"Add ..." button dispatches a CreatePersonal... action).
no_stray_creates() { ! grep -q 'CreatePersonal' "$1/warp.log"; }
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

# panel_lacks_rows <screenshot> <y>...: no entry on each row y.
panel_lacks_rows() {
    local png="$1" y
    shift
    for y in "$@"; do
        panel_has_rows "$png" "$y" >/dev/null && { echo "    an entry on row $y"; return 1; }
    done
    return 0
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
    check "warp.log has no create action" no_stray_creates "$out/restart"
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
    check "warp.log has no create action" no_stray_creates "$out/relaunch-edit"
    check "warp.log has no create action (second run)" no_stray_creates "$out/relaunch"
    check "TrashObject answered once with TrashObjectOutput" \
        answered_once "$out/relaunch-edit/graphql.jsonl" TrashObject TrashObjectOutput
    check "the workflow is in the database's trash" db_trashed workflow e2e-workflow
    check "warp.log has no 'Failed to' trash toast" no_failed_toasts "$out/relaunch-edit"
    check "GrabNotebookEditAccess answered once (first run)" \
        answered_once "$out/relaunch-edit/graphql.jsonl" GrabNotebookEditAccess UpdateNotebookEditAccessOutput
    check "GrabNotebookEditAccess answered once (second run)" \
        answered_once "$out/relaunch/graphql.jsonl" GrabNotebookEditAccess UpdateNotebookEditAccessOutput
    # ui-drive-show.sh clicks the notebook on row 208; the trashed workflow has left row 236.
    check "second run's panel: three entries, the workflow gone" \
        panel_has_rows "$out/relaunch/drive-show-panel.png" 152 180 208
    check "second run's panel: nothing on the workflow's old row" \
        panel_lacks_rows "$out/relaunch/drive-show-panel.png" 236
}

phase_trash() {
    echo "=== phase trash"
    [[ -f "$db" && -d "$home" ]] || { echo "  FAIL no database or home; run create first"; failures=$((failures + 1)); return 1; }
    run "$out/trash" "$root/scripts/ui-drive-trash.sh" WARP_HOME="$home" WARP_KEEP_HOME=1 || { failures=$((failures + 1)); return 1; }
    run "$out/trash-relaunch" "$root/scripts/ui-drive-show.sh" WARP_HOME="$home" WARP_KEEP_HOME=1 || { failures=$((failures + 1)); return 1; }
    [[ "${E2E_CHECK:-1}" == 0 ]] && { echo "  checks SKIPPED"; return 0; }
    local c="$out/trash/graphql.jsonl"
    check "TrashObject answered twice with TrashObjectOutput" answered_n 2 "$c" TrashObject TrashObjectOutput
    check "UntrashObject answered once with UntrashObjectOutput" answered_once "$c" UntrashObject UntrashObjectOutput
    check "DeleteObject answered once with DeleteObjectOutput" answered_once "$c" DeleteObject DeleteObjectOutput
    check "GrabNotebookEditAccess answered once" \
        answered_once "$c" GrabNotebookEditAccess UpdateNotebookEditAccessOutput
    check "database holds the workflow, not trashed" db_untrashed workflow e2e-workflow
    check "database no longer holds the notebook" db_lacks notebook e2e-notebook
    check "database has a notebook tombstone" db_tombstones notebook
    check "warp.log has no 'Failed to' trash toast" no_failed_toasts "$out/trash"
    check "warp.log has no decode errors" no_decode_errors "$out/trash"
    check "warp.log has no decode errors (second run)" no_decode_errors "$out/trash-relaunch"
    check "warp.log has no create action" no_stray_creates "$out/trash"
    check "warp.log has no create action (second run)" no_stray_creates "$out/trash-relaunch"
    check "second run's panel: the workflow on the third row" \
        panel_has_rows "$out/trash-relaunch/drive-show-panel.png" 152 180 208
    check "second run's panel: nothing on the fourth row" \
        panel_lacks_rows "$out/trash-relaunch/drive-show-panel.png" 236
}

for phase in "$@"; do
    case "$phase" in
        create) phase_create ;;
        restart) phase_restart ;;
        relaunch) phase_relaunch ;;
        trash) phase_trash ;;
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
