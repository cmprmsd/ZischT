#!/usr/bin/env bash
# The `ask`, `ask-skip` and `ask-cancel` phases of e2e-extras.sh:
# ui-agent-prompt.sh sends the prompt (nothing asks for approval) and the
# question card appears; then UI_ASK_KEYS are pressed in turn, with a
# screenshot after each, and UI_ASK_FOLLOW_UP is sent when set. Run through
# ZISCHT_UI_SCRIPT of run-headless.sh.
#   UI_ASK_KEYS       space-separated steps (default "2": the card's number
#                     shortcut for the second option; a single-select question
#                     submits itself once chosen). An xdotool key name, or
#                     click:X,Y to click there (the card's "Skip all" button is
#                     at 1108,605 for a one-question card).
#   UI_ASK_FOLLOW_UP  a follow-up prompt typed and sent after the steps
set -uo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
shot() { "$here/ui-shot.sh" "$1"; }
UI_AGENT_APPROVALS=none "$here/ui-agent-prompt.sh"
shot ask-0-card
step=0
for action in ${UI_ASK_KEYS:-2}; do
    step=$((step + 1))
    if [[ "$action" == click:* ]]; then
        IFS=, read -r x y <<<"${action#click:}"
        xdotool mousemove "$x" "$y"; sleep 0.3; xdotool mousedown 1; sleep 0.1; xdotool mouseup 1
        action=click
    else
        xdotool key "$action"
    fi
    sleep 3
    shot "ask-$step-after-$action"
done
if [[ -n "${UI_ASK_FOLLOW_UP:-}" ]]; then
    xdotool type --delay 30 "$UI_ASK_FOLLOW_UP"
    xdotool key Return
    sleep 4
    shot ask-8-follow-up
fi
sleep 2
shot ask-9-done
