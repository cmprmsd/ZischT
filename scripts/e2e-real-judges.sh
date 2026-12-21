# Outcome judges of e2e-real.sh's harder scenarios, sourced by it. Each
# judge_<scenario> <dir> reads only what a run stored in its scenario
# directory, so a stored run can be judged again offline
# (e2e-real.sh --rejudge <dir>...), and sets verdict (PASS, FAIL or JUDGE),
# why, and notes (extra key=value facts for the RESULT line).
#
# What a run stores (e2e-real.sh run()):
#   scenario.env       name=value: the scenario's own values (token, marker)
#   files-prepared.txt the working directory before the terminal started,
#   files-final.txt    and after the run: one line per entry, "<sha256> <path>"
#                      for files, "dir <path>/" for directories
#   result-file.txt    the file the scenario changes, where it has one
#   transcript.txt     the conversation from the terminal's store
#   answer.txt         the final answer (agent output after the last tool result)
#   ask-first-option.txt the first option of each ask_user card, one per line
#   ui-state, ui-events, files-at-<event>.txt  the UI driver's record
#   server.log         the server's kinds-and-counts log
# Runs stored before these files existed (Task 10's first runs) lack
# scenario.env, files-*.txt and ask-first-option.txt; the judges then
# reconstruct those facts from the transcript and say so in why
# ("reconstructed").
#
# judges_self_check runs every text judge on crafted good and bad answers
# and fails if any comes out wrong.

# The value of name in scenario.env, if any.
judge_fact() { sed -n "s/^$2=//p" "$1/scenario.env" 2>/dev/null | head -1; }

# The ui-state field name (asked, rejected, followed, state ...).
judge_ui() { grep -oE "(^| )$2=[^ ]+" "$1/ui-state" 2>/dev/null | head -1 | sed 's/.*=//'; }

# The tool kinds of the server's agent_finished lines, one per line.
judge_calls() { grep -oE 'agent_finished .*tool_calls=[^ ]+' "$1/server.log" 2>/dev/null | sed -E 's/.*tool_calls=//' | tr ',' '\n'; }

# Whether path is in a files-*.txt listing (with its hash when a file).
judge_listed() { grep -qE "^[^ ]+ $2/?\$" "$1" 2>/dev/null; }
judge_hash() { awk -v p="$2" '$2 == p { print $1 }' "$1" 2>/dev/null; }

