#!/usr/bin/env bash
# End-to-end checks on the OpenAI-compatible path: terminal -> server -> the
# scripted mock provider (tools/mockllm). Each scenario is one e2e-agent.sh run
# with tools/mockllm/e2e/<scenario>.script.json as the mock's script and
# <scenario>.expect.json as the pass conditions (check_e2e.py).
# Run inside the container. Usage: e2e-openai.sh <scenario>... | all
# Scenarios: core read find grep edit overwrite wait picker down
# Screenshots and logs land in $ZISCHT_OUT/<scenario> (default /work/build/e2e-openai).
# Exit 0 only if every scenario passed.
set -uo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
fixtures="$root/tools/mockllm/e2e"
base="${ZISCHT_OUT:-/work/build/e2e-openai}"
all=(core read find grep edit overwrite wait picker down)
[[ $# -gt 0 ]] || { echo "usage: e2e-openai.sh <scenario>... | all" >&2; exit 2; }
[[ "$1" == all ]] && set -- "${all[@]}"

run() {
    local scenario="$1"
    local -a ui=(UI_AGENT_PROMPT="e2e check: $scenario")
    local script="$fixtures/$scenario.script.json"
    case "$scenario" in
        core) ui=() ;;
        read | find | grep) ui+=(UI_AGENT_APPROVALS=none) ;;
        edit) ui+=(UI_AGENT_APPROVALS=Return UI_AGENT_AFTER_APPROVE=6) ;;
        overwrite) ui+=(UI_AGENT_APPROVALS=Return UI_AGENT_AFTER_APPROVE=6) ;;
        wait) ui+=(UI_AGENT_APPROVALS=Return UI_AGENT_AFTER_APPROVE=4 UI_AGENT_FINAL_WAIT=8) ;;
        picker) ui=(ZISCHT_UI_SCRIPT="$root/scripts/ui-model-picker.sh") ;;
        down) script="$fixtures/core.script.json"; ui+=(UI_AGENT_STOP_MOCK=1 UI_AGENT_APPROVALS=none) ;;
        *) echo "e2e-openai: unknown scenario $scenario" >&2; return 2 ;;
    esac
    echo "=== scenario $scenario"
    env "${ui[@]}" ZISCHT_OUT="$base/$scenario" MOCKLLM_SCRIPT="$script" \
        E2E_EXPECT="$fixtures/$scenario.expect.json" \
        "$root/scripts/e2e-agent.sh" "$fixtures/mock.toml"
}

failed=()
for scenario in "$@"; do
    run "$scenario" || failed+=("$scenario")
done
if [[ ${#failed[@]} -gt 0 ]]; then
    echo "e2e-openai: FAILED: ${failed[*]}" >&2
    exit 1
fi
echo "e2e-openai: all passed: $*"
