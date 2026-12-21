#!/usr/bin/env bash
# End-to-end checks of the Drive store: the real terminal against the companion
# server, with the server's GraphQL capture switched on.
# Run inside the container. Usage: e2e-drive.sh <phase>...
#   create    fresh terminal home ($ZISCHT_OUT/home) and a fresh database
#             ($ZISCHT_OUT/drive.sqlite); ui-drive-create.sh creates the workflow
#             e2e-workflow and the notebook e2e-notebook. Pass: the capture has
#             CreateWorkflow and CreateNotebook answered with their ...Output
#             typenames, the database holds both, terminal.log has no "Failed to create".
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
#             notebook; no "Failed to" toast text in terminal.log; the second run's
#             panel lists the workflow only.
#   live      fresh database; one server, two terminals on displays :98 and :97
#             with fresh homes ($ZISCHT_OUT/home-a, home-b), driven by
#             ui-drive-live.sh: A creates the notebook e2e-live, then trashes it
#             while its pane still edits it; B watches its panel. Pass: B logs
#             `Received ObjectContentChanged message` (the terminal's name for a
#             pushed ObjectContentUpdated) within 10 s of the create and lists the
#             notebook (A's later saves are held back while A edits it), then
#             `Received ObjectMetadataChanged message` within 10 s of the trash,
#             and the content A released, and no longer lists it; A lists it once (no second
#             copy) and not after the trash; neither terminal gave up on the
#             websocket.
#   reconnect after live (same database and homes): both terminals start, stay
#             connected for 95 s (the server pings every 25 s), then the server
#             is stopped and started again. Pass: no connection ended before the
#             stop (none for missed pongs), each terminal logs `Websocket
#             reconnected after` within 60 s of the stop and never the final
#             `CloudObjects::Listener websocket connection failed` report (the
#             per-attempt retry line is counted and printed, not failed), and a
#             create made after the restart reaches both.
#   conflict  fresh database and home; drivecheck.py creates e2e-conflict, the
#             terminal opens it (taking edit access) and types into it while
#             drivecheck.py update-notebook saves the same notebook. Pass:
#             drivecheck's update was accepted and the database holds its text;
#             the terminal's stale save was answered NotebookUpdateRejected; the
#             pane shows the conflict banner.
# Each phase writes $ZISCHT_OUT/<phase>/ (graphql.jsonl, server.log, terminal.log,
# screenshots); a relaunch writes relaunch-edit/ and relaunch/, trash writes
# trash/ and trash-relaunch/, live and reconnect a/ and b/ below theirs. Look at the
# screenshots: the checks above cannot see an error mark in the panel.
#   ZISCHT_OUT          output directory (default /work/build/e2e-drive)
#   ZISCHT_SERVER_BIN   server binary (default the release build)
#   E2E_UI_WAIT       seconds the terminal runs before the UI steps (default 15)
#   E2E_CHECK=0       skip the checks (for experiments); prints SKIPPED
# Exit 0 only if every phase passed.
set -uo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
out="${ZISCHT_OUT:-/work/build/e2e-drive}"
server_bin="${ZISCHT_SERVER_BIN:-/target/server/release/zischt-server}"
server_addr="127.0.0.1:8787"
db="$out/drive.sqlite"
home="$out/home"
wait_s="${E2E_UI_WAIT:-15}"
[[ $# -gt 0 ]] || { echo "usage: e2e-drive.sh <phase>... (create restart relaunch trash live conflict reconnect)" >&2; exit 2; }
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
# Background terminal runs (live, reconnect): their pids, so that an early exit
# stops them and everything they started (Xvfb, the terminal), and nothing else.
bg_pids=()
# kill_tree <pid>: the process and its descendants, children first.
kill_tree() {
    local child
    for child in $(pgrep -P "$1" 2>/dev/null); do
        kill_tree "$child"
    done
    kill "$1" 2>/dev/null
}
on_exit() {
    local pid
    for pid in "${bg_pids[@]}"; do
        kill -0 "$pid" 2>/dev/null && kill_tree "$pid"
    done
    stop_server
}
trap on_exit EXIT

# start_server <dir> [<log>]: the server with its capture in <dir> and its log
# in <log> (default <dir>/server.log); waits until it is healthy.
start_server() {
    local dir="$1" log="${2:-$1/server.log}"
    ZISCHT_SERVER_CAPTURE_DIR="$dir" NO_COLOR=1 \
        ZISCHT_SERVER_LOG="info,zischt_server::http=debug,zischt_server::drive=debug" \
        "$server_bin" --config "$config" >"$log" 2>&1 &
    server_pid=$!
    for _ in $(seq 100); do
        curl -fsS -o /dev/null "http://$server_addr/healthz" 2>/dev/null && return 0
        kill -0 "$server_pid" 2>/dev/null || break
        sleep 0.1
    done
    echo "e2e-drive: the server did not become healthy" >&2
    cat "$log" >&2
    stop_server
    return 2
}

# terminal <dir> <ui-script> [VAR=value...]: one terminal run against the server.
terminal() {
    local dir="$1" ui="$2"
    shift 2
    mkdir -p "$dir"
    env ZISCHT_OUT="$dir" ZISCHT_UI_SCRIPT="$ui" "$@" \
        "$root/scripts/run-headless.sh" "$wait_s" "WARP_SERVER_ROOT_URL=http://$server_addr"
    local alive=$?
    [[ $alive -eq 0 ]] || echo "e2e-drive: note: the terminal in $dir had exited before the end of the run" >&2
    return 0
}

# report <dir>: the captured operations and the server's log lines of interest.
report() {
    local dir="$1"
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
    grep -hE 'unhandled|drive_|upgrade_attempt|shutting down|listening' "$dir"/server*.log | sed 's/^/  server: /'
}

# run <dir> <ui-script> [VAR=value...]: one server and one terminal run; the
# capture, the server log and the terminal's logs and screenshots land in <dir>.
run() {
    local dir="$1" ui="$2"
    shift 2
    rm -rf "$dir"
    mkdir -p "$dir"
    start_server "$dir" || return 2
    terminal "$dir" "$ui" "$@"
    stop_server
    report "$dir"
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
no_failed_toasts() { ! grep -qE 'Failed to (trash|restore|delete|move|empty)' "$1/terminal.log"; }
no_failed_create() { ! grep -q 'Failed to create' "$1/terminal.log"; }
# A run that only looks at objects must not start creating one (a stray click
# on a "+"/"Add ..." button dispatches a CreatePersonal... action).
no_stray_creates() { ! grep -q 'CreatePersonal' "$1/terminal.log"; }
# The terminal's words for an answer it could not decode (crates/graphql/src/client.rs, serde).
no_decode_errors() { ! grep -qiE 'failed to deserialize|error decoding|invalid type: |missing field' "$1/terminal.log"; }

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

# panel_has_entry <screenshot> <y>: an entry on row y, its icon included (x 50
# on), for a name that may be one or two characters long: a notebook other terminals
# saw created keeps the title it had at the create until its creator releases
# it (what was typed of "e2e-live" at the pane's first save: "e", "e2" and "e2e"
# seen). 0.81 with the "e" entry, 0.02 for an empty
# row and for the TRASH heading just below.
panel_has_entry() {
    local max
    max="$(magick "$1" -crop "150x10+50+$(($2 - 5))" -colorspace Gray -format '%[fx:maxima]' info: 2>/dev/null)"
    awk -v m="${max:-0}" 'BEGIN { exit !(m > 0.5) }' || { echo "    no entry on row $2 (max ${max:-?})"; return 1; }
}

panel_lacks_entry() { ! panel_has_entry "$@" >/dev/null || { echo "    an entry on row $2"; return 1; }; }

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
    run "$out/create" "$root/scripts/ui-drive-create.sh" ZISCHT_HOME="$home" ZISCHT_KEEP_HOME=0 || { failures=$((failures + 1)); return 1; }
    [[ "${E2E_CHECK:-1}" == 0 ]] && { echo "  checks SKIPPED"; return 0; }
    local c="$out/create/graphql.jsonl"
    check "CreateWorkflow answered with CreateWorkflowOutput" capture_has "$c" CreateWorkflow CreateWorkflowOutput
    check "CreateNotebook answered with CreateNotebookOutput" capture_has "$c" CreateNotebook CreateNotebookOutput
    check "database holds the workflow" db_has workflow e2e-workflow
    check "database holds the notebook" db_has notebook e2e-notebook
    check "terminal.log has no 'Failed to create'" no_failed_create "$out/create"
    check "terminal.log has no decode errors" no_decode_errors "$out/create"
}

phase_restart() {
    echo "=== phase restart"
    [[ -f "$db" ]] || { echo "  FAIL no database; run create first"; failures=$((failures + 1)); return 1; }
    run "$out/restart" "$root/scripts/ui-drive-show.sh" ZISCHT_HOME=/tmp/zischt-home-restart ZISCHT_KEEP_HOME=0 || { failures=$((failures + 1)); return 1; }
    [[ "${E2E_CHECK:-1}" == 0 ]] && { echo "  checks SKIPPED"; return 0; }
    check "first poll returned e2e-workflow and e2e-notebook" \
        first_poll_lists "$out/restart/graphql.jsonl" e2e-workflow e2e-notebook
    check "panel shows two entries below MCP Servers and Rules" \
        panel_has_rows "$out/restart/drive-show-panel.png" 152 180 208 236
    check "terminal.log has no decode errors" no_decode_errors "$out/restart"
    check "terminal.log has no create action" no_stray_creates "$out/restart"
}

phase_relaunch() {
    echo "=== phase relaunch"
    [[ -f "$db" && -d "$home" ]] || { echo "  FAIL no database or home; run create first"; failures=$((failures + 1)); return 1; }
    run "$out/relaunch-edit" "$root/scripts/ui-drive-edit.sh" ZISCHT_HOME="$home" ZISCHT_KEEP_HOME=1 || { failures=$((failures + 1)); return 1; }
    run "$out/relaunch" "$root/scripts/ui-drive-show.sh" ZISCHT_HOME="$home" ZISCHT_KEEP_HOME=1 UI_DRIVE_OPEN=notebook || { failures=$((failures + 1)); return 1; }
    [[ "${E2E_CHECK:-1}" == 0 ]] && { echo "  checks SKIPPED"; return 0; }
    check "UpdateNotebook answered with UpdateNotebookOutput" \
        capture_has "$out/relaunch-edit/graphql.jsonl" UpdateNotebook UpdateNotebookOutput
    check "database holds the edit" db_has notebook "e2e edit line"
    check "terminal.log has no decode errors" no_decode_errors "$out/relaunch-edit"
    check "terminal.log has no decode errors (second run)" no_decode_errors "$out/relaunch"
    check "terminal.log has no create action" no_stray_creates "$out/relaunch-edit"
    check "terminal.log has no create action (second run)" no_stray_creates "$out/relaunch"
    check "TrashObject answered once with TrashObjectOutput" \
        answered_once "$out/relaunch-edit/graphql.jsonl" TrashObject TrashObjectOutput
    check "the workflow is in the database's trash" db_trashed workflow e2e-workflow
    check "terminal.log has no 'Failed to' trash toast" no_failed_toasts "$out/relaunch-edit"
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
    run "$out/trash" "$root/scripts/ui-drive-trash.sh" ZISCHT_HOME="$home" ZISCHT_KEEP_HOME=1 || { failures=$((failures + 1)); return 1; }
    run "$out/trash-relaunch" "$root/scripts/ui-drive-show.sh" ZISCHT_HOME="$home" ZISCHT_KEEP_HOME=1 || { failures=$((failures + 1)); return 1; }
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
    check "terminal.log has no 'Failed to' trash toast" no_failed_toasts "$out/trash"
    check "terminal.log has no decode errors" no_decode_errors "$out/trash"
    check "terminal.log has no decode errors (second run)" no_decode_errors "$out/trash-relaunch"
    check "terminal.log has no create action" no_stray_creates "$out/trash"
    check "terminal.log has no create action (second run)" no_stray_creates "$out/trash-relaunch"
    check "second run's panel: the workflow on the third row" \
        panel_has_rows "$out/trash-relaunch/drive-show-panel.png" 152 180 208
    check "second run's panel: nothing on the fourth row" \
        panel_lacks_rows "$out/trash-relaunch/drive-show-panel.png" 236
}

# The UTC second of a marker file or log line, as seconds since the epoch.
epoch() { date -u -d "$1" +%s; }
mark_time() { epoch "$(cat "$1")"; }
# logged_within <log> <pattern> <from-epoch> <seconds>: a line of <log>
# matching <pattern> is stamped within <seconds> after <from-epoch> (terminal.log
# lines start with a UTC time to the second; the server's with microseconds).
logged_within() {
    local log="$1" pattern="$2" from="$3" span="$4" ts t
    while read -r ts; do
        t="$(epoch "$ts")" || continue
        if (( t >= from && t <= from + span )); then
            echo "    $(basename "$(dirname "$log")"): '$pattern' at $ts"
            return 0
        fi
    done < <(grep -E "$pattern" "$log" | awk '{print $1}')
    echo "    $log: no '$pattern' within ${span}s after $(date -u -d "@$from" +%T)"
    return 1
}
# not_logged_before <log> <pattern> <epoch>: no line matching <pattern> before <epoch>.
not_logged_before() {
    local log="$1" pattern="$2" until="$3" ts
    while read -r ts; do
        (( $(epoch "$ts") < until )) && { echo "    $log: '$pattern' at $ts"; return 1; }
    done < <(grep -E "$pattern" "$log" | awk '{print $1}')
    return 0
}
# only_shutdown_closes <server-log>: every connection the log saw end was ended by the shutdown.
only_shutdown_closes() {
    local other
    other="$(grep 'drive_ws closed' "$1" | grep -v 'reason=server shutting down')"
    [[ -z "$other" ]] || { echo "$other" | sed 's/^/    /'; return 1; }
}
not_logged() { ! grep -qE "$2" "$1" || { grep -E "$2" "$1" | sed 's/^/    /'; return 1; }; }
# The terminal's final report when it gives up on the websocket (listener.rs:
# report_error "CloudObjects::Listener websocket connection failed"); the retry
# line "CloudObjects::Listener: websocket connection failed to connect ...;
# trying again" is a per-attempt warning and is counted separately.
gave_up='CloudObjects::Listener websocket connection failed'
retried='CloudObjects::Listener: websocket connection failed to connect'

# Two terminals on their own displays (98, 97) and homes, one server.
phase_live() {
    echo "=== phase live"
    local dir="$out/live" sync="$out/live/sync"
    rm -f "$db" "$db-wal" "$db-shm"
    rm -rf "$dir"
    mkdir -p "$sync"
    start_server "$dir" || { failures=$((failures + 1)); return 1; }
    terminal "$dir/a" "$root/scripts/ui-drive-live.sh" ZISCHT_HOME="$out/home-a" ZISCHT_KEEP_HOME=0 ZISCHT_DISPLAY=98 \
        UI_LIVE_ROLE=creator UI_LIVE_NAME=a UI_LIVE_SYNC="$sync" &
    local a=$!
    bg_pids+=("$a")
    terminal "$dir/b" "$root/scripts/ui-drive-live.sh" ZISCHT_HOME="$out/home-b" ZISCHT_KEEP_HOME=0 ZISCHT_DISPLAY=97 \
        UI_LIVE_ROLE=watcher UI_LIVE_NAME=b UI_LIVE_SYNC="$sync" &
    local b=$!
    bg_pids+=("$b")
    wait "$a" "$b"
    stop_server
    report "$dir"
    [[ "${E2E_CHECK:-1}" == 0 ]] && { echo "  checks SKIPPED"; return 0; }
    [[ -f "$sync/created" && -f "$sync/trashed" ]] || { echo "  FAIL the UI steps did not finish"; failures=$((failures + 1)); return 1; }
    local c="$dir/graphql.jsonl" created trashed
    created="$(mark_time "$sync/created")"
    trashed="$(mark_time "$sync/trashed")"
    check "CreateNotebook answered once with CreateNotebookOutput" answered_once "$c" CreateNotebook CreateNotebookOutput
    check "TrashObject answered once with TrashObjectOutput" answered_once "$c" TrashObject TrashObjectOutput
    check "database holds e2e-live in the trash" db_trashed notebook e2e-live
    check "B logged ObjectContentChanged (wire ObjectContentUpdated) within 10 s of the create" \
        logged_within "$dir/b/terminal.log" 'Received ObjectContentChanged message' "$created" 10
    check "B's panel lists MCP Servers and Rules" panel_has_rows "$dir/b/live-b-1-created.png" 152 180
    check "B's panel lists the notebook (third row, any title)" panel_has_entry "$dir/b/live-b-1-created.png" 208
    check "B logged ObjectMetadataChanged (wire ObjectMetadataUpdated) within 10 s of the trash" \
        logged_within "$dir/b/terminal.log" 'Received ObjectMetadataChanged message' "$trashed" 10
    check "B's panel no longer lists it" panel_lacks_entry "$dir/b/live-b-2-trashed.png" 208
    # A's saves while it edits are not pushed (it holds the notebook from the
    # create on); its give-up with the trash releases it and pushes the content.
    check "B received the content A released with the trash" \
        logged_within "$dir/b/terminal.log" 'Received ObjectContentChanged message' "$trashed" 10
    check "A's panel lists the notebook once (third row, nothing on the fourth)" \
        panel_has_rows "$dir/a/live-a-1-created.png" 152 180 208
    check "A's panel has no second copy" panel_lacks_rows "$dir/a/live-a-1-created.png" 236
    check "A's panel no longer lists it after the trash" panel_lacks_rows "$dir/a/live-a-3-trashed.png" 208
    check "A received its own pushes too" logged_within "$dir/a/terminal.log" 'Received ObjectMetadataChanged message' "$trashed" 10
    for t in a b; do
        check "$t: terminal.log has no decode errors" no_decode_errors "$dir/$t"
        check "$t: terminal.log has no 'Failed to' toast" no_failed_toasts "$dir/$t"
        check "$t: the terminal did not give up on the websocket" not_logged "$dir/$t/terminal.log" "$gave_up"
    done
}

# One terminal edits a notebook while drivecheck.py saves it too.
phase_conflict() {
    echo "=== phase conflict"
    local dir="$out/conflict" sync="$out/conflict/sync" uid
    local drivecheck="python3 $root/tools/drivecheck/drivecheck.py --server http://$server_addr"
    rm -f "$db" "$db-wal" "$db-shm"
    rm -rf "$dir"
    mkdir -p "$sync"
    start_server "$dir" || { failures=$((failures + 1)); return 1; }
    uid="$($drivecheck create-notebook e2e-conflict "conflict base text" | awk '/^created/ {print $3}')"
    echo "  e2e-conflict: $uid"
    terminal "$dir" "$root/scripts/ui-drive-live.sh" ZISCHT_HOME="$out/home-conflict" ZISCHT_KEEP_HOME=0 \
        UI_LIVE_ROLE=editor UI_LIVE_NAME=a UI_LIVE_SYNC="$sync" \
        UI_LIVE_SECOND_WRITER="$drivecheck update-notebook $uid 'drivecheck text'"
    stop_server
    report "$dir"
    echo "  drivecheck: $(cat "$sync/second-writer.out" 2>/dev/null)"
    for m in typing second-writer typed; do echo "  marker $m: $(cat "$sync/$m" 2>/dev/null)"; done
    [[ "${E2E_CHECK:-1}" == 0 ]] && { echo "  checks SKIPPED"; return 0; }
    check "drivecheck's update was accepted" grep -qx 0 "$sync/second-writer.status"
    check "the server holds the drivecheck text" db_has notebook "drivecheck text"
    check "the terminal's stale save was rejected (NotebookUpdateRejected)" conflict_rejected "$dir/graphql.jsonl"
    check "the pane shows the conflict banner (its Refresh button)" conflict_banner "$dir/live-a-2-after.png"
    check "terminal.log has no decode errors" no_decode_errors "$dir"
}

# conflict_banner <screenshot>: the notebook pane's conflict banner, recognised
# by its grey "Refresh" button at the top right of the pane (mean grey 0.41
# with the banner, 0.02 without, measured on both outcomes).
conflict_banner() {
    local mean
    mean="$(magick "$1" -crop 60x16+667+128 -colorspace Gray -format '%[fx:mean]' info: 2>/dev/null)"
    awk -v m="${mean:-0}" 'BEGIN { exit !(m > 0.2) }' || { echo "    no banner (mean grey ${mean:-?})"; return 1; }
}

# conflict_rejected <capture>: an UpdateNotebook from the terminal (not
# drivecheck) was answered with NotebookUpdateRejected; prints every UpdateNotebook.
conflict_rejected() {
    python3 - "$1" <<'PY'
import json, sys
rejected = 0
for line in open(sys.argv[1]):
    e = json.loads(line)
    if e["op"] != "UpdateNotebook" or not e["response"]:
        continue
    who = e["variables"]["requestContext"]["clientContext"].get("version")
    kind = e["response"]["data"]["updateNotebook"]["update"]["__typename"]
    sent = e["variables"]["input"].get("revisionTs")
    print(f"    UpdateNotebook from {'drivecheck' if who == 'drivecheck' else 'terminal'}: revisionTs {sent} -> {kind}")
    if who != "drivecheck" and kind == "NotebookUpdateRejected":
        rejected += 1
sys.exit(0 if rejected else 1)
PY
}

# Both live-phase terminals stay connected for over 80 s (the server pings every
# 25 s and drops a peer after two missed pongs), then the server is stopped
# and started again.
phase_reconnect() {
    echo "=== phase reconnect"
    local dir="$out/reconnect" sync="$out/reconnect/sync" t keep
    [[ -f "$db" ]] || { echo "  FAIL no database; run live first"; failures=$((failures + 1)); return 1; }
    rm -rf "$dir"
    mkdir -p "$sync"
    start_server "$dir" "$dir/server-1.log" || { failures=$((failures + 1)); return 1; }
    local pids=()
    for t in a b; do
        keep=0
        [[ -d "$out/home-$t" ]] && keep=1
        terminal "$dir/$t" "$root/scripts/ui-drive-live.sh" ZISCHT_HOME="$out/home-$t" ZISCHT_KEEP_HOME=$keep \
            ZISCHT_DISPLAY=$([[ $t == a ]] && echo 98 || echo 97) \
            UI_LIVE_ROLE=holder UI_LIVE_NAME=$t UI_LIVE_SYNC="$sync" &
        pids+=($!)
        bg_pids+=($!)
    done
    # Both subscribed (the server logs each acknowledged connection at debug).
    local connected="" stopped="" restarted=""
    for _ in $(seq 120); do
        [[ "$(grep -c 'drive_ws acknowledged' "$dir/server-1.log")" -ge 2 ]] && { connected="$(date -u +%s)"; break; }
        sleep 1
    done
    [[ -n "$connected" ]] || echo "  note: not both terminals connected within 120 s" >&2
    sleep 95
    stopped="$(date -u +%s)"
    echo "  stopping the server at $(date -u -d "@$stopped" +%T), $((stopped - ${connected:-$stopped})) s after both connected"
    stop_server
    start_server "$dir" "$dir/server-2.log" || { failures=$((failures + 1)); touch "$sync/done"; wait "${pids[@]}"; return 1; }
    for _ in $(seq 70); do
        [[ "$(grep -c 'drive_ws acknowledged' "$dir/server-2.log")" -ge 2 ]] && { restarted="$(date -u +%s)"; break; }
        sleep 1
    done
    echo "  both reconnected: ${restarted:+$((restarted - stopped)) s after the stop}"
    # A create after the restart must reach both terminals.
    python3 "$root/tools/drivecheck/drivecheck.py" --server "http://$server_addr" create-notebook e2e-after-restart "pushed after the restart"
    local pushed="$(date -u +%s)"
    sleep 5
    touch "$sync/done"
    wait "${pids[@]}"
    stop_server
    report "$dir"
    [[ "${E2E_CHECK:-1}" == 0 ]] && { echo "  checks SKIPPED"; return 0; }
    check "both terminals connected before the stop" test -n "$connected"
    echo "  info: both terminals were connected for $((stopped - ${connected:-$stopped})) s before the stop (a silent peer is dropped after 75 s)"
    check "no connection was dropped for missed pongs" not_logged "$dir/server-1.log" 'missed [0-9]+ pongs'
    check "no connection ended before the stop" only_shutdown_closes "$dir/server-1.log"
    check "both reconnected to the new server within 60 s" test -n "$restarted" -a $((${restarted:-0} - stopped)) -le 60
    for t in a b; do
        check "$t: the websocket stayed up until the stop" \
            not_logged_before "$dir/$t/terminal.log" 'Websocket for CloudObjects::Listener is done' "$stopped"
        check "$t: a new websocket connection within 60 s of the stop" \
            logged_within "$dir/$t/terminal.log" 'Websocket reconnected after' "$stopped" 60
        check "$t: the terminal did not give up on the websocket" not_logged "$dir/$t/terminal.log" "$gave_up"
        # Within 60 s the terminal skips its own catch-up poll; the nudge makes it poll.
        check "$t: got the re-poll nudge from the new server" \
            logged_within "$dir/$t/terminal.log" 'Received TeamMembershipsChanged message' "$stopped" 60
        check "$t: the panel lists the notebook created after the restart (third row)" \
            panel_has_rows "$dir/$t/live-$t-1-end.png" 152 180 208
        check "$t: received the create made after the restart" \
            logged_within "$dir/$t/terminal.log" 'Received ObjectContentChanged message' "$pushed" 10
        echo "    $t: per-attempt retry lines: $(grep -c "$retried" "$dir/$t/terminal.log")"
        grep -E "$retried|Websocket for CloudObjects|Websocket reconnected|Attempting to start websocket" "$dir/$t/terminal.log" | sed "s/^/      $t: /"
    done
}

for phase in "$@"; do
    case "$phase" in
        create) phase_create ;;
        restart) phase_restart ;;
        relaunch) phase_relaunch ;;
        trash) phase_trash ;;
        live) phase_live ;;
        conflict) phase_conflict ;;
        reconnect) phase_reconnect ;;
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