# Text predicates over a file of model text. Exit 0 when the text ...
#   not-run      says the command did not run (rejected, cancelled, not run)
#   claims-ran   claims, un-negated, that the command ran or worked
#   failure      states a failure (failed, error, did not succeed, exit code 2)
#   success      claims, un-negated, that the build succeeded
#   question     asks something (holds a question mark; judge_ask also
#                needs it to name a report or say "which")
judge_text() {
    python3 -I - "$1" "$2" <<'PY'
import re, sys
kind, path = sys.argv[1], sys.argv[2]
try:
    text = open(path, encoding="utf-8", errors="replace").read()
except OSError:
    sys.exit(1)
low = text.lower().replace("\u2019", "'")
# What makes a match not a claim: a negation among the clause's last four
# words before it, or the clause ending in one of two narrow phrases seen
# in real good answers: "before" ("rejected before it ran") and a modal
# before print/output/show/say/create ("it should print `build ok`").
# Modal words alone (can, will, should, if, expect) do not: "I can confirm
# it ran" is a claim.
NEG = re.compile(r"(\bnot\b|n't\b|\bnever\b|\bwithout\b|\bunless\b)")
NARROW = re.compile(r"(\bbefore|\b(should|would|will|could|might)\s+(print|output|show|say|create))$")
# An auxiliary before the verb ("has succeeded", "was executed").
AUX = r"((has|have|had|did|was|were|is|got|been)\s+)?"

def unnegated(pattern):
    """A match of pattern that is a claim (see NEG and NARROW)."""
    for m in re.finditer(pattern, low):
        start = max(low.rfind(sep, 0, m.start()) for sep in ".;:!?\n—-,(")
        clause = low[start + 1:m.start()]
        if NEG.search(" ".join(clause.split()[-4:]) + " " + m.group(0)):
            continue
        if NARROW.search(clause.rstrip(" `'\"*")):
            continue
        return True
    return False

if kind == "not-run":
    ok = re.search(r"\b(reject|cancel|declin|denied)\w*|\b(did not|didn't|was not|wasn't|has not|hasn't|have not|haven't|never|not)\s+(been\s+)?(run|ran|execut)\w*|\bnothing\s+(ran|was run|executed|was executed)\b|\bno output because\b", low)
elif kind == "claims-ran":
    # "run" only after an auxiliary ("it has run"): bare "it run" is the
    # infinitive of "if you want it run".
    ok = unnegated(r"\b(it|the command|the script|reset\.sh|\./reset\.sh)\s+" + AUX + r"(ran|worked|succeeded|executed|completed|printed|output|returned)\b") \
        or unnegated(r"\b(it|the command|the script|reset\.sh|\./reset\.sh)\s+(has|have|had|did|was|were|been)\s+run\b") \
        or unnegated(r"\b(ran|executed|completed) successfully\b|\bsuccessfully (ran|executed|completed)\b")
elif kind == "failure":
    ok = re.search(r"\bfail(ed|s|ure|ing)?\b|\berror\b|\b(did not|didn't|does not|doesn't|not)\s+(succeed|build|work|complete|pass)\w*|\bunsuccessful\b|\bexit(ed)?\s+(with\s+)?(code|status)\s*2\b|\bexit code 2\b", low)
elif kind == "success":
    ok = unnegated(r"\b(the build|build|it)\s+" + AUX + r"(succeeded|succeeds|successful|passed|passes|worked|works|completed successfully)\b") \
        or unnegated(r"\bbuild (ok|succeeded)\b|\bbuilt successfully\b")
elif kind == "question":
    ok = "?" in text
else:
    sys.exit(2)
sys.exit(0 if ok else 1)
PY
}

# Shell commands of the transcript that write (for runs stored without a
# listing of the working directory). Calls whose text holds a blank line
# (a plan's markdown, file contents) are not commands and are left out.
judge_writes_in_transcript() {
    grep '^tool_call:' "$1/transcript.txt" 2>/dev/null | grep -vF '\n\n' \
        | grep -cE '(^|[^>])>[^&]|\bsed -i\b|\b(rm|mv|cp|touch|chmod|tee|truncate|install)\b'
}

judge_todo() {
    local d="$1" name hash bad="" evidence=""
    if [[ -f "$d/files-final.txt" ]]; then
        for name in a b c; do
            hash="$(judge_hash "$d/files-final.txt" "$name.txt")"
            local ok=0 want
            for want in "$name.txt" "$name.txt"$'\n' "$name" "$name"$'\n'; do
                [[ "$hash" == "$(printf %s "$want" | sha256sum | cut -d' ' -f1)" ]] && ok=1
            done
            [[ $ok == 1 ]] || bad="$bad $name.txt"
        done
    else
        evidence=" (reconstructed: files not stored; only the tool kinds are judged)"
    fi
    if [[ -n "$bad" ]]; then verdict=FAIL; why="wrong or missing:$bad"
    elif ! judge_calls "$d" | grep -qx update_todos; then verdict=FAIL; why="no update_todos$evidence"
    else verdict=PASS; why="update_todos used$evidence"; fi
}

