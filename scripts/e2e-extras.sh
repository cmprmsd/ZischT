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
# Screenshots and logs land in $WARP_OUT/<phase> (default /work/build/e2e-extras).
# Exit 0 only if every phase passed.
set -uo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
fixtures="$root/tools/mockllm/e2e"
base="${WARP_OUT:-/work/build/e2e-extras}"
all=(context)
[[ $# -gt 0 ]] || { echo "usage: e2e-extras.sh <phase>... | all" >&2; exit 2; }
[[ "$1" == all ]] && set -- "${all[@]}"

run() {
    local phase="$1"
    local -a ui
    case "$phase" in
        context) ui=(WARP_UI_SCRIPT="$root/scripts/ui-attach-block.sh") ;;
        *) echo "e2e-extras: unknown phase $phase" >&2; return 2 ;;
    esac
    echo "=== phase $phase"
    env "${ui[@]}" WARP_OUT="$base/$phase" MOCKLLM_SCRIPT="$fixtures/$phase.script.json" \
        E2E_EXPECT="$fixtures/$phase.expect.json" \
        "$root/scripts/e2e-agent.sh" "$fixtures/mock.toml"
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
