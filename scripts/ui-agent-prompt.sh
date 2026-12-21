#!/usr/bin/env bash
# Send one agent prompt, then approve the proposed tool calls, taking a
# screenshot after each step. Run through ZISCHT_UI_SCRIPT of run-headless.sh.
#   UI_AGENT_ENTER_KEY    key that opens agent input (default ctrl+shift+Return)
#   UI_AGENT_PROMPT       the prompt (default "say hello and run the proof command")
#   UI_AGENT_APPROVE_KEY  key that runs the proposed command (default Return)
#   UI_AGENT_APPROVALS    space-separated keys, one per tool call that asks for
#                         approval, pressed in turn (default UI_AGENT_APPROVE_KEY);
#                         "none" when nothing asks
#   UI_AGENT_SETTLE       seconds to wait after the prompt (default 4)
#   UI_AGENT_AFTER_APPROVE seconds to wait after each approval (default 5)
#   UI_AGENT_FINAL_WAIT   seconds to wait before the last screenshot (default 1)
#   UI_AGENT_FOLLOWUP     a second prompt in the same conversation, sent at the end
#   UI_AGENT_FOLLOWUP_WAIT seconds to wait after it (default 5)
#   UI_AGENT_FOLLOWUP_APPROVALS keys pressed in turn after the follow-up, one per
#                         tool call of its turn that asks for approval (default none)
#   UI_AGENT_REJECT_KEY   key that rejects it (default ctrl+c, the block's hint)
#   UI_AGENT_REJECT=1     reject the command instead, then send a second prompt
#   UI_AGENT_STOP_MOCK=1  stop the mock provider (MOCKLLM_PID) before the prompt
set -uo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$here/names.sh"
shot() { "$here/ui-shot.sh" "$1"; }
key() { xdotool key "$1"; sleep 0.4; }
click() { xdotool mousemove "$1" "$2"; sleep 0.3; xdotool mousedown 1; sleep 0.1; xdotool mouseup 1; }

if [[ "${UI_AGENT_STOP_MOCK:-0}" == 1 ]]; then
    kill "${MOCKLLM_PID:?UI_AGENT_STOP_MOCK needs MOCKLLM_PID}"
    while kill -0 "$MOCKLLM_PID" 2>/dev/null; do sleep 0.1; done
    echo "ui-agent-prompt: stopped the mock provider (pid $MOCKLLM_PID)"
fi

# Without a window manager nothing has keyboard focus until we give it.
wid="$(xdotool search --onlyvisible --class "$TERMINAL_WM_CLASS" | head -1)"
xdotool windowfocus "$wid"
sleep 0.5
click 800 500
sleep 0.5

# With the AgentView feature on, ctrl+shift+i is only bound inside an agent
# view; ctrl+shift+Return opens a new agent conversation from the terminal.
key "${UI_AGENT_ENTER_KEY:-ctrl+shift+Return}"
sleep 1
shot agent-0-mode
xdotool type --delay 30 "${UI_AGENT_PROMPT:-say hello and run the proof command}"
key Return
shot agent-1-sent
sleep "${UI_AGENT_SETTLE:-4}"
shot agent-2-proposed

if [[ "${UI_AGENT_REJECT:-0}" == 1 ]]; then
    key "${UI_AGENT_REJECT_KEY:-ctrl+c}"
    sleep 2
    shot agent-3-rejected
    xdotool type --delay 30 "second prompt after the rejection"
    key Return
    sleep 5
    shot agent-4-second
    exit 0
fi

approvals="${UI_AGENT_APPROVALS:-${UI_AGENT_APPROVE_KEY:-Return}}"
step=0
if [[ "$approvals" != none ]]; then
    for approval in $approvals; do
        step=$((step + 1))
        key "$approval"
        sleep "${UI_AGENT_AFTER_APPROVE:-5}"
        shot "agent-3-approved-$step"
    done
fi
sleep "${UI_AGENT_FINAL_WAIT:-1}"
shot agent-3-done

if [[ -n "${UI_AGENT_FOLLOWUP:-}" ]]; then
    # The follow-up input at the bottom of the agent view has no focus
    # after the last approval: click it.
    click 400 741
    sleep 0.5
    xdotool type --delay 30 "$UI_AGENT_FOLLOWUP"
    key Return
    sleep "${UI_AGENT_FOLLOWUP_WAIT:-5}"
    shot agent-4-followup
    step=0
    for approval in ${UI_AGENT_FOLLOWUP_APPROVALS:-}; do
        step=$((step + 1))
        key "$approval"
        sleep "${UI_AGENT_AFTER_APPROVE:-5}"
        shot "agent-5-followup-approved-$step"
    done
fi