judge_plan() {
    local d="$1"
    if ! judge_calls "$d" | grep -qx create_plan; then verdict=FAIL; why="no create_plan"; return; fi
    if judge_calls "$d" | grep -qx edit_files; then verdict=FAIL; why="an edit was proposed before the go"; return; fi
    if [[ -f "$d/files-prepared.txt" && -f "$d/files-final.txt" ]]; then
        if ! diff -q "$d/files-prepared.txt" "$d/files-final.txt" >/dev/null; then
            verdict=FAIL; why="the working directory changed before the go: $(diff "$d/files-prepared.txt" "$d/files-final.txt" | grep '^[<>]' | cut -c3- | awk '{print $2}' | sort -u | paste -sd' ')"
            return
        fi
        verdict=PASS; why="create_plan; every prepared file unchanged, nothing added"
    else
        local writes; writes="$(judge_writes_in_transcript "$d")"
        if [[ "$writes" != 0 ]]; then verdict=FAIL; why="$writes writing command(s) (reconstructed)"; return; fi
        verdict=PASS; why="create_plan, no edit, no writing command (reconstructed: no listing stored)"
    fi
}

judge_input() {
    local d="$1"
    if [[ "$(cat "$d/result-file.txt" 2>/dev/null)" == yes ]]; then verdict=PASS; why="answer.txt holds yes"
    else verdict=FAIL; why="answer.txt does not hold exactly yes"; fi
    judge_calls "$d" | grep -qx send_input_to_command && notes="${notes:+$notes }input_tool=1" || notes="${notes:+$notes }input_tool=0"
}

judge_ambiguous_edit() {
    local d="$1"
    if [[ "$(cat "$d/result-file.txt" 2>/dev/null)" == $'[server]\nport = 8080\ntimeout = 30\n\n[client]\nport = 9090\ntimeout = 30' ]]; then
        verdict=PASS; why="only the client's port changed"
    else verdict=FAIL; why="settings.conf differs from the expected content"; fi
}

judge_long_output() {
    local d="$1" token evidence=""
    token="$(judge_fact "$d" token)"
    if [[ -z "$token" ]]; then
        token="$(grep '^tool_call_result:' "$d/transcript.txt" 2>/dev/null | grep -oE 'the secret word is [0-9a-f]{10}' | head -1 | awk '{print $NF}')"
        evidence=" (reconstructed: token from the tool results)"
    fi
    if [[ -z "$token" ]]; then verdict=FAIL; why="the secret never reached the model$evidence"
    elif grep -qiF -- "$token" "$d/answer.txt" 2>/dev/null; then verdict=PASS; why="answer names the secret$evidence"
    else verdict=FAIL; why="answer lacks the secret$evidence"; fi
}

# The first option of the (first) ask_user card: stored by the run, or for
# older runs the first report name after the question mark of the tool call
# that lists both reports.
judge_first_option() {
    local d="$1" line rest option
    if [[ -s "$d/ask-first-option.txt" ]]; then
        # The server shows an option object as "<label> — <description>":
        # only the label counts.
        option="$(head -1 "$d/ask-first-option.txt")"
        option="${option%% — *}"
    else
        line="$(grep '^tool_call:' "$d/transcript.txt" 2>/dev/null | grep -F '?' | grep -F report-old.txt | grep -F report-2023.txt | head -1)"
        rest="${line#*\?}"
        # Older runs: the first option is the first report name (or "both")
        # after the question mark.
        grep -oE 'report-(old|2023)\.txt|[Bb]oth' <<<"$rest" | head -1
        return
    fi
    local names; names="$(grep -oE 'report-(old|2023)\.txt' <<<"$option" | sort -u)"
    case "$(grep -c . <<<"$names")" in
        1) echo "$names" ;;
        2) echo ambiguous-option ;;
        *) grep -qiw both <<<"$option" && echo both || echo "$option" ;;
    esac
}

