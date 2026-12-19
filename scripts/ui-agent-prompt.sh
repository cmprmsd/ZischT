#!/usr/bin/env bash
# Send one agent prompt, then approve the proposed command, taking a
# screenshot after each step. Run through WARP_UI_SCRIPT of run-headless.sh.
#   UI_AGENT_ENTER_KEY    key that opens agent input (default ctrl+shift+Return)
#   UI_AGENT_APPROVE_KEY  key that runs the proposed command (default Return)
#   UI_AGENT_REJECT_KEY   key that rejects it (default ctrl+c, the block's hint)
#   UI_AGENT_REJECT=1     reject the command instead, then send a second prompt
set -uo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
shot() { "$here/ui-shot.sh" "$1"; }
key() { xdotool key "$1"; sleep 0.4; }
click() { xdotool mousemove "$1" "$2"; sleep 0.3; xdotool mousedown 1; sleep 0.1; xdotool mouseup 1; }

# Without a window manager nothing has keyboard focus until we give it.
wid="$(xdotool search --onlyvisible --class warp | head -1)"
xdotool windowfocus "$wid"
sleep 0.5
click 800 500
sleep 0.5

# With the AgentView feature on, ctrl+shift+i is only bound inside an agent
# view; ctrl+shift+Return opens a new agent conversation from the terminal.
key "${UI_AGENT_ENTER_KEY:-ctrl+shift+Return}"
sleep 1
shot agent-0-mode
xdotool type --delay 30 "say hello and run the proof command"
key Return
shot agent-1-sent
sleep 4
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

key "${UI_AGENT_APPROVE_KEY:-Return}"
sleep 5
shot agent-3-done
