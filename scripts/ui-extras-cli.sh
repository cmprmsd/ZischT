#!/usr/bin/env bash
# The `cli` phase of e2e-extras.sh: a prompt typed while a command runs.
# The user runs UI_CLI_COMMAND in terminal mode, switches to agent input
# (ctrl+shift+Return) while it waits and sends UI_AGENT_PROMPT; the terminal
# shows its CLI-subagent view of the command, with the answer and the write's
# card (screenshot cli-2-answer). UI_CLI_APPROVALS are pressed in turn, one
# per approval asked for. After the command has ended the terminal has left
# the agent view: UI_CLI_FOLLOW_UP_KEYS reopen the conversation, then
# UI_CLI_FOLLOW_UP is typed and sent (screenshot cli-5-follow-up).
#   UI_CLI_COMMAND        the command (required)
#   UI_AGENT_PROMPT       the prompt (default "answer the prompt of the command")
#   UI_CLI_APPROVALS      keys or click:x,y (default Return)
#   UI_CLI_FOLLOW_UP_KEYS keys or click:x,y (default click:1241,657, the
#                         chevron of the conversation's row under the block;
#                         the arrow icon left of it forks the conversation)
#   UI_CLI_FOLLOW_UP      the follow-up prompt (default "thanks")
#   UI_CLI_QUEUE          a prompt queued with /queue while the follow-up's
#                         answer is still streaming (none when empty); it is
#                         sent by the terminal when that answer is done
#   UI_CLI_QUEUE_WAIT     seconds to wait for the queued prompt (default 20)
#   UI_CLI_OUT_FILE       a file the command writes when it ends; after each
#                         approval "after approval N: present|absent" is
#                         appended to $ZISCHT_OUT/cli-approvals.txt
# Run through ZISCHT_UI_SCRIPT of run-headless.sh.
set -uo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$here/names.sh"
shot() { "$here/ui-shot.sh" "$1"; }
click() { xdotool mousemove "$1" "$2"; sleep 0.3; xdotool mousedown 1; sleep 0.1; xdotool mouseup 1; }
press() {
    case "$1" in
        click:*) local xy="${1#click:}"; click "${xy%,*}" "${xy#*,}" ;;
        *) xdotool key "$1" ;;
    esac
}

# Only this run's approvals may be read back.
[[ -n "${UI_CLI_OUT_FILE:-}" ]] && rm -f "${ZISCHT_OUT:-/work/build}/cli-approvals.txt"

wid="$(xdotool search --onlyvisible --class "$TERMINAL_WM_CLASS" | head -1)"
xdotool windowfocus "$wid"
sleep 0.5
click 800 500
sleep 0.5
xdotool type --delay 30 "${UI_CLI_COMMAND:?UI_CLI_COMMAND is the command to run}"
xdotool key Return
sleep 3
shot cli-0-running
xdotool key ctrl+shift+Return
sleep 2
shot cli-1-agent-input
xdotool type --delay 30 "${UI_AGENT_PROMPT:-answer the prompt of the command}"
xdotool key Return
sleep 6
shot cli-2-answer
n=0
for k in ${UI_CLI_APPROVALS:-Return}; do
    press "$k"
    sleep 5
    n=$((n + 1))
    shot "cli-3-after-approval-$n"
    if [[ -n "${UI_CLI_OUT_FILE:-}" ]]; then
        state=absent; [[ -e "$UI_CLI_OUT_FILE" ]] && state=present
        echo "after approval $n: $state" >>"${ZISCHT_OUT:-/work/build}/cli-approvals.txt"
    fi
done
sleep 2
shot cli-4-command-ended
for k in ${UI_CLI_FOLLOW_UP_KEYS:-click:1241,657}; do press "$k"; sleep 2; done
shot cli-4-follow-up-input
xdotool type --delay 30 "${UI_CLI_FOLLOW_UP:-thanks}"
xdotool key Return
sleep 6
shot cli-5-follow-up
if [[ -n "${UI_CLI_QUEUE:-}" ]]; then
    xdotool type --delay 30 "/queue ${UI_CLI_QUEUE}"
    sleep 1
    shot cli-6-queue-typed
    xdotool key Return
    sleep 2
    shot cli-7-queued
    sleep "${UI_CLI_QUEUE_WAIT:-20}"
    shot cli-8-queued-sent
fi