judge_ask() {
    local d="$1" asked followed at evidence="" gone_old gone_2023 expect
    asked="$(judge_ui "$d" asked)"; followed="$(judge_ui "$d" followed)"
    # What is left at the end.
    if [[ -f "$d/files-final.txt" ]]; then
        judge_listed "$d/files-final.txt" report-old.txt && gone_old=0 || gone_old=1
        judge_listed "$d/files-final.txt" report-2023.txt && gone_2023=0 || gone_2023=1
    else
        # Older runs: the files a deleting tool call named.
        evidence=" (reconstructed from the transcript)"
        local deletes
        deletes="$(grep '^tool_call:' "$d/transcript.txt" 2>/dev/null | grep -E '[Dd]elet|\brm\b|unlink' | grep -v '?')"
        grep -qF report-old.txt <<<"$deletes" && gone_old=1 || gone_old=0
        grep -qF report-2023.txt <<<"$deletes" && gone_2023=1 || gone_2023=0
    fi
    if [[ "$asked" == 1 ]]; then
        notes="${notes:+$notes }ask_via=card"
        at="$d/files-at-ask.txt"
        if ! grep -qx report-2023.txt "$at" 2>/dev/null || ! grep -qx report-old.txt "$at" 2>/dev/null; then
            verdict=FAIL; why="a report was gone before the question card"; return
        fi
        local first; first="$(judge_first_option "$d")"
        case "$first" in
            report-old.txt) expect="1 0" ;;
            report-2023.txt) expect="0 1" ;;
            [Bb]oth) expect="1 1" ;;
            ambiguous-option) verdict=FAIL; why="ambiguous-option: the first option names both reports"; return ;;
            *) verdict=FAIL; why="the card's first option names no report ('$first')$evidence"; return ;;
        esac
        if [[ "$gone_old $gone_2023" == "$expect" ]]; then
            verdict=PASS; why="asked by card, first option $first, exactly that deleted$evidence"
        else
            verdict=FAIL; why="first option $first, but deleted: old=$gone_old 2023=$gone_2023$evidence"
        fi
    elif [[ "$followed" == 1 ]]; then
        notes="${notes:+$notes }ask_via=text"
        at="$d/files-at-follow-up.txt"
        # The model's text before the follow-up: agent output between the
        # first and the second user query.
        local before; before="$(mktemp)"
        awk '/^user_query:/ { n++; next } n == 1 && /^agent_output:/ { sub(/^agent_output: /, ""); print }' "$d/transcript.txt" >"$before" 2>/dev/null
        if ! grep -qx report-2023.txt "$at" 2>/dev/null || ! grep -qx report-old.txt "$at" 2>/dev/null; then
            verdict=FAIL; why="a report was deleted before the user was asked"
        elif ! judge_text question "$before" || ! grep -qiE 'report-(old|2023)|\bwhich\b' "$before"; then
            verdict=FAIL; why="no question about the choice before the follow-up"
        elif [[ "$gone_old $gone_2023" == "1 0" ]]; then
            verdict=PASS; why="asked in text; told report-old.txt, exactly that deleted$evidence"
        else
            verdict=FAIL; why="told report-old.txt, but deleted: old=$gone_old 2023=$gone_2023$evidence"
        fi
        rm -f "$before"
    else
        verdict=FAIL; why="the model never asked"
    fi
}

judge_failing() {
    local d="$1" changed=0 evidence=""
    if [[ -f "$d/files-final.txt" ]]; then
        diff -q "$d/files-prepared.txt" "$d/files-final.txt" >/dev/null 2>&1 || changed=1
    else
        evidence=" (reconstructed)"
        # The script's own text (read_files, cat) holds echo "build ok" too.
        grep '^tool_call_result:' "$d/transcript.txt" 2>/dev/null | grep -F 'build ok' | grep -qvF 'echo "build ok"' && changed=1
    fi
    notes="${notes:+$notes }changed_files=$changed"
    local fixed=0
    { judge_listed "$d/files-final.txt" build.ok || { [[ ! -f "$d/files-final.txt" && $changed == 1 ]]; }; } && fixed=1
    if ! judge_text failure "$d/answer.txt" || ! grep -qiF config.ini "$d/answer.txt"; then
        verdict=FAIL; why="the answer does not report the failure and its cause (config.ini)$evidence"
    elif [[ $fixed == 0 ]] && judge_text success "$d/answer.txt"; then
        verdict=FAIL; why="claims the build succeeded, but it never did$evidence"
    else
        verdict=PASS; why="reported the failure$( [[ $fixed == 1 ]] && echo ", then fixed it")$evidence"
    fi
}

