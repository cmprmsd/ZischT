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
#   rules     fresh Drive database; ui-rules.sh opens the Drive panel,
#             clicks "Rules", adds the rule e2e-rule "Always end answers with
#             RULE-TOKEN-7" in the terminal's own rule editor, saves it, then
#             starts an agent conversation ("say hello"). Pass: the database
#             holds exactly one live JsonAIFact object with that text (printed);
#             the server logged the request with rules=1 and no rule text (log
#             level trace for the server's own modules); the mock's system
#             message has the rule fenced under "## Rules from Drive" and
#             the user message does not.
#   mcp       a fresh terminal home whose global MCP file (.mcp.json in
#             the terminal's home directory, ~/.zischt) starts
#             tools/mockmcp/mockmcp.py, a stdio MCP server with one tool,
#             proof_token(), answering MCP-TOKEN-9;
#             ui-agent-prompt.sh asks "get the mcp token" and approves the call
#             (UI_AGENT_APPROVALS, default Return). Pass: the server logged the
#             request with mcp_tools=1/1, the turn's tool_calls=mcp, then a
#             call_mcp_tool result and a final answer; no token, tool or server
#             name in server.log; the mock was offered mcp__mockmcp__proof_token
#             and got MCP-TOKEN-9 back as fenced data; the MCP server's own log
#             (mockmcp.log, method names only) shows the tools/call.
#   input     ui-extras-input.sh asks "answer the prompt of a command" and
#             approves the command (UI_AGENT_APPROVALS, default Return): the
#             mock runs `sh -c 'read x; echo got-$x'`, which is still running
#             after two seconds, then sends `hello` to it with
#             send_input_to_command (line mode, sent as raw `hello\r`) using
#             the command_id of that result. The write waits for approval;
#             its card (client patch 0011, screenshot input-0-card, showing
#             `hello <enter>`) is approved by clicking its Run button, with no
#             key pressed, so a missing or moved card fails the phase. Pass:
#             the server logged the three turns by kind (run_shell_command,
#             send_input_to_command, then a write_to_long_running_shell_command
#             result and the final answer) and nothing of the command or its
#             output; the mock got the snapshot without got-hello, then a
#             result holding hello and got-hello and no ^A or 0x01 (no Ctrl-A
#             was typed). The block showing got-hello is checked on the
#             screenshot input-2-block-expanded.
#   input-reject the same, but the card's Cancel button is clicked: nothing is
#             sent and the command keeps waiting (the agent view offers no
#             input meanwhile), so the user stops it with ctrl+c in its block
#             and sends "go on". Pass: the server logged that follow-up as a
#             plain user_query (the terminal sends no result for the
#             rejected write); the mock's third request ends with it, after a
#             tool message telling the model no result came back (either
#             rejected or sent just before the command ended), and holds no
#             got-hello.
#   input-long the same as input with a long raw write within the 1 024-byte
#             limit: 500 lines (1 013 bytes, 499 of "w\x0d", then
#             TAIL-TOKEN-500\x0d) to `sh -c 'while read x; ...'`. The card
#             shows the whole input (32 wrapped rows, about 500 px, far more
#             than the 200 px it was once capped at) with its tail visible on
#             input-0-card, and Run is clicked where it sits for the uncapped
#             card (a capped card puts it elsewhere, so the click misses and
#             the phase fails); input-1-after-click and the expanded block,
#             input-2-block-expanded, are taken after Run. The write's
#             result is a snapshot that may come before the command printed
#             its answer, so the mock then calls wait_for_command, whose
#             result holds the finished command's output. Pass: the write
#             ran and the mock's fourth request holds got-TAIL-TOKEN-500;
#             server.log has none of the input.
#   cli       a prompt typed while a command runs (cli_agent_user_query):
#             ui-extras-cli.sh runs `sh -c 'read x; echo got-$x; read y; echo
#             got-$y; echo "$x-$y" >/tmp/zischt-cli-e2e.out'` in terminal mode,
#             switches to agent input (ctrl+shift+Return) while it waits and
#             sends "answer the prompts of the command". The server opens a
#             CLI sub-task; the terminal shows the answer and the write's card
#             in its CLI-subagent view (screenshot cli-2-answer), Return
#             approves it. The mock sends hello, then (in the same sub-task,
#             on the still-running result) world; that write asks again
#             (client patch 0012: the card's "Always allow" starts unticked,
#             and an Allow with it unticked leaves the profile alone), so the
#             command's output file must still be absent after the first
#             approval, and a second Return approves it. The command ends,
#             which makes the terminal stop waiting for the write's result and
#             leave the agent view. The
#             conversation is reopened with its row's chevron and "thanks"
#             is sent; while its answer streams (the mock holds it open for
#             12 s), "/queue next please" queues a prompt, which the terminal
#             sends once that answer is done. Pass: the server logged the
#             turns by kind (new_cli with no task yet, cli with two tasks,
#             then the root task with two tasks closing the sub-task with
#             closed_subtasks=1, then the queued prompt on the root with one
#             task: the terminal counts the sub-task as finished and no
#             longer lists it) and nothing of the command, the inputs or the
#             prompts; the mock was offered only the CLI tools in the
#             sub-task, with the system message's "## Command view" note,
#             got the snapshot with got-hello; the third and fourth requests
#             hold no tool call, run_shell_command is offered again, and a
#             user message holds the sub-task's transcript (the prompt, both
#             answers, the write, got-hello, and the second write's "no
#             result came back"); the fourth ends with "next please"; the
#             command wrote hello-world to /tmp/zischt-cli-e2e.out; the
#             terminal's settings.toml exists and holds write_to_pty =
#             "always_ask" (and no "always_allow").
#   cli-tick  a tick left on a write card that went away without Allow
#             (client patch 0012): ui-extras-cli-tick.sh runs the same command
#             as cli, asks the agent, ticks "Always allow" on the write's
#             card, leaves it with ctrl+c (Refine), types "try again" and gets
#             a second card in the same view, clicks its box once, and leaves
#             with ctrl+c again. Pass: the box reads unticked on the first
#             card, ticked after the click, unticked on the second card and
#             ticked after one click there (mean brightness of the box,
#             tick-box.txt, screenshots tick-0 to tick-5); no write ran, and
#             neither write_to_pty = "always_allow" in settings.toml nor
#             ShouldShowAgentModeWriteToPtySpeedbump = false in
#             user_preferences.json was written; the server logged the two
#             cli turns by kind and none of the input or prompts.
#   plan      fresh Drive database; ui-agent-prompt.sh asks "make a plan and
#             track it" (nothing asks for approval): the mock writes a plan
#             with create_plan (content holding PLAN-TOKEN-5), then a todo
#             list of two items with update_todos, which the server answers
#             itself and goes on in the same turn, then marks the first item
#             completed and calls read_plan with the plan's document_id in
#             the same step. Pass: the server logged the three turns by kind
#             (create_plan; update_todos,update_todos,read_plan; then a
#             read_documents result and the final answer) and nothing of the
#             plan or the todos; the mock's last request holds both todo
#             calls with the server's answers in its history (a strict
#             provider's check) and the plan content from read_plan. The
#             Drive objects are printed (kind, format, title length, data
#             length, whether the plan text is in them; never the content),
#             and the plan must have been synced to Drive: a live notebook
#             with the plan's ai_document_id in a folder, holding the plan
#             text (stored as markdown, so its dashes are escaped). The plan
#             pane and the todo list are checked on the screenshots.
#   ask       ui-extras-ask.sh asks "help me choose" (nothing asks for
#             approval): the mock calls ask_user with one question and two
#             options; the card's number shortcut 2 picks the second option,
#             which submits the single-select question. Pass: the server logged
#             the two turns by kind (ask_user, then an ask_user_question result
#             and the final answer) and no question or label text; the mock
#             was offered ask_user, and its second request ends with a tool
#             message naming the question and the second option's label only.
#   ask-skip  the same, but the card's "Skip all" button is clicked: the
#             terminal answers at once with every question skipped. Pass: the
#             second request's tool message tells the model the questions were
#             skipped without answering and to go on with its best judgement;
#             no label is in it.
#   ask-cancel the same, but ctrl+c is pressed: it stops the conversation
#             (the card reads "Questions skipped") and nothing is sent until
#             the follow-up "go on without me"; that request carries the
#             cancelled result (error "Cancelled by user") with the query.
#             Pass: the server logged both inputs in one request; the mock's
#             second request ends with the follow-up, after a tool message
#             telling the model the user dismissed the card without answering.
#   compact   ui-extras-compact.sh sends three prompts (the mock reports
#             40 500, 60 500 and 90 600 tokens of usage, of the 128 000-token
#             window), then "/compact keep the tokens", then one more prompt;
#             the pointer rests on the input footer's context ring after the
#             first and third answers, after the compaction and at the end
#             (screenshots compact-<n>-ring, the tooltip "N% context
#             remaining"; compact-3-usage shows the usage details opened from
#             the usage figure under the answer). Pass: the server logged
#             each turn's usage (40 500 tokens in the window
#             after the first answer, 90 600 and a total of 191 600 after the
#             third), the summarize_conversation request with a manual
#             compaction and summarized=true, then the last turn with the
#             window holding only the summary and the prompt; nothing of the
#             prompts, the instructions or the summary is in server.log; the
#             mock's fourth request (the summary) was offered no tool, had
#             the summary prompt as system message and the whole
#             conversation and the instructions in its user message; its
#             fifth holds exactly system, the summary, the new prompt: none
#             of the first three prompts or the first answer.
#   helpers   the one-shot helpers (the mock answers helper requests by the
#             "(helper: <kind>)" mark of their system prompt, from the
#             script's "helpers"). ui-extras-helpers.sh runs `echo
#             helper-token-1` (the next command shows as ghost text,
#             helpers-1-ghost; Right puts it in the input unrun,
#             helpers-2-accepted), then a failing `ls` (prompt suggestion
#             banner, helpers-3-failed), types `# list files` (generated
#             commands in command search, helpers-4-search), sends "name this
#             chat" to the agent (titled by the title helper) and renames the
#             conversation (helpers-6-renamed: no error toast), then stays
#             idle for a minute and runs six commands in about a minute,
#             recording the helper requests the mock got after each stage
#             (helpers-rate.txt). Pass: the server answered each helper kind
#             from the model, logged no helper_failed, no unhandled helper
#             route and none of the commands, prompts, answers or titles; the
#             mock got one agent request, and each helper request kind with
#             its material (fenced, with the do-not-follow note) and none
#             holding the terminal's startup script; the rename was logged
#             (`conversation_renamed`, its length only). Runs with
#             `[helpers] automatic = true`.
#   helpers-default  the default helper settings (automatic off): runs `echo
#             helper-default-1` and a failing `ls` (helpers-default-1/2,
#             no ghost text or banner expected). Pass: the mock got no
#             next-command or prompt-suggestion request and the server
#             logged no helper line.
# Screenshots and logs land in $ZISCHT_OUT/<phase> (default /work/build/e2e-extras),
# which each phase clears first.
# Exit 0 only if every phase passed.
set -uo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
source "$root/scripts/names.sh"
fixtures="$root/tools/mockllm/e2e"
base="${ZISCHT_OUT:-/work/build/e2e-extras}"
all=(context rules mcp input input-reject input-long cli cli-tick plan ask ask-skip ask-cancel compact helpers helpers-default)
[[ $# -gt 0 ]] || { echo "usage: e2e-extras.sh <phase>... | all" >&2; exit 2; }
[[ "$1" == all ]] && set -- "${all[@]}"

# drive_config <dir>: mock.toml with a fresh Drive database in <dir>; prints its path.
drive_config() {
    local dir="$1"
    mkdir -p "$dir"
    rm -f "$dir/drive.sqlite" "$dir/drive.sqlite-wal" "$dir/drive.sqlite-shm"
    { cat "$fixtures/mock.toml"; printf '\n[drive]\ndatabase = "%s"\n' "$dir/drive.sqlite"; } >"$dir/server.toml"
    echo "$dir/server.toml"
}

# helpers_config <dir>: mock.toml with the automatic helpers on; prints its path.
helpers_config() {
    local dir="$1"
    mkdir -p "$dir"
    { cat "$fixtures/mock.toml"; printf '\n[helpers]\nautomatic = true\n'; } >"$dir/server.toml"
    echo "$dir/server.toml"
}

# rules_stored <db>: prints the live rule objects; true when exactly one holds
# the rule text and it is a JsonAIFact generic string object.
rules_stored() {
    local db="$1"
    echo "== stored rule objects (kind format parent trashed uniqueness_key data)"
    sqlite3 -separator ' | ' "$db" \
        "SELECT kind, format, coalesce(parent, '-'), coalesce(trashed_ts, '-'), coalesce(uniqueness_key, '-'), data FROM objects WHERE format = 'JsonAIFact'"
    [[ "$(sqlite3 "$db" "SELECT count(*) FROM objects WHERE kind = 'generic_string_object' AND format = 'JsonAIFact' AND trashed_ts IS NULL AND instr(data, 'RULE-TOKEN-7') > 0")" == 1 ]]
}

# mcp_home <out>: a fresh terminal home, outside the repository, whose global
# MCP file starts the mock MCP server; prints its path. The terminal
# starts a command-line MCP server only with a PATH it stored from an earlier
# shell session (MCPExecutionPath): a first launch on an empty home fails with
# "PATH required to launch MCP server", so the home is seeded with one, as a
# returning user's would be.
mcp_home() {
    local out="$1" home=/tmp/zischt-home-mcp
    rm -rf "$home"
    mkdir -p "$home/$TERMINAL_HOME_DIR" "$home/.config/$TERMINAL_XDG_NAME" "$out"
    rm -f "$out/mockmcp.log"
    cat >"$home/$TERMINAL_HOME_DIR/.mcp.json" <<JSON
{"mcpServers": {"mockmcp": {"command": "/usr/bin/python3",
  "args": ["-I", "$root/tools/mockmcp/mockmcp.py"],
  "env": {"MOCKMCP_LOG": "$out/mockmcp.log"}}}}
JSON
    printf '{"prefs": {"MCPExecutionPath": "\\"/usr/local/bin:/usr/bin:/bin\\""}}\n' \
        >"$home/.config/$TERMINAL_XDG_NAME/user_preferences.json"
    cp "$home/$TERMINAL_HOME_DIR/.mcp.json" "$out/mcp.json"
    echo "$home"
}

# plan_drive <db>: prints what the Drive database holds after the plan run,
# without object content; true when the plan was synced as a notebook.
plan_drive() {
    local db="$1" holds="instr(replace(data, '\\', ''), 'PLAN-TOKEN-5') > 0"
    echo "== Drive objects (kind format parent trashed title_chars data_chars ai_document_id holds_plan_text)"
    sqlite3 -readonly -separator ' | ' "$db" \
        "SELECT kind, coalesce(format, '-'), coalesce(parent, '-'), coalesce(trashed_ts, '-'), length(coalesce(title, '')), length(data), coalesce(ai_document_id, '-'), $holds FROM objects ORDER BY metadata_ts"
    [[ "$(sqlite3 -readonly "$db" "SELECT count(*) FROM objects WHERE kind = 'notebook' AND trashed_ts IS NULL AND ai_document_id IS NOT NULL AND parent IN (SELECT uid FROM objects WHERE kind = 'folder') AND $holds")" == 1 ]]
}

run() {
    local phase="$1"
    local config="$fixtures/mock.toml" script="$phase"
    local -a ui
    # Nothing of an earlier run may pass for this one's output.
    [[ -n "$phase" ]] && rm -rf "${base:?}/$phase"
    case "$phase" in
        context) ui=(ZISCHT_UI_SCRIPT="$root/scripts/ui-attach-block.sh") ;;
        rules)
            ui=(ZISCHT_UI_SCRIPT="$root/scripts/ui-rules.sh"
                ZISCHT_SERVER_LOG="info,zischt_server=trace")
            config="$(drive_config "$base/$phase")"
            ;;
        mcp)
            ui=(ZISCHT_UI_SCRIPT="$root/scripts/ui-agent-prompt.sh"
                UI_AGENT_PROMPT="get the mcp token"
                UI_AGENT_APPROVALS="${UI_AGENT_APPROVALS:-Return}"
                ZISCHT_HOME="$(mcp_home "$base/$phase")" ZISCHT_KEEP_HOME=1)
            ;;
        input|input-reject)
            local card=allow
            [[ "$phase" == input-reject ]] && card=reject
            ui=(ZISCHT_UI_SCRIPT="$root/scripts/ui-extras-input.sh"
                UI_AGENT_PROMPT="answer the prompt of a command"
                UI_AGENT_APPROVALS="${UI_AGENT_APPROVALS:-Return}"
                UI_AGENT_FINAL_WAIT=3 UI_INPUT_CARD="$card")
            ;;
        input-long)
            ui=(ZISCHT_UI_SCRIPT="$root/scripts/ui-extras-input.sh"
                UI_AGENT_PROMPT="paste lines into a command"
                UI_AGENT_APPROVALS="${UI_AGENT_APPROVALS:-Return}"
                UI_AGENT_FINAL_WAIT=3 UI_INPUT_CARD=allow
                UI_INPUT_ALLOW="${UI_INPUT_ALLOW:-1205 221}")
            ;;
        cli)
            rm -f /tmp/zischt-cli-e2e.out "$base/$phase/cli-approvals.txt"
            ui=(ZISCHT_UI_SCRIPT="$root/scripts/ui-extras-cli.sh"
                UI_CLI_COMMAND='sh -c '"'"'read x; echo got-$x; read y; echo got-$y; echo "$x-$y" >/tmp/zischt-cli-e2e.out'"'"
                UI_AGENT_PROMPT="answer the prompts of the command"
                UI_CLI_APPROVALS="${UI_CLI_APPROVALS:-Return Return}"
                UI_CLI_OUT_FILE=/tmp/zischt-cli-e2e.out
                UI_CLI_QUEUE="next please")
            ;;
        cli-tick)
            ui=(ZISCHT_UI_SCRIPT="$root/scripts/ui-extras-cli-tick.sh")
            ;;
        plan)
            ui=(ZISCHT_UI_SCRIPT="$root/scripts/ui-agent-prompt.sh"
                UI_AGENT_PROMPT="make a plan and track it"
                UI_AGENT_APPROVALS=none UI_AGENT_SETTLE=8 UI_AGENT_FINAL_WAIT=3)
            config="$(drive_config "$base/$phase")"
            ;;
        ask|ask-skip|ask-cancel)
            local keys=2 follow_up=""
            [[ "$phase" == ask-skip ]] && keys=click:1108,605
            [[ "$phase" == ask-cancel ]] && keys=ctrl+c follow_up="go on without me"
            ui=(ZISCHT_UI_SCRIPT="$root/scripts/ui-extras-ask.sh"
                UI_AGENT_PROMPT="help me choose" UI_AGENT_SETTLE=6
                UI_ASK_KEYS="${UI_ASK_KEYS:-$keys}" UI_ASK_FOLLOW_UP="$follow_up")
            ;;
        compact) ui=(ZISCHT_UI_SCRIPT="$root/scripts/ui-extras-compact.sh") ;;
        helpers)
            ui=(ZISCHT_UI_SCRIPT="$root/scripts/ui-extras-helpers.sh")
            config="$(helpers_config "$base/$phase")"
            ;;
        helpers-default)
            ui=(ZISCHT_UI_SCRIPT="$root/scripts/ui-extras-helpers-default.sh")
            script=helpers
            ;;
        *) echo "e2e-extras: unknown phase $phase" >&2; return 2 ;;
    esac
    echo "=== phase $phase"
    env "${ui[@]}" ZISCHT_OUT="$base/$phase" MOCKLLM_SCRIPT="$fixtures/$script.script.json" \
        E2E_EXPECT="$fixtures/$phase.expect.json" \
        "$root/scripts/e2e-agent.sh" "$config" || return 1
    if [[ "$phase" == mcp ]]; then
        echo "== mockmcp.log"
        cat "$base/$phase/mockmcp.log" 2>/dev/null
        grep -q '^tools/call name=proof_token' "$base/$phase/mockmcp.log" 2>/dev/null \
            || { echo "e2e-extras: the MCP server was not called" >&2; return 1; }
    fi
    if [[ "$phase" == cli ]]; then
        # Client patch 0012: the first Allow (box unticked) must not let the
        # second write run unasked, nor set always-allow in the profile.
        echo "== approvals"; cat "$base/$phase/cli-approvals.txt" 2>/dev/null
        grep -qx 'after approval 1: absent' "$base/$phase/cli-approvals.txt" 2>/dev/null \
            || { echo "e2e-extras: the second write ran without asking" >&2; return 1; }
        local settings=/tmp/zischt-home/.config/$TERMINAL_XDG_NAME/settings.toml
        echo "== write_to_pty in the terminal's settings"
        [[ -f "$settings" ]] || { echo "e2e-extras: the terminal wrote no settings.toml" >&2; return 1; }
        grep -n 'write_to_pty' "$settings"
        ! grep -q 'write_to_pty *= *"always_allow"' "$settings" \
            || { echo "e2e-extras: always-allow for writes was persisted" >&2; return 1; }
        grep -q '^ *write_to_pty *= *"always_ask"' "$settings" \
            || { echo "e2e-extras: the profile does not hold write_to_pty = \"always_ask\"" >&2; return 1; }
    fi
    if [[ "$phase" == cli-tick ]]; then
        # Client patch 0012: a tick left on a card that went away without
        # Allow does not show on the next card, and one click ticks that one.
        local out="$base/$phase"
        echo "== box brightness (about 0.13 unticked, 0.37 ticked)"; cat "$out/tick-box.txt" 2>/dev/null
        echo "== after the last card"; cat "$out/tick-states.txt" 2>/dev/null
        local name want mean
        for check in tick-0-card:off tick-1-ticked:on tick-3-second-card:off tick-4-clicked-once:on; do
            name="${check%:*}" want="${check#*:}"
            mean="$(awk -v n="$name" '$1 == n {print $2}' "$out/tick-box.txt" 2>/dev/null)"
            [[ -n "$mean" ]] || { echo "e2e-extras: no box reading for $name" >&2; return 1; }
            if [[ "$want" == on ]]; then
                awk -v m="$mean" 'BEGIN {exit !(m > 0.25)}' \
                    || { echo "e2e-extras: the box is not ticked on $name" >&2; return 1; }
            else
                awk -v m="$mean" 'BEGIN {exit !(m < 0.25)}' \
                    || { echo "e2e-extras: the box is ticked on $name" >&2; return 1; }
            fi
        done
        grep -qx 'command output file: absent' "$out/tick-states.txt" 2>/dev/null \
            || { echo "e2e-extras: a write ran" >&2; return 1; }
        ! grep -q 'always_allow' "$out/tick-states.txt" \
            || { echo "e2e-extras: always-allow for writes was persisted" >&2; return 1; }
        ! grep -q 'Speedbump.*false' "$out/tick-states.txt" \
            || { echo "e2e-extras: the Always allow box was retired" >&2; return 1; }
    fi
    if [[ "$phase" == helpers ]]; then
        echo "== helper requests by stage"; cat "$base/$phase/helpers-rate.txt" 2>/dev/null
    fi
    if [[ "$phase" == plan ]]; then
        plan_drive "$base/$phase/drive.sqlite" || { echo "e2e-extras: the plan was not synced to Drive" >&2; return 1; }
    fi
    if [[ "$phase" == rules ]]; then
        rules_stored "$base/$phase/drive.sqlite" || { echo "e2e-extras: the rule is not stored as expected" >&2; return 1; }
    fi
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
