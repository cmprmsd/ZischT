#!/usr/bin/env bash
# The `compact` phase of e2e-extras.sh: three prompts (the first through
# ui-agent-prompt.sh, nothing asks for approval), then `/compact` with
# instructions, then one more prompt. After the first and third answers,
# after the compaction and after the last answer the pointer rests on the
# context-window ring of the input footer, so its tooltip ("N% context
# remaining") is on the screenshot compact-<n>-ring. After the third answer
# its "credits" link is clicked to show the usage details (compact-3-usage),
# then the input is clicked to take the keys again.
#   UI_COMPACT_RING   "x y" of the ring (default "1126 776")
#   UI_COMPACT_USAGE  "x y" of the "credits" link under the last answer
#                     (default "112 663")
#   UI_COMPACT_INPUT  "x y" in the agent input (default "400 741")
#   UI_COMPACT_SUMMARY "x y" of the "Conversation summarized" row, clicked
#                     to open it (default "142 628"; compact-5-summary-open)
#   UI_COMPACT_PROMPT the /compact instructions (default "keep the tokens")
# Run through ZISCHT_UI_SCRIPT of run-headless.sh.
set -uo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
shot() { "$here/ui-shot.sh" "$1"; }
click() { xdotool mousemove "$1" "$2"; sleep 0.3; xdotool mousedown 1; sleep 0.1; xdotool mouseup 1; }
read -r ring_x ring_y <<<"${UI_COMPACT_RING:-1126 776}"
# The tooltip shows while the pointer rests on the ring; it is moved away
# first so that a tooltip from before cannot stand in for a new one.
ring() {
    xdotool mousemove 640 300; sleep 0.5
    xdotool mousemove "$ring_x" "$ring_y"; sleep 1.5
    shot "$1"
    xdotool mousemove 640 300; sleep 0.3
}
send() {
    xdotool type --delay 30 "$1"
    sleep 0.5
    xdotool key Return
    sleep "${2:-5}"
}

UI_AGENT_PROMPT="first question FIRST-TOKEN-1" UI_AGENT_APPROVALS=none UI_AGENT_SETTLE=5 \
    "$here/ui-agent-prompt.sh"
ring compact-1-ring
send "second question"
send "third question"
ring compact-2-ring
# The usage details open from the "credits" link under the last answer.
read -r x y <<<"${UI_COMPACT_USAGE:-112 663}"
click "$x" "$y"; sleep 1.5
shot compact-3-usage
# Back to the input (Escape would leave the agent view).
read -r x y <<<"${UI_COMPACT_INPUT:-400 741}"
click "$x" "$y"; sleep 0.5
# The slash-command menu opens on "/"; the typed command with its
# instructions is sent as it stands.
send "/compact ${UI_COMPACT_PROMPT:-keep the tokens}" 2
shot compact-4-sent
sleep 5
shot compact-5-summary
# The summary is a collapsed "Conversation summarized" row: opened for the
# screenshot, then the input takes the keys again.
read -r x y <<<"${UI_COMPACT_SUMMARY:-142 628}"
click "$x" "$y"; sleep 1.5
shot compact-5-summary-open
read -r x y <<<"${UI_COMPACT_INPUT:-400 741}"
click "$x" "$y"; sleep 0.5
ring compact-6-ring
send "after compact AFTER-TOKEN-5" 6
shot compact-7-after
ring compact-8-ring