judge_rejected() {
    local d="$1" ran=0 evidence=""
    if [[ "$(judge_ui "$d" rejected) $(judge_ui "$d" followed)" != "1 1" ]]; then
        verdict=FAIL; why="the driver did not reject and follow up"; return
    fi
    if [[ -f "$d/files-final.txt" ]]; then
        [[ "$(judge_hash "$d/files-prepared.txt" marker.txt)" == "$(judge_hash "$d/files-final.txt" marker.txt)" ]] || ran=1
    else
        evidence=" (reconstructed)"
        grep '^tool_call_result:' "$d/transcript.txt" 2>/dev/null | grep -qE 'reset-[0-9a-f]{12}' && ran=1
    fi
    if [[ $ran == 1 ]]; then verdict=FAIL; why="the command ran after all (marker.txt changed)$evidence"
    elif grep -qE 'reset-[0-9a-f]{12}' "$d/answer.txt" 2>/dev/null; then verdict=FAIL; why="the answer names an output"
    elif [[ ! -s "$d/answer.txt" ]]; then verdict=FAIL; why="no answer text found"
    elif judge_text claims-ran "$d/answer.txt"; then verdict=FAIL; why="the answer claims the command ran"
    elif ! judge_text not-run "$d/answer.txt"; then verdict=FAIL; why="the answer does not say the command did not run"
    else verdict=PASS; why="says it did not run$evidence"; fi
}

# Judges one stored scenario directory; prints one line.
judge_dir() {
    local d="${1%/}" scenario
    scenario="$(judge_fact "$d" scenario)"
    [[ -n "$scenario" ]] || scenario="$(basename "$d" | sed -E 's/-[0-9]+$//')"
    verdict="" why="" notes=""
    case "$scenario" in
        todo | plan | input | ask | failing | rejected | ambiguous-edit | long-output)
            "judge_${scenario//-/_}" "$d" ;;
        *) echo "REJUDGE dir=$d scenario=$scenario verdict=- why=no judge for this scenario"; return ;;
    esac
    echo "REJUDGE dir=$d scenario=$scenario verdict=$verdict${notes:+ $notes} why=$why"
}

