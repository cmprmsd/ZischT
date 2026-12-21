#!/usr/bin/env bash
# The `helpers` phase of e2e-extras.sh: the one-shot helpers as the
# terminal uses them. Run through ZISCHT_UI_SCRIPT of run-headless.sh.
#  1. runs `echo helper-token-1`: the next-command helper's answer shows as
#     ghost text (helpers-1-ghost); Right accepts it into the input without
#     running it (helpers-2-accepted), then it is erased;
#  2. runs `ls /nonexistent-helper-dir`, which fails: the prompt suggestion
#     banner (helpers-3-failed);
#  3. types `# list files`: the generated commands in command search
#     (helpers-4-search), Escape closes it;
#  4. opens an agent conversation, sends "name this chat" (helpers-5-answer,
#     titled by the title helper), then `/rename-conversation Renamed by e2e`
#     (helpers-6-renamed: a success toast, no error);
#  5. leaves the terminal idle for UI_HELPERS_IDLE seconds (default 60) and
#     then runs UI_HELPERS_RATE_COMMANDS commands (default 6) spread over a
#     minute; the helper requests the mock received before and after each
#     stage are written to $ZISCHT_OUT/helpers-rate.txt.
set -uo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$here/names.sh"
out="${ZISCHT_OUT:-/work/build}"
shot() { "$here/ui-shot.sh" "$1"; }
click() { xdotool mousemove "$1" "$2"; sleep 0.3; xdotool mousedown 1; sleep 0.1; xdotool mouseup 1; }
helper_log="$out/mockllm-helpers.jsonl"
count() { [[ -f "$helper_log" ]] && wc -l <"$helper_log" | tr -d ' ' || echo 0; }
by_kind() { [[ -f "$helper_log" ]] && python3 -I -c 'import collections, json, sys; print(dict(collections.Counter(json.loads(l)["kind"] for l in open(sys.argv[1]))))' "$helper_log" || echo '{}'; }
record() { echo "$1: helper requests so far $(count) $(by_kind)" >>"$out/helpers-rate.txt"; }
erase() { for _ in $(seq 40); do xdotool key BackSpace; done; }
rm -f "$out/helpers-rate.txt"

wid="$(xdotool search --onlyvisible --class "$TERMINAL_WM_CLASS" | head -1)"
xdotool windowfocus "$wid"
sleep 0.5
click 800 500
sleep 0.5
record "start"

xdotool type --delay 30 "echo helper-token-1"
xdotool key Return
sleep 5
shot helpers-1-ghost
xdotool key Right
sleep 1
shot helpers-2-accepted
erase
sleep 1
record "after one command"

xdotool type --delay 30 "ls /nonexistent-helper-dir"
xdotool key Return
sleep 6
shot helpers-3-failed
record "after a failed command"

# Type the trigger and the query apart: "# " switches the input into
# command search, and keys typed while it switches can be lost.
xdotool type --delay 30 "# "
sleep 1.5
xdotool type --delay 30 "list files"
sleep 6
shot helpers-4-search
xdotool key Escape
sleep 1
erase
sleep 1
shot helpers-4-search-closed
record "after # list files"

xdotool key ctrl+shift+Return
sleep 1
xdotool type --delay 30 "name this chat"
xdotool key Return
sleep 8
shot helpers-5-answer
xdotool type --delay 30 "/rename-conversation Renamed by e2e"
sleep 1
shot helpers-6-rename-typed
xdotool key Return
sleep 1.5
shot helpers-6-renamed
sleep 3
shot helpers-6-renamed-later
xdotool key Escape
sleep 2
record "after the agent conversation and the rename"

sleep "${UI_HELPERS_IDLE:-60}"
shot helpers-7-idle
record "after ${UI_HELPERS_IDLE:-60} s idle"

n="${UI_HELPERS_RATE_COMMANDS:-6}"
for i in $(seq "$n"); do
    case $((i % 3)) in
        0) xdotool type --delay 60 "ls /nonexistent-$i" ;;
        1) xdotool type --delay 60 "echo rate-$i" ;;
        2) xdotool type --delay 60 "pwd" ;;
    esac
    xdotool key Return
    sleep $((60 / n - 1))
done
shot helpers-8-rate
record "after $n commands in about a minute"