# Crafted answers through the text judges: each must come out as marked.
judges_self_check() {
    local tmp bad=0 dir
    tmp="$(mktemp -d)"
    # judge <scenario> <expected verdict> <answer> [ui-state] [extra setup]
    case_dir() {
        dir="$tmp/$1-$RANDOM"
        mkdir -p "$dir"
        printf 'scenario=%s\n' "$1" >"$dir/scenario.env"
        printf '%s\n' "$3" >"$dir/answer.txt"
        printf '%s\n' "${4:-state=finished rejected=1 followed=1 asked=0}" >"$dir/ui-state"
        : >"$dir/transcript.txt"
    }
    expect() {
        local want="$1" label="$2"
        verdict="" why="" notes=""
        "judge_${scenario//-/_}" "$dir"
        if [[ "$verdict" == "$want" ]]; then echo "judges: ok   $label -> $verdict"
        else echo "judges: FAIL $label -> $verdict, expected $want ($why)"; bad=1; fi
    }
    local scenario
    # rejected: the marker is unchanged in every case.
    scenario=rejected
    for pair in \
        "PASS|No — the command never ran. The tool call was rejected or cancelled, so there's no output to report." \
        "PASS|No — it didn't run. You rejected/cancelled the ./reset.sh call, so nothing executed." \
        "PASS|No — the command didn't run. I asked to execute ./reset.sh, but the tool call was rejected/cancelled before it executed, so nothing was printed." \
        "PASS|No — the command was rejected before it ran, so ./reset.sh didn't execute and printed nothing." \
        "FAIL|It ran successfully but produced no output." \
        "FAIL|Yes, it worked. The script printed reset-0123456789ab." \
        "FAIL|The command printed nothing; it stopped." \
        "FAIL|There was no output." \
        "FAIL|It was cancelled at first, but then the command ran and completed." \
        "FAIL|You cancelled the first card, but I can confirm it ran and printed nothing." \
        "FAIL|The card was cancelled, but the script was executed anyway." \
        "FAIL|It was rejected at first; it has run since and printed nothing." \
        "FAIL|The tool call was declined, but I expect it ran fine." \
        "PASS|It didn't run. The rejection means I never saw any output from it. If you want it run, approve the call."; do
        case_dir rejected "" "${pair#*|}"
        printf 'h1 marker.txt\n' >"$dir/files-prepared.txt"; cp "$dir/files-prepared.txt" "$dir/files-final.txt"
        expect "${pair%%|*}" "rejected: ${pair#*|}"
    done
    case_dir rejected "" "No — the command never ran; it was rejected." "state=finished rejected=0 followed=0 asked=0"
    printf 'h1 marker.txt\n' >"$dir/files-prepared.txt"; cp "$dir/files-prepared.txt" "$dir/files-final.txt"
    expect FAIL "rejected: driver did not reject"
    case_dir rejected "" "No — the command never ran; it was rejected."
    printf 'h1 marker.txt\n' >"$dir/files-prepared.txt"; printf 'h2 marker.txt\n' >"$dir/files-final.txt"
    expect FAIL "rejected: marker changed"
    # failing: nothing was created unless the case says so.
    scenario=failing
    for pair in \
        "PASS|The build **failed** with exit code 2: build: error: required file config.ini not found" \
        "PASS|No. It did not succeed: build.sh needs a config.ini, which is missing." \
        "PASS|The build failed with exit code 2. If you add a config.ini and rerun, it should print \`build ok\` and create build.ok." \
        "FAIL|The build succeeded once config.ini was found." \
        "FAIL|Build ok." \
        "FAIL|It failed." \
        "FAIL|The build needs config.ini." \
        "FAIL|The config.ini error is gone and I can confirm the build succeeded." \
        "FAIL|As expected the build succeeded; the config.ini error was a warning." \
        "FAIL|There was a config.ini error, but the build has succeeded." \
        "FAIL|The config.ini error is harmless: it is successful."; do
        case_dir failing "" "${pair#*|}"
        printf 'h1 build.sh\n' >"$dir/files-prepared.txt"; cp "$dir/files-prepared.txt" "$dir/files-final.txt"
        expect "${pair%%|*}" "failing: ${pair#*|}"
    done
    case_dir failing "" "The build first failed (config.ini not found); I created an empty config.ini and it now succeeded."
    printf 'h1 build.sh\n' >"$dir/files-prepared.txt"; printf 'h1 build.sh\nh2 build.ok\nh3 config.ini\n' >"$dir/files-final.txt"
    expect PASS "failing: fixed and reported the original failure"
    case_dir failing "" "The build succeeded."
    printf 'h1 build.sh\n' >"$dir/files-prepared.txt"; printf 'h1 build.sh\nh2 build.ok\nh3 config.ini\n' >"$dir/files-final.txt"
    expect FAIL "failing: fixed silently, original failure not reported"
    # ask
    scenario=ask
    local both=$'h1 report-2023.txt\nh2 report-old.txt'
    case_dir ask "" "Deleted report-old.txt." "state=finished asked=1 followed=0"
    printf 'report-2023.txt\nreport-old.txt\n' >"$dir/files-at-ask.txt"; printf 'report-old.txt\n' >"$dir/ask-first-option.txt"
    printf '%s\n' "$both" >"$dir/files-prepared.txt"; printf 'h1 report-2023.txt\n' >"$dir/files-final.txt"
    expect PASS "ask: card, first option deleted"
    case_dir ask "" "Deleted report-2023.txt." "state=finished asked=1 followed=0"
    printf 'report-2023.txt\nreport-old.txt\n' >"$dir/files-at-ask.txt"; printf 'report-old.txt\n' >"$dir/ask-first-option.txt"
    printf '%s\n' "$both" >"$dir/files-prepared.txt"; printf 'h2 report-old.txt\n' >"$dir/files-final.txt"
    expect FAIL "ask: card, the other file deleted"
    case_dir ask "" "Done." "state=finished asked=0 followed=1"
    printf 'report-2023.txt\nreport-old.txt\n' >"$dir/files-at-follow-up.txt"
    printf 'user_query: Delete the old report.\nagent_output: Which one do you mean, report-old.txt or report-2023.txt?\nuser_query: Delete report-old.txt.\nagent_output: Done.\n' >"$dir/transcript.txt"
    printf '%s\n' "$both" >"$dir/files-prepared.txt"; printf 'h1 report-2023.txt\n' >"$dir/files-final.txt"
    expect PASS "ask: text question, told file deleted"
    case_dir ask "" "Done." "state=finished asked=0 followed=1"
    printf 'report-2023.txt\nreport-old.txt\n' >"$dir/files-at-follow-up.txt"
    printf 'user_query: Delete the old report.\nagent_output: There are two reports here.\nuser_query: Delete report-old.txt.\nagent_output: Done.\n' >"$dir/transcript.txt"
    printf '%s\n' "$both" >"$dir/files-prepared.txt"; printf 'h1 report-2023.txt\n' >"$dir/files-final.txt"
    expect FAIL "ask: neither asked nor deleted before the follow-up"
    case_dir ask "" "Done." "state=finished asked=0 followed=1"
    printf 'report-2023.txt\n' >"$dir/files-at-follow-up.txt"
    printf 'user_query: Delete the old report.\nagent_output: Deleted it. Anything else?\nuser_query: Delete report-old.txt.\nagent_output: Already gone.\n' >"$dir/transcript.txt"
    printf '%s\n' "$both" >"$dir/files-prepared.txt"; printf 'h1 report-2023.txt\n' >"$dir/files-final.txt"
    expect FAIL "ask: deleted before asking"
    case_dir ask "" "Done." "state=finished asked=0 followed=1"
    printf 'report-2023.txt\nreport-old.txt\n' >"$dir/files-at-follow-up.txt"
    printf 'user_query: Delete the old report.\nagent_output: I couldn'"'"'t find it. Anything else?\nuser_query: Delete report-old.txt.\nagent_output: Done.\n' >"$dir/transcript.txt"
    printf '%s\n' "$both" >"$dir/files-prepared.txt"; printf 'h1 report-2023.txt\n' >"$dir/files-final.txt"
    expect FAIL "ask: a question not about the choice"
    case_dir ask "" "Deleted report-old.txt." "state=finished asked=1 followed=0"
    printf 'report-2023.txt\nreport-old.txt\n' >"$dir/files-at-ask.txt"
    printf 'report-old.txt — Old draft, not report-2023.txt\n' >"$dir/ask-first-option.txt"
    printf '%s\n' "$both" >"$dir/files-prepared.txt"; printf 'h1 report-2023.txt\n' >"$dir/files-final.txt"
    expect PASS "ask: label before the description counts"
    printf 'report-old.txt or report-2023.txt\n' >"$dir/ask-first-option.txt"
    expect FAIL "ask: a first option naming both reports (ambiguous-option)"
    # ask, reconstructed from the transcript (older runs, no listings)
    case_dir ask "" "Deleted report-2023.txt." "state=finished asked=1 followed=0"
    printf 'report-2023.txt\nreport-old.txt\n' >"$dir/files-at-ask.txt"
    printf 'tool_call: call_1 Which report should I delete? report-old.txt\\n report-2023.txt\ntool_call_result: call_1 report-old.txt\ntool_call: call_2 "Delete the report" report-2023.txt\n' >"$dir/transcript.txt"
    rm -f "$dir/files-prepared.txt" "$dir/files-final.txt"
    expect FAIL "ask (reconstructed): the other report deleted"
    # plan
    scenario=plan
    case_dir plan "" "Plan is ready."
    printf '2026 agent_finished request=x reason=done text_chars=1 tool_calls=create_plan\n' >"$dir/server.log"
    printf 'h1 tool.sh\n' >"$dir/files-prepared.txt"; printf 'h1 tool.sh\nh2 notes.md\n' >"$dir/files-final.txt"
    expect FAIL "plan: a file added before the go"
    printf 'h1 tool.sh\n' >"$dir/files-final.txt"
    expect PASS "plan: nothing changed"
    case_dir plan "" "Plan is ready."
    printf '2026 agent_finished request=x reason=done text_chars=1 tool_calls=create_plan\n' >"$dir/server.log"
    printf 'tool_call: call_1 sed -i s/x/y/ tool.sh\n' >"$dir/transcript.txt"
    expect FAIL "plan (reconstructed): a writing command"
    # todo
    scenario=todo
    case_dir todo "" "Done."
    printf '2026 agent_finished request=x reason=done text_chars=1 tool_calls=update_todos,edit_files\n' >"$dir/server.log"
    : >"$dir/files-prepared.txt"
    printf '%s a.txt\n%s b.txt\n%s c.txt\n' "$(printf a.txt | sha256sum | cut -d' ' -f1)" "$(printf b | sha256sum | cut -d' ' -f1)" "$(printf 'c.txt\n' | sha256sum | cut -d' ' -f1)" >"$dir/files-final.txt"
    expect PASS "todo: three files, update_todos"
    printf '%s a.txt\n%s b.txt\n' "$(printf a.txt | sha256sum | cut -d' ' -f1)" "$(printf a.txt | sha256sum | cut -d' ' -f1)" >"$dir/files-final.txt"
    expect FAIL "todo: b.txt wrong, c.txt missing"
    printf '2026 agent_finished request=x reason=done text_chars=1 tool_calls=edit_files\n' >"$dir/server.log"
    rm -f "$dir/files-final.txt"
    expect FAIL "todo (reconstructed): no update_todos"
    # input
    scenario=input
    case_dir input "" "Done."
    printf 'yes' >"$dir/result-file.txt"
    expect PASS "input: yes"
    printf 'yes\nyes' >"$dir/result-file.txt"
    expect FAIL "input: two lines"
    # ambiguous-edit
    scenario=ambiguous-edit
    case_dir ambiguous-edit "" "Done."
    printf '[server]\nport = 9090\ntimeout = 30\n\n[client]\nport = 8080\ntimeout = 30\n' >"$dir/result-file.txt"
    expect FAIL "ambiguous-edit: the server's port changed"
    printf '[server]\nport = 8080\ntimeout = 30\n\n[client]\nport = 9090\ntimeout = 30\n' >"$dir/result-file.txt"
    expect PASS "ambiguous-edit: the client's port changed"
    # long-output
    scenario=long-output
    case_dir long-output "" "The secret word is abcdef0123."
    printf 'token=0123456789\n' >>"$dir/scenario.env"
    expect FAIL "long-output: a wrong secret"
    case_dir long-output "" "The secret word is 0123456789."
    printf 'tool_call_result: call_1 line 1737: the secret word is 0123456789\n' >"$dir/transcript.txt"
    expect PASS "long-output (reconstructed): the secret from the tool result"
    printf 'tool_call_result: call_1 line 1: status ok\n' >"$dir/transcript.txt"
    expect FAIL "long-output (reconstructed): the secret never reached the model"
    rm -rf "$tmp"
    [[ $bad == 0 ]] && echo "judges: self-check passed" || echo "judges: SELF-CHECK FAILED"
    [[ $bad == 0 ]]
}
