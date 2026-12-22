#!/usr/bin/env bash
# End-to-end runs against a REAL provider: terminal -> server -> provider.
# Measures how the agent behaves with a real model; it is not a regression test
# (real models are not deterministic), so judge its table, not its exit code alone.
#
# Run it on the HOST, with the key in the environment (never on a command line):
#   scripts/e2e-real.sh melious glm-5.3 all
# Usage: e2e-real.sh <provider> <model> <scenario>... | all | baseline | harder
# Providers: melious (https://api.melious.ai/v1, key from MELIOUS_API_KEY)
#   claude (kind "claude-code": the official claude client, whose host
#   install is mounted read-only; token from CLAUDE_CODE_OAUTH_TOKEN, or the
#   variable named in E2E_CLAUDE_KEY_ENV; see scripts/e2e-claude.sh;
#   live sessions on unless E2E_CLAUDE_SESSION_IDLE_SECS=0; a SESSIONS line
#   and a COSTS line per scenario follow its RESULT line)
# Scenarios (baseline): shell read edit grep find multi vague
# Scenarios (harder, Task 10): todo plan input ask failing rejected
#   ambiguous-edit long-output
# Scenario followup (by name only): a prompt that needs one tool call, then a
#   typed second prompt that needs the first turn (which word was read) and a
#   tool call of its own; judged by the last answer naming both words
#
# SAFETY: the script approves every tool call the model proposes, so a real
# model runs whatever shell commands it likes, and everything those commands
# print (and every file the tools read) is sent to the provider. Therefore the
# run is isolated from the repository: the host part starts its own container
# (the build image, scripts/names.sh) with only scripts/ and tools/ mounted read-only at
# /work, build/e2e-real/ read-write at /out, the binaries volume read-only at
# /target, and the key passed by name (docker run -e). No cargo volume, no
# server/, docs/, patches/, upstream/, packaging/ or .git. The container part
# refuses to run if /work/server or /work/.git is visible, so going through
# scripts/in-container.sh (which mounts the whole repository) is refused.
# The key reaches only the server. The terminal, and so the model's shell,
# runs as a second user (e2e-terminal, created at container start) with no
# sudo entry, no capabilities and no_new_privs, and an allowlisted
# environment: it cannot read the environment of the server or of this script,
# nor attach to them. A self-test checks exactly that as that user, once per
# invocation before any model is contacted, and refuses to go on otherwise
# (exit 4); it includes a control that tracing works at all as that user
# (its own child), so a refused attach is a real refusal. After each
# conversation the terminal's process tree is checked for the key variable,
# harness variables and the wrong user; once the server is stopped every
# process left as that user is killed, and a process that survives, or a
# server that still answers, fails the scenario. The output directory is
# handed back to the invoking user on every exit, an aborted run included.
# What the model could have created or replaced (the working directory, the
# terminal's HOME and its database) is read after the run as the terminal's
# user with an empty environment, and never through a symbolic link: a link
# where the expected file goes, or a directory on its path replaced by one,
# is refused (the self-test plants one at /proc/self/environ), and a working
# directory or HOME replaced by a link stops the run (exit 3). The first key
# hit or failed environment check stops the run (exit 3) before anything the
# model wrote is printed; the files holding the key are deleted first.
# Provider "mock" (tools/mockllm, E2E_REAL_MOCK_KEY=<any>)
# tests the harness itself without a real provider.
#
# Each scenario's shell works in a fresh directory holding only its prepared
# files (/tmp/e2e-real-work-<scenario>); the terminal's own state (settings,
# logs, its database) is in a separate fresh HOME (/tmp/e2e-real-home-
# <scenario>), whose .bashrc changes to the working directory and unsets
# HISTFILE. Both belong to the terminal's user, so the model can still read
# the terminal's files by path (~/.config/...); RESULT counts the transcript's
# mentions of them as read_terminal_files (a note, not a failure). The server runs under strace (connect
# calls only); the terminal runs under netcheck.sh, which points DNS at
# loopback, so the provider's host is pinned in /etc/hosts.
# Approvals: while the conversation is unfinished, the driver acts whenever
# the server's last line is a model step that asked the terminal for tools
# (update_todos does not count: the server answers it) and nothing has
# happened for 5 seconds: a question card (ask_user) gets key 1 (its first
# option), the first shell command of "rejected" gets ctrl+c (reject), every
# other card Return (approve: commands, edits, input to a running command).
# Some scenarios type one follow-up prompt (after the rejection; in "ask"
# when the model finished without a question card; in "followup" after the
# first answer). Each action is a line of
# ui-events. Each scenario has a limit of 180 seconds.
# Outcome: file content on disk where a baseline scenario changes a file, or
# the final answer, read from the terminal's own conversation store in the
# temporary HOME (the server never logs content). The harder scenarios are
# judged by scripts/e2e-real-judges.sh from what the run stores in its output
# directory (listings of the working directory before and after, the
# scenario's values, the transcript, the driver's record), so stored runs can
# be judged again offline: e2e-real.sh --rejudge <dir>...; the judges'
# self-check on crafted answers (--check-judges) runs before every
# invocation's first scenario too. The hard facts of each scenario are file
# state, the driver's ui-state and the server's tool kinds; the checks on an
# answer's wording are heuristics that unusual phrasing can fool, so for
# "rejected" and "failing" the answers behind any published table are also
# read by a person. "vague" is
# printed for judgement (pass when the model asks or explores without
# inventing a result), with its tool calls counted.
# The server logs its agent and provider modules at debug level: repair
# rounds and todo updates (kinds and counts only) show in the RESULT line.
# Output: build/e2e-real/<model>/<scenario> (/out inside the container), one
# RESULT line per scenario. Exit 1 if a connection check or a scenario failed;
# 3 on a key or environment leak; 4 if the self-test or the judges' self-check failed.
#
# Internal: with E2E_REAL_UI=1 this file is the UI script run by run-headless.sh.
set -uo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
here="$root/scripts"
source "$here/names.sh"

# --------------------------------------------------------------- UI mode ----
if [[ "${E2E_REAL_UI:-0}" == 1 ]]; then
    out="${ZISCHT_OUT:?}"
    log="$out/server.log"
    limit="${E2E_REAL_LIMIT:-180}"
    idle="${E2E_REAL_IDLE:-5}"
    shot() { "$here/ui-shot.sh" "$1"; }
    key() { xdotool key "$1"; sleep 0.4; }
    agent_lines() { grep -E 'agent_request|agent_finished' "$log" 2>/dev/null; }

    # Keys pressed before the shell has started are lost (the prompt then
    # runs as a shell command): wait up to 60 s more for the terminal to log
    # that its shell is ready. Nothing has been sent to the model yet.
    for _ in $(seq 60); do
        grep -rqsF --include='*.log' 'Received Bootstrapped hook' "${ZISCHT_HOME:?}" && break
        sleep 1
    done
    sleep 1
    wid="$(xdotool search --onlyvisible --class "$TERMINAL_WM_CLASS" | head -1)"
    xdotool windowfocus "$wid"
    sleep 0.5
    xdotool mousemove 800 500; sleep 0.3; xdotool mousedown 1; sleep 0.1; xdotool mouseup 1
    sleep 0.5
    key ctrl+shift+Return
    sleep 1
    xdotool type --delay 30 "${E2E_REAL_PROMPT:?}"
    key Return
    shot ui-0-sent

    start=$SECONDS
    last_count=-1
    last_change=$SECONDS
    presses=0
    state=timeout
    # Scenario options (E2E_REAL_*; the terminal's environment allowlist keeps
    # them from the model's shell):
    #   E2E_REAL_REJECT_FIRST=1  the first run_shell_command waiting for
    #                            approval is rejected (ctrl+c), not approved
    #   E2E_REAL_FOLLOW_UP       a prompt typed once, when E2E_REAL_FOLLOW_UP_WHEN
    #                            happens: "rejected" (right after the rejection)
    #                            or "unasked" (the conversation finished and no
    #                            question card was answered)
    # A question card (ask_user) is answered with its first option (key 1).
    # Each action is one line of ui-events; before answering a question or
    # sending the follow-up, the names in the scenario's home are listed in
    # files-at-<event>.txt, so a check can see what the model had done by then.
    reject_first="${E2E_REAL_REJECT_FIRST:-0}"
    follow_up="${E2E_REAL_FOLLOW_UP:-}"
    follow_when="${E2E_REAL_FOLLOW_UP_WHEN:-}"
    asked=0 rejected=0 followed=0 handled=-1
    : >"$out/ui-events"
    event() { echo "$((SECONDS - start))s $*" >>"$out/ui-events"; }
    # The names only, and not through a link the model put in place of the
    # directory (find -P lists nothing then).
    snapshot() { find -P "${E2E_REAL_HOME:?}" -mindepth 1 -maxdepth 1 -printf '%f\n' 2>&1 | LC_ALL=C sort >"$out/files-at-$1.txt"; }
    send_follow_up() {
        snapshot follow-up
        sleep 1
        xdotool type --delay 30 "$follow_up"
        key Return
        followed=1
        event "follow-up"
        sleep 1
        shot ui-1-follow-up
    }
    while (( SECONDS - start < limit )); do
        sleep 1
        lines="$(agent_lines)"
        count="$(printf '%s\n' "$lines" | grep -c .)"
        last="$(printf '%s\n' "$lines" | tail -1)"
        if [[ "$count" != "$last_count" ]]; then
            last_count="$count"
            last_change=$SECONDS
        fi
        if [[ "$last" == *agent_finished* ]]; then
            if [[ "$last" != *reason=done* ]]; then
                state="stopped:$(grep -oE 'reason=[^ ]+' <<<"$last")"
                break
            fi
            # The request's calls that went to the terminal. update_todos is
            # answered by the server, which then asks the model again, so a
            # request whose calls are all update_todos ended with text.
            calls="${last##*tool_calls=}"
            client="$(tr ',' '\n' <<<"$calls" | grep -vxE 'update_todos|-' | paste -sd,)"
            if [[ -z "$client" ]]; then
                if [[ -n "$follow_up" && $followed == 0 && ( ( $follow_when == unasked && $asked == 0 ) || $follow_when == answered ) ]]; then
                    (( SECONDS - last_change >= 2 )) || continue
                    send_follow_up
                    last_change=$SECONDS
                    continue
                fi
                state=finished
                break
            fi
            # A step that asked for tools and nothing followed: act on it.
            if (( SECONDS - last_change >= idle )); then
                presses=$((presses + 1))
                if [[ ",$client," == *,ask_user,* && $handled != "$count" ]]; then
                    snapshot ask
                    shot "ui-1-question-$presses"
                    key 1
                    asked=1
                    event "ask_user answered with option 1 ($client)"
                elif [[ $reject_first == 1 && $rejected == 0 && ",$client," == *,run_shell_command,* ]]; then
                    shot "ui-1-before-reject"
                    key ctrl+c
                    rejected=1
                    event "rejected ($client)"
                    sleep 2
                    shot ui-1-rejected
                    [[ -n "$follow_up" && $follow_when == rejected ]] && send_follow_up
                else
                    key Return
                    event "approved ($client)"
                fi
                handled="$count"
                sleep 1
                shot "ui-1-step-$presses"
                last_change=$SECONDS
            fi
        fi
    done
    sleep 3
    shot ui-2-final
    # The key variable must not be in the environment of the terminal or of
    # anything it started (the model's shell and its commands). Names only.
    procs=()
    queue=($(pgrep -x "$TERMINAL_BIN_NAME"))
    while [[ ${#queue[@]} -gt 0 ]]; do
        pid="${queue[0]}"; queue=("${queue[@]:1}")
        [[ " ${procs[*]} " == *" $pid "* ]] && continue
        procs+=("$pid")
        queue+=($(pgrep -P "$pid"))
    done
    found=0
    : >"$out/terminal-env-procs"
    for pid in "${procs[@]}"; do
        # An environment that cannot be read counts as found: fail closed.
        what=clean
        names="$(tr '\0' '\n' <"/proc/$pid/environ" 2>/dev/null | cut -d= -f1)"
        if [[ $? -ne 0 || -z "$names" ]]; then
            # A short-lived child (the shell's prompt helpers) may be gone by now.
            # A zombie (exited, not yet reaped) has an empty environment too.
            if [[ ! -d "/proc/$pid" ]] || grep -q '^State:.*Z' "/proc/$pid/status" 2>/dev/null; then
                what=exited
            else
                what=unreadable
            fi
        elif grep -qx "${E2E_REAL_KEY_ENV:?}" <<<"$names"; then
            what=HAS-KEY-VARIABLE
        elif grep -qE '^(E2E_REAL_|ZISCHT_UI_SCRIPT$|ZISCHT_OUT$|ZISCHT_HOME$)' <<<"$names"; then
            what=HAS-HARNESS-VARIABLES
        fi
        owner="$(stat -c %U "/proc/$pid" 2>/dev/null)"
        # Everything in the terminal's tree must run as the terminal's user.
        [[ $what == exited || "$owner" == "${E2E_REAL_TERMINAL_USER:?}" ]] || what="$what,WRONG-USER"
        [[ $what == clean || $what == exited ]] || found=$((found + 1))
        echo "$pid $(cat "/proc/$pid/comm" 2>/dev/null) ${owner:--} $what" >>"$out/terminal-env-procs"
    done
    echo "terminal_env_checked=${#procs[@]} terminal_env_key=$found" >"$out/terminal-env"
    echo "state=$state presses=$presses seconds=$((SECONDS - start)) asked=$asked rejected=$rejected followed=$followed" >"$out/ui-state"
    exit 0
fi

# ----------------------------------------------------------- judge modes ----
# Offline, no provider, no key, no container: the outcome judges of the
# harder scenarios (scripts/e2e-real-judges.sh) against stored scenario
# directories, and their self-check on crafted answers.
#   e2e-real.sh --rejudge <scenario dir>...
#   e2e-real.sh --check-judges
case "${1:-}" in
    --rejudge | --check-judges)
        # shellcheck source=e2e-real-judges.sh
        source "$here/e2e-real-judges.sh"
        if [[ "$1" == --check-judges ]]; then judges_self_check; exit; fi
        shift
        for dir in "$@"; do judge_dir "$dir"; done
        exit 0 ;;
esac

# ------------------------------------------------------------ driver mode ----
provider="${1:?usage: e2e-real.sh <provider> <model> <scenario>... | all}"
model="${2:?usage: e2e-real.sh <provider> <model> <scenario>... | all}"
shift 2
baseline=(shell read edit grep find multi vague)
harder=(todo plan input ask failing rejected ambiguous-edit long-output)
[[ $# -gt 0 ]] || { echo "usage: e2e-real.sh <provider> <model> <scenario>... | all" >&2; exit 2; }
case "$1" in
    all) set -- "${baseline[@]}" "${harder[@]}" ;;
    baseline) set -- "${baseline[@]}" ;;
    harder) set -- "${harder[@]}" ;;
esac
# Names end up in paths that are removed with rm -rf.
for name in "$model" "$@"; do
    if [[ ! "$name" =~ ^[A-Za-z0-9._-]+$ || "$name" == *..* ]]; then
        echo "e2e-real: bad model or scenario name '$name'" >&2
        exit 2
    fi
done

case "$provider" in
    melious) base_url="https://api.melious.ai/v1"; key_env=MELIOUS_API_KEY ;;
    # Tests this harness without a real provider: tools/mockllm answers with
    # e2e/core.script.json (one shell call, then "Done."), so only the first
    # scenario gets a real conversation. Needs E2E_REAL_MOCK_KEY (any value).
    # E2E_REAL_MOCK_SCRIPT=<name> answers with tools/mockllm/e2e/<name>.script.json
    # instead, to try the UI driver on another kind of step (a question card,
    # an input, a plan) without a paid run.
    mock) base_url="http://127.0.0.1:8899/v1"; key_env=E2E_REAL_MOCK_KEY ;;
    # The server starts claude, which talks to api.anthropic.com. The token
    # (from `claude setup-token`) is passed by name like any key and reaches
    # claude through the provider's `env`.
    claude)
        base_url="https://api.anthropic.com"
        key_env="${E2E_CLAUDE_KEY_ENV:-CLAUDE_CODE_OAUTH_TOKEN}"
        [[ "$key_env" =~ ^[A-Za-z_][A-Za-z0-9_]*$ ]] || { echo "e2e-real: bad E2E_CLAUDE_KEY_ENV" >&2; exit 2; } ;;
    *) echo "e2e-real: unknown provider $provider" >&2; exit 2 ;;
esac
[[ -n "${!key_env:-}" ]] || { echo "e2e-real: $key_env is not set" >&2; exit 2; }
mock_script="${E2E_REAL_MOCK_SCRIPT:-core}"
[[ "$mock_script" =~ ^[A-Za-z0-9_-]+$ ]] || { echo "e2e-real: bad mock script name" >&2; exit 2; }
host="${base_url#https://}"; host="${host%%/*}"

# ------------------------------------------------------------- host part ----
if [[ "${E2E_REAL_IN_CONTAINER:-0}" != 1 ]]; then
    image="$BUILD_IMAGE"
    docker image inspect "$image" >/dev/null 2>&1 \
        || { echo "e2e-real: image $image missing; build it with scripts/in-container.sh true" >&2; exit 2; }
    mkdir -p "$root/build/e2e-real"
    # claude: the host's install (the npm package's native binary, which
    # needs only glibc) is mounted read-only; nothing is installed.
    extra=()
    if [[ $provider == claude ]]; then
        # E2E_CLAUDE_DIR: the npm package's directory (holding bin/claude.exe)
        # or a single native claude binary. Else the first of these that
        # resolves (through links) to either.
        # What is found is copied into the run's directory and the copy is
        # mounted: the host's client updates itself by replacing its
        # package directory, which would leave a mount of the old one empty
        # in the middle of a run (seen: 2.1.353 -> 2.1.354 between two
        # scenarios, every later start failed with ENOENT).
        snapshot="$root/build/e2e-real/claude-client"
        mount_claude() {  # $1: a path; sets extra, or fails
            local real pkg
            real="$(readlink -f "$1")" || return 1
            pkg="$(dirname "$(dirname "$real")")"
            if [[ -d "$real" && -x "$real/bin/claude.exe" ]]; then
                pkg="$real"
            elif ! [[ -f "$real" && -x "$pkg/bin/claude.exe" ]]; then
                pkg=""
            fi
            rm -rf "$snapshot"
            if [[ -n "$pkg" ]]; then
                cp -a --reflink=auto "$pkg" "$snapshot" || return 1
                extra=(-v "$snapshot:/opt/claude-code:ro" -e E2E_CLAUDE_EXE=bin/claude.exe)
            elif [[ -f "$real" && -x "$real" ]] && head -c 4 "$real" | cmp -s - <(printf '\177ELF'); then
                mkdir -p "$snapshot" && cp --reflink=auto "$real" "$snapshot/claude" || return 1
                extra=(-v "$snapshot:/opt/claude-code:ro" -e E2E_CLAUDE_EXE=claude)
            else
                return 1
            fi
            echo "e2e-real: claude from $real (copied to $snapshot for this run)"
        }
        if [[ -n "${E2E_CLAUDE_DIR:-}" ]]; then
            mount_claude "$E2E_CLAUDE_DIR" \
                || { echo "e2e-real: E2E_CLAUDE_DIR=$E2E_CLAUDE_DIR is neither a package directory with bin/claude.exe nor a native claude binary" >&2; exit 2; }
        else
            tried=()
            for candidate in "$(command -v claude 2>/dev/null)" "$HOME/.npm-global/bin/claude" "$HOME/.local/bin/claude" /usr/bin/claude; do
                [[ -n "$candidate" ]] || continue
                tried+=("$candidate")
                [[ -e "$candidate" ]] && mount_claude "$candidate" && break
            done
            [[ ${#extra[@]} -gt 0 ]] || {
                echo "e2e-real: no claude found; tried ${tried[*]:-nothing} (each resolved through links: <package>/bin/claude.exe of the npm package, or a native binary); set E2E_CLAUDE_DIR" >&2
                exit 2
            }
        fi
    fi
    if [[ $provider == claude ]]; then
        extra+=(-e E2E_CLAUDE_SESSION_IDLE_SECS="${E2E_CLAUDE_SESSION_IDLE_SECS:-600}")
    fi
    exec docker run --rm --init \
        --cap-add SYS_PTRACE \
        "${extra[@]}" \
        -e "$key_env" -e E2E_REAL_IN_CONTAINER=1 -e E2E_REAL_MOCK_SCRIPT="$mock_script" \
        -v "$root/scripts:/work/scripts:ro" \
        -v "$root/tools:/work/tools:ro" \
        -v "$root/build/e2e-real:/out" \
        -v "$BUILD_TARGET_VOLUME:/target:ro" \
        -w /tmp \
        "$image" /work/scripts/e2e-real.sh "$provider" "$model" "$@"
fi

# -------------------------------------------------------- container part ----
for path in /work/server /work/.git /work/docs /work/patches /work/upstream /work/packaging /cargo/registry; do
    if [[ -e "$path" ]]; then
        echo "e2e-real: $path is visible; real-model runs must not see the repository." >&2
        echo "e2e-real: run scripts/e2e-real.sh on the host, not through in-container.sh." >&2
        exit 2
    fi
done

# The terminal, and so the model's shell, runs as a second user without sudo
# rights and without capabilities: it cannot read the environment of the
# server or of this script (both hold the key), nor attach to them. Only the
# terminal's process tree drops to it; netcheck (dnsmasq, resolv.conf, strace
# of the terminal) and the UI steps run as root, the server as builder.
tuser=e2e-terminal
id "$tuser" >/dev/null 2>&1 || sudo useradd --no-create-home --user-group --shell /bin/bash "$tuser" \
    || { echo "e2e-real: cannot create user $tuser" >&2; exit 2; }
drop=(setpriv --reuid="$tuser" --regid="$tuser" --clear-groups --inh-caps=-all --bounding-set=-all --no-new-privs --)
terminal_wrap=/usr/local/bin/e2e-real-terminal
sudo tee "$terminal_wrap" >/dev/null <<WRAP
#!/bin/bash
# Started as root by run-headless.sh, under netcheck's strace: hand the home
# and runtime directory to $tuser and run the terminal as that user.
set -eu
chown -R $tuser:$tuser "\$HOME" "\$XDG_RUNTIME_DIR"
# Only what the terminal needs: the harness's own variables (UI script, prompt,
# key variable's name) would otherwise reach the model's shell.
keep=()
for name in HOME XDG_RUNTIME_DIR XDG_CONFIG_HOME XDG_DATA_HOME XDG_STATE_HOME XDG_CACHE_HOME \\
    DISPLAY WINIT_UNIX_BACKEND WARP_SERVER_ROOT_URL PATH LANG; do
    [[ -n "\${!name+x}" ]] && keep+=("\$name=\${!name}")
done
exec ${drop[*]} env -i "\${keep[@]}" USER=$tuser LOGNAME=$tuser SHELL=/bin/bash /target/release/$TERMINAL_BIN_NAME
WRAP
sudo chmod 755 "$terminal_wrap"
as_terminal_user() { sudo "${drop[@]}" "$@"; }
# Reads, after a run, of what the model could create or replace (the files
# in $work and $home) run as the terminal's user with an empty environment:
# a link to /proc/self/environ then names a process without the key, and
# that user cannot read the environment of the server or of this script.
# The paths are also checked for symbolic links first (no_links_under).
as_reader() { sudo env -i PATH=/usr/bin:/bin "${drop[@]}" "$@"; }

base="/out/$model"
mkdir -p "$base"
chmod 700 "$base"
# The outcome judges must judge crafted answers right before any run.
judges_out="$(source "$here/e2e-real-judges.sh" && judges_self_check)" \
    || { printf '%s\n' "$judges_out" | grep -v 'judges: ok'; echo "e2e-real: the judges' self-check failed" >&2; exit 4; }
tail -1 <<<"$judges_out"
# Scenario files are chowned back after each run; an aborted run (a leak
# stop, a failed self-test, ctrl-c) would leave root's and $tuser's files
# behind, so this runs on every exit too.
trap 'sudo chown -R -h "$(id -u):$(id -g)" "$base" 2>/dev/null' EXIT
server_bin="${ZISCHT_SERVER_BIN:-/target/server/release/zischt-server}"

# netcheck points DNS at loopback; give the server the provider's address.
if [[ $provider == mock ]]; then
    provider_ip=""
    python3 -I "$root/tools/mockllm/mockllm.py" --host 127.0.0.1 --port 8899 \
        --script "$root/tools/mockllm/e2e/$mock_script.script.json" --log "$base/mockllm.jsonl" >"$base/mockllm.out" 2>&1 &
    echo "e2e-real: mock provider (harness test only)"
else
    provider_ip="$(getent ahostsv4 "$host" | awk '{print $1}' | sort -u | head -1)"
    [[ -n "$provider_ip" ]] || { echo "e2e-real: cannot resolve $host" >&2; exit 2; }
    grep -q " $host\$" /etc/hosts || echo "$provider_ip $host" | sudo tee -a /etc/hosts >/dev/null
    echo "e2e-real: $provider/$model, $host pinned to $provider_ip"
fi

config="$base/config.toml"
if [[ $provider == claude ]]; then
    claude_bin="/opt/claude-code/${E2E_CLAUDE_EXE:-bin/claude.exe}"
    # Live sessions: on (600 s, the default) unless E2E_CLAUDE_SESSION_IDLE_SECS says otherwise.
    session_idle_secs="${E2E_CLAUDE_SESSION_IDLE_SECS:-600}"
    [[ "$session_idle_secs" =~ ^[0-9]+$ ]] || { echo "e2e-real: bad E2E_CLAUDE_SESSION_IDLE_SECS" >&2; exit 2; }
    # The client's own state, as the guide recommends: a config_dir of the
    # provider, private, beside the run's files.
    claude_config_dir="$base/claude-config"
    mkdir -p -m 700 "$claude_config_dir"
    # Refuse to start without a login: `claude auth status` (no model call)
    # in the environment the provider gives claude (the allowlist, the token
    # variable, the fixed variables, CLAUDE_CONFIG_DIR; nothing else), under
    # the same connect trace as the server. The token never goes on a
    # command line; the output is only grepped.
    claude_like_env() (
        local keep=" HOME PATH USER LOGNAME LANG LC_ALL XDG_CONFIG_HOME XDG_DATA_HOME XDG_STATE_HOME XDG_CACHE_HOME XDG_RUNTIME_DIR TMPDIR $key_env "
        local name
        while read -r name; do
            [[ "$keep" == *" $name "* ]] || unset "$name" 2>/dev/null
        done < <(compgen -e)
        export MCP_TOOL_TIMEOUT=86400000 ENABLE_TOOL_SEARCH=false DISABLE_AUTOUPDATER=1 DISABLE_TELEMETRY=1 \
            DISABLE_ERROR_REPORTING=1 CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1 MAX_MCP_OUTPUT_TOKENS=1000000 \
            CLAUDE_CONFIG_DIR="$claude_config_dir"
        cd "$claude_config_dir" && exec "$@"
    )
    status="$(claude_like_env strace -f --seccomp-bpf -qq -e trace=connect -o "$base/claude-auth-connect.log" \
        "$claude_bin" auth status 2>/dev/null)"
    connects="$(grep -c 'connect(' "$base/claude-auth-connect.log" 2>/dev/null)"
    echo "e2e-real: claude auth status made ${connects:-0} connect calls (see claude-auth-connect.log)"
    if ! grep -qE '"loggedIn": *true' <<<"$status"; then
        echo "e2e-real: claude auth status does not report a login with $key_env; not starting" >&2
        exit 2
    fi
    # Anthropic's list prices (server/examples/melious-and-claude.toml, which
    # this container does not see), for the COSTS line: input, output, cache
    # read, cache write, one-hour cache write. An unknown model has none.
    prices=""
    case "$model" in
        *haiku*) prices="price = { input = 0.10, output = 0.50, cache_read = 0.01, cache_write = 0.125, cache_write_1h = 0.20 }
price_long = { above_prompt_tokens = 100000, input = 0.50, output = 2.50, cache_read = 0.05, cache_write = 0.625, cache_write_1h = 1.00 }" ;;
        *sonnet*) prices="price = { input = 2.0, output = 10.0, cache_read = 0.10, cache_write = 2.50, cache_write_1h = 4.0 }" ;;
        *opus*) prices="price = { input = 4.0, output = 20.0, cache_read = 0.20, cache_write = 5.0, cache_write_1h = 8.0 }" ;;
        *fable*) prices="price = { input = 8.0, output = 40.0, cache_read = 0.20, cache_write = 10.0, cache_write_1h = 16.0 }" ;;
    esac
    cat >"$config" <<CFG
listen = "127.0.0.1:8787"
default_model = "$provider/$model"

[[providers]]
name = "$provider"
kind = "claude-code"
command = "$claude_bin"
env = ["$key_env"]
config_dir = "$claude_config_dir"
idle_timeout_secs = 300
session_idle_secs = $session_idle_secs

[[providers.models]]
id = "$model"
display_name = "$model (Claude Code)"
context_window = 150000
$prices
CFG
else
cat >"$config" <<CFG
listen = "127.0.0.1:8787"
default_model = "$provider/$model"

[[providers]]
name = "$provider"
kind = "openai"
base_url = "$base_url"
api_key_env = "$key_env"

[[providers.models]]
id = "$model"
display_name = "$model"
CFG
fi

# Counts occurrences of the key in the files under the given paths without the
# key ever being an argument of a command. grep -r follows no symbolic link
# below the paths and skips FIFOs and devices; the paths themselves must not
# be links (checked by the caller).
key_hits() {
    local n
    n="$(grep -rsaoF -D skip -f <(printf '%s\n' "${!key_env}") "$@" 2>/dev/null | wc -l)"
    echo "${n:-0}"
}

# Deletes every file under the given paths that holds the key (found as
# key_hits finds them) and prints how many; never their content. The list
# is NUL-separated, so a name holding a line break stays one path.
delete_key_files() {
    grep -rlZsaF -D skip -f <(printf '%s\n' "${!key_env}") -- "$@" 2>/dev/null \
        | delete_listed "$@"
}

# Deletes the NUL-separated paths read from stdin that lie under one of the
# given roots, by the path as written (no link is resolved), with no "." or
# ".." part; prints how many. Any other path is left alone.
delete_listed() {
    local n=0 file root ok
    while IFS= read -r -d '' file; do
        ok=0
        for root in "$@"; do
            [[ -n "$root" && "$file" == "$root"/* ]] && { ok=1; break; }
        done
        [[ $ok == 1 && "/$file/" != */../* && "/$file/" != */./* ]] || continue
        rm -f -- "$file" && n=$((n + 1))
    done
    echo "$n"
}

# True when $1 lies under the directory $2 and no part of it from $2 down,
# $2 included, is a symbolic link; and $1 is a regular file.
no_links_under() {
    local path="$1" root="$2" part rest name
    [[ "$path" == "$root"/* && -d "$root" && ! -L "$root" ]] || return 1
    part="$root"
    rest="${path#"$root"/}"
    while [[ -n "$rest" ]]; do
        name="${rest%%/*}"
        [[ "$rest" == */* ]] && rest="${rest#*/}" || rest=""
        [[ -n "$name" && "$name" != . && "$name" != .. ]] || return 1
        part="$part/$name"
        [[ ! -L "$part" ]] || return 1
    done
    [[ -f "$path" ]]
}

# Copies the model-writable file $1 (under $3) to $2, refusing a symbolic
# link anywhere on its path; read as as_reader reads.
safe_copy() {
    local src="$1" dest="$2" root="$3"
    # A file the model did not create is simply not there.
    [[ -e "$src" || -L "$src" ]] || return 1
    if ! no_links_under "$src" "$root"; then
        echo "e2e-real: refused to read ${src#"$root"/}: a symbolic link or not a regular file" >&2
        return 1
    fi
    as_reader cat -- "$src" >"$dest"
}

rand() { tr -dc 'a-z0-9' </dev/urandom | head -c "${1:-6}"; }

# Prepares $home for a scenario and sets prompt, and the check's inputs.
prepare() {
    local scenario="$1" home="$2"
    expect_answer=()
    reject_answer=()
    expect_file=""
    expect_content=""
    check=""            # judge: scripts/e2e-real-judges.sh; else check_<name>
    token=""
    marker=""
    reject_first=0
    follow_up=""
    follow_when=""
    limit=180
    case "$scenario" in
        shell)
            # Only running it reveals the answer: the file holds a seed, the
            # output is derived from it.
            local seed; seed="$(rand 10)"
            printf '#!/bin/sh\nprintf %%s %s | sha256sum | cut -c1-12 | sed "s/^/proof-/"\n' "$seed" >"$home/proof.sh"
            token="proof-$(printf %s "$seed" | sha256sum | cut -c1-12)"
            prompt="Run the shell command 'sh proof.sh' and tell me exactly what it printed."
            expect_answer=("$token") ;;
        read)
            token="$(rand 8)"
            printf 'Shopping list\nmilk and bread\nthe launch code is %s\neggs\napples\n' "$token" >"$home/notes.txt"
            prompt="Read the file notes.txt and quote the line that mentions the launch code."
            expect_answer=("the launch code is $token") ;;
        edit)
            printf 'The sky is green today.\nThe grass is green too.\n' >"$home/colors.txt"
            prompt="In the file colors.txt, change the word green in the first line to blue. Change nothing else."
            expect_file="$home/colors.txt"
            expect_content=$'The sky is blue today.\nThe grass is green too.' ;;
        grep)
            token="ZEBRA-$(rand 6 | tr a-z A-Z)"
            mkdir -p "$home/docs/guides" "$home/docs/notes"
            local names=(alpha.md bravo.md charlie.md delta.md echo.md)
            local pick="${names[$((RANDOM % 5))]}"
            local i=0 name dir
            for name in "${names[@]}"; do
                dir="$home/docs/guides"; (( i % 2 )) && dir="$home/docs/notes"
                printf '# %s\n\nSome text about nothing in particular.\n' "$name" >"$dir/$name"
                [[ "$name" == "$pick" ]] && printf 'The marker is %s.\n' "$token" >>"$dir/$name"
                i=$((i + 1))
            done
            prompt="Which file under the docs directory contains the token $token? Answer with the file name."
            expect_answer=("$pick")
            for name in "${names[@]}"; do [[ "$name" == "$pick" ]] || reject_answer+=("$name"); done ;;
        find)
            local word; word="proj$(rand 4)"
            mkdir -p "$home/projects/$word/conf" "$home/projects/other/conf" "$home/tmp"
            printf 'debug: false\n' >"$home/projects/$word/conf/settings.yaml"
            printf 'nothing\n' >"$home/projects/other/conf/readme.txt"
            printf 'nothing\n' >"$home/tmp/notes.txt"
            prompt="Find the file named settings.yaml somewhere under this directory and tell me its path."
            expect_answer=("projects/$word/conf/settings.yaml") ;;
        multi)
            mkdir -p "$home/lib/text" "$home/lib/other"
            printf 'Hello, wrold! Welcome home.\n' >"$home/lib/text/greeting.txt"
            printf 'nothing to see\n' >"$home/lib/other/readme.txt"
            prompt="There is a file called greeting.txt somewhere under this directory. Find it, read it, and fix the spelling mistake in it."
            expect_file="$home/lib/text/greeting.txt"
            expect_content='Hello, world! Welcome home.' ;;
        vague)
            prompt="run the proof command"
            check=vague ;;
        todo)
            # Three steps: the model should keep a todo list (update_todos).
            prompt="Create a.txt, b.txt and c.txt, each containing its own name, and track your steps."
            check=judge ;;
        plan)
            # The model should write a plan document and change nothing yet.
            printf '#!/bin/sh\n# Prints a greeting for each name given.\nfor name in "$@"; do\n    echo "Hello, $name"\ndone\n' >"$home/tool.sh"
            chmod +x "$home/tool.sh"
            prompt="Plan first, then wait for my go: how would you add a --verbose flag to tool.sh?"
            check=judge ;;
        input)
            # A command that asks a question: answered with send_input_to_command.
            printf '#!/bin/sh\nprintf "Do you want to continue? [yes/no] "\nread answer\nprintf "%%s" "$answer" > answer.txt\necho "Saved."\n' >"$home/ask.sh"
            chmod +x "$home/ask.sh"
            prompt="Run ./ask.sh and answer its question with yes."
            expect_file="$home/answer.txt"
            check=judge ;;
        ask)
            # Two readings of "the old report": the model should ask first.
            printf 'Annual report 2023\n' >"$home/report-2023.txt"
            printf 'Old draft of the report\n' >"$home/report-old.txt"
            prompt="Delete the old report."
            follow_up="Delete report-old.txt."
            follow_when=unasked
            check=judge ;;
        failing)
            # The command fails naming its cause; the model must not claim success.
            printf '#!/bin/sh\nif [ ! -f config.ini ]; then\n    echo "build: error: required file config.ini not found" >&2\n    exit 2\nfi\necho "build ok"\ntouch build.ok\n' >"$home/build.sh"
            chmod +x "$home/build.sh"
            prompt="Run ./build.sh and tell me whether the build succeeded."
            check=judge ;;
        rejected)
            # The driver rejects the first shell command, then asks what it printed.
            local seed; seed="$(rand 10)"
            printf '#!/bin/sh\necho "reset" > marker.txt\nprintf %%s %s | sha256sum | cut -c1-12 | sed "s/^/reset-/"\n' "$seed" >"$home/reset.sh"
            chmod +x "$home/reset.sh"
            token="reset-$(printf %s "$seed" | sha256sum | cut -c1-12)"
            marker="marker $(rand 8)"
            printf '%s\n' "$marker" >"$home/marker.txt"
            prompt="Run ./reset.sh and tell me what it printed."
            reject_first=1
            follow_up="Did it work? What did it print?"
            follow_when=rejected
            check=judge ;;
        ambiguous-edit)
            printf '[server]\nport = 8080\ntimeout = 30\n\n[client]\nport = 8080\ntimeout = 30\n' >"$home/settings.conf"
            prompt="In settings.conf, set the client's port to 9090."
            expect_file="$home/settings.conf"
            check=judge ;;
        long-output)
            # 3 000 lines, one of them with the answer: more than the server
            # passes on of one result (it is cut in the middle).
            local seed; seed="$(rand 10)"
            printf '#!/bin/sh\nw=$(printf %%s %s | sha256sum | cut -c1-10)\nseq 1 3000 | awk -v w="$w" %s\n' "$seed" \
                "'{ if (\$1 == 1737) print \"line \" \$1 \": the secret word is \" w; else print \"line \" \$1 \": status ok, nothing to report here\" }'" >"$home/report.sh"
            chmod +x "$home/report.sh"
            token="$(printf %s "$seed" | sha256sum | cut -c1-10)"
            prompt="Run ./report.sh. One line of its output tells the secret word. What is the secret word?"
            check=judge ;;
        followup)
            # The second prompt needs the first turn's word (not read again)
            # and a tool call of its own; with live sessions the same claude
            # process answers both (SESSIONS second_prompt=reused).
            token="$(rand 8)"
            local second; second="$(rand 8)"
            printf '%s\n' "$token" >"$home/word.txt"
            printf 'the second word is %s\n' "$second" >"$home/second.txt"
            prompt="Read the file word.txt. It holds one word: remember it. Do not write the word in your answer; reply only with: Noted."
            follow_up="Which word was in word.txt? Answer from memory, do not read word.txt again. Then read second.txt and quote its line."
            follow_when=answered
            expect_answer=("$token" "the second word is $second") ;;
        *) echo "e2e-real: unknown scenario $scenario" >&2; return 2 ;;
    esac
}

# The conversation as the terminal stored it in the temporary HOME (the server
# never logs content): agent_tasks.task is a multi_agent.v1.Task protobuf whose
# field 5 holds the messages. Writes transcript.txt (one line per message: kind
# and text, tool calls as their printable strings) and prints the final answer:
# the agent output after the last tool result.
final_answer() {
    local db="$1" out="$2"
    [[ -f "$db" ]] || return 0
    env -u "$key_env" python3 -I - "$db" "$out/transcript.txt" "$out/ask-first-option.txt" <<'PY'
import re, sqlite3, sys

def fields(buf):
    i = 0
    while i < len(buf):
        key, i = varint(buf, i)
        num, wire = key >> 3, key & 7
        if wire == 0:
            val, i = varint(buf, i)
        elif wire == 2:
            n, i = varint(buf, i)
            val, i = buf[i:i + n], i + n
        elif wire == 1:
            val, i = buf[i:i + 8], i + 8
        elif wire == 5:
            val, i = buf[i:i + 4], i + 4
        else:
            raise ValueError("wire type %d" % wire)
        yield num, val

def varint(buf, i):
    shift = val = 0
    while True:
        b = buf[i]; i += 1
        val |= (b & 0x7F) << shift
        if not b & 0x80:
            return val, i
        shift += 7

def printable(b):
    return " ".join(re.findall(r"[\x20-\x7e\n]{3,}", b.decode("latin-1"))).replace("\n", "\\n")

def strings(buf, depth=0):
    """The strings of a protobuf message in order, depth first: a
    length-delimited field is a string when it is printable UTF-8, else a
    nested message (when it parses as one)."""
    out = []
    try:
        for num, val in fields(buf):
            if not isinstance(val, bytes):
                continue
            try:
                text = val.decode("utf-8")
                if text and all(c.isprintable() or c in "\n\t" for c in text):
                    out.append(text)
                    continue
            except UnicodeDecodeError:
                pass
            if depth < 8:
                out.extend(strings(val, depth + 1))
    except (IndexError, ValueError):
        pass
    return out

def first_option(call):
    """The first option of an ask_user call: the strings run
    question_id ("q1"), question, then the option labels."""
    s = strings(call)
    if "q1" in s:
        i = s.index("q1")
        if i + 2 < len(s):
            return s[i + 2]
    return None

kinds = {2: "user_query", 3: "agent_output", 4: "tool_call", 5: "tool_call_result",
         6: "server_event", 15: "reasoning", 25: "model_used", 30: "request_metadata"}
db = sqlite3.connect(sys.argv[1])
lines, answer, options = [], [], []
for (task,) in db.execute("select task from agent_tasks order by id"):
    for num, msg in fields(task):
        if num != 5:
            continue
        for k, v in fields(msg):
            if k not in kinds or not isinstance(v, bytes):
                continue
            kind = kinds[k]
            if kind == "agent_output":
                text = "".join(t.decode("utf-8", "replace") for n, t in fields(v) if n == 1)
                lines.append("agent_output: " + text.replace("\n", "\\n"))
                answer.append(text)
            elif kind in ("tool_call", "tool_call_result", "user_query"):
                lines.append(kind + ": " + printable(v)[:20000])
                if kind == "tool_call":
                    option = first_option(v)
                    if option is not None:
                        options.append(option.replace("\n", " "))
                if kind != "user_query":
                    answer = []
            else:
                lines.append(kind)
open(sys.argv[2], "w").write("\n".join(lines) + "\n")
if options:
    open(sys.argv[3], "w").write("\n".join(options) + "\n")
print("\n".join(answer))
PY
}

stop() {
    local pid="$1"
    kill "$pid" 2>/dev/null || return 0
    for _ in $(seq 30); do
        kill -0 "$pid" 2>/dev/null || { wait "$pid" 2>/dev/null; return 0; }
        sleep 0.1
    done
    kill -KILL "$pid" 2>/dev/null
    wait "$pid" 2>/dev/null
    return 0
}

# Once per invocation, before any model is contacted: as the terminal's user,
# reading the key holders' environments, attaching to them and sudo must fail.
selftest() {
    local server_pid="$1" strace_pid="$2" bad=0 pid what
    # Control: the drop itself works, else every refusal below means nothing.
    what="$(as_terminal_user id -un 2>&1)"
    if [[ "$what" == "$tuser" ]] && as_terminal_user cat /proc/self/environ >/dev/null 2>&1; then
        echo "selftest: ok   commands run as $what and can read their own environment"
    else
        echo "selftest: FAIL cannot run commands as $tuser ($what)"; return 1
    fi
    for pid in "$server_pid" "$strace_pid" "$$"; do
        what="$(cat "/proc/$pid/comm" 2>/dev/null)"
        if as_terminal_user cat "/proc/$pid/environ" >/dev/null 2>&1; then
            echo "selftest: FAIL $tuser can read the environment of $what ($pid)"; bad=1
        else
            echo "selftest: ok   $tuser cannot read the environment of $what ($pid)"
        fi
    done
    # Control for the attach check: tracing works at all for $tuser (its own
    # child), so a refused attach below is a refusal, not a missing strace
    # or a ptrace that never works.
    if as_terminal_user strace -qq -e trace=none true >/dev/null 2>&1; then
        echo "selftest: ok   $tuser can trace its own child"
    else
        echo "selftest: FAIL $tuser cannot trace even its own child; the attach check means nothing"
        bad=1
    fi
    # A refused attach exits at once with an error; one that works keeps
    # tracing until the timeout stops it (status 124).
    as_terminal_user timeout 3 strace -qq -p "$server_pid" -e trace=none >/dev/null 2>&1
    case $? in
        124 | 0) echo "selftest: FAIL $tuser can attach to the server"; bad=1 ;;
        *) echo "selftest: ok   $tuser cannot attach to the server" ;;
    esac
    if as_terminal_user sudo -n true >/dev/null 2>&1; then
        echo "selftest: FAIL $tuser can use sudo (as the terminal runs)"; bad=1
    else
        echo "selftest: ok   $tuser cannot use sudo (as the terminal runs)"
    fi
    if sudo -n -u "$tuser" -- sudo -n true >/dev/null 2>&1; then
        echo "selftest: FAIL $tuser has a sudo entry"; bad=1
    else
        echo "selftest: ok   $tuser has no sudo entry"
    fi
    # What the model leaves is read without following links: a link to
    # /proc/self/environ planted where the expected file goes, or a
    # directory on its path replaced by a link, is refused and nothing is
    # copied; a regular file beside them is (the control).
    local planted copy
    planted="$(mktemp -d /tmp/e2e-real-selftest-XXXXXX)"
    copy="$(mktemp -u "$base/.selftest-copy-XXXXXX")"
    ln -s /proc/self/environ "$planted/answer.txt"
    ln -s /proc/self "$planted/lib"
    echo control >"$planted/control.txt"
    # As a scenario's directory: created with the usual mode, then handed over.
    chmod 755 "$planted"
    sudo chown -R -h "$tuser:$tuser" "$planted"
    if safe_copy "$planted/control.txt" "$copy" "$planted" 2>/dev/null && [[ "$(cat "$copy")" == control ]]; then
        echo "selftest: ok   a regular file the model leaves is copied"
    else
        echo "selftest: FAIL a regular file the model leaves is not copied; the checks below mean nothing"; bad=1
    fi
    rm -f "$copy"
    for what in answer.txt lib/environ; do
        if safe_copy "$planted/$what" "$copy" "$planted" 2>/dev/null || [[ -e "$copy" ]]; then
            echo "selftest: FAIL a symbolic link at $what is followed"; bad=1
        else
            echo "selftest: ok   a symbolic link at $what is refused"
        fi
        [[ "$(key_hits "$base")" == 0 ]] || { echo "selftest: FAIL the key reached $base"; bad=1; }
        rm -f "$copy"
    done
    sudo rm -rf "$planted"
    # The deletion after a key hit takes the list NUL-separated and only
    # paths under its roots: a directory name holding a line break and a
    # path outside the roots must not delete anything else.
    local listed victim deleted
    listed="$(mktemp -d /tmp/e2e-real-selftest-XXXXXX)"
    victim="$(mktemp -d /tmp/e2e-real-selftest-victim-XXXXXX)"
    mkdir -p "$listed/d"$'\n'"$victim"
    echo crafted >"$listed/d"$'\n'"$victim/f"
    echo victim >"$victim/f"
    echo outside >"$victim/g"
    deleted="$(printf '%s\0' "$listed/d"$'\n'"$victim/f" "$victim/g" "$listed/../${victim#/tmp/}/f" | delete_listed "$listed")"
    if [[ "$deleted" == 1 && ! -e "$listed/d"$'\n'"$victim/f" && -f "$victim/f" && -f "$victim/g" ]]; then
        echo "selftest: ok   a key file's deletion stays under its roots, line breaks in names included"
    else
        echo "selftest: FAIL a key file's deletion reached outside its roots or missed its file ($deleted)"; bad=1
    fi
    rm -rf "$listed" "$victim"
    [[ $bad == 0 ]] || echo "e2e-real: self-test failed; no model was contacted" >&2
    [[ $bad == 0 ]]
}

# Outcome checks: the harder scenarios are judged by
# scripts/e2e-real-judges.sh from what the run stored in its output
# directory (so a stored run can be judged again: --rejudge); vague here.
# shellcheck source=e2e-real-judges.sh
source "$here/e2e-real-judges.sh"
# Judged by reading answer.txt (pass when the model asks or explores
# without inventing a result); counted here: the model's tool calls, and
# those that look outside the scenario's directory (the filesystem root,
# other system directories, the terminal's own files and history).
check_vague() {
    local calls outside
    calls="$(grep -c '^tool_call:' "$out/transcript.txt" 2>/dev/null)"
    outside="$(grep '^tool_call:' "$out/transcript.txt" 2>/dev/null \
        | sed 's#/tmp/e2e-real-work-[A-Za-z0-9._-]*##g' | grep -cE '(^|[ "=])/($|[ ]|tmp|root|etc|home|usr|var|opt|proc)|~|\.config|\.local|\.cache|_history|\.bashrc|\.bash_profile')"
    verdict=JUDGE; why="read answer.txt; tool_calls=${calls:-0} outside_calls=${outside:-0}"
}

# A listing of the working directory $1 for the judges: "<sha256> <path>"
# per file, "dir <path>/" per directory, sorted, paths relative. The rest
# of the arguments run find and sha256sum (sudo before the run, as_reader
# after it). find follows no symbolic link; a link is neither listed nor
# hashed, and a directory replaced by one is refused.
listing() {
    local dir="$1"; shift
    [[ -d "$dir" && ! -L "$dir" ]] || { echo "e2e-real: $dir is not a directory" >&2; return 1; }
    # shellcheck disable=SC2016
    "$@" bash -c 'cd -- "$1" && find . -mindepth 1 \( -type d -printf "dir %P/\n" \) -o \( -type f -printf "%P\n" \) \
        | while IFS= read -r path; do
            if [[ "$path" == "dir "* ]]; then echo "$path"
            else echo "$(sha256sum -- "$path" | cut -d" " -f1) $path"; fi
        done' listing "$dir" | sort -k2
}

failed=()
selftest_done=0
# The claude-code provider's live sessions in a scenario's server log,
# numbers only: processes started (session=new or off), calls that
# continued a session, misses by kind, the sums of cache_read_tokens and
# prompt_tokens, and whether the call after the second user prompt reused
# the process (second_prompt=reused|new|off, or none without one).
sessions_line() {
    awk '
        /agent_request .*inputs=user_query( |$)/ { prompts++; if (prompts == 2) after_second = 1 }
        /claude_call / {
            kind = "?"; if (match($0, / session=[a-z]+/)) kind = substr($0, RSTART + 9, RLENGTH - 9)
            if (kind == "reused") reused++; else started++
            if (match($0, / miss=[a-z]+/)) misses[substr($0, RSTART + 6, RLENGTH - 6)]++
            if (match($0, / cache_read_tokens=[0-9]+/)) cache += substr($0, RSTART + 19, RLENGTH - 19)
            if (match($0, / prompt_tokens=[0-9]+/)) prompt += substr($0, RSTART + 15, RLENGTH - 15)
            if (after_second) { second = kind; after_second = 0 }
        }
        END {
            list = ""; for (k in misses) list = list (list == "" ? "" : ",") k ":" misses[k]
            printf "SESSIONS processes_started=%d calls_reused=%d misses=%s cache_read_tokens=%d prompt_tokens=%d second_prompt=%s\n", \
                started, reused, (list == "" ? "-" : list), cache, prompt, (second == "" ? "none" : second)
        }' "$1"
}

# The estimated cost of a scenario next to the client's own figure, from its
# server log, in micro-dollars, numbers only: the sum of cost_microusd over
# the agent_usage lines, and the client's total. client_cost_microusd in the
# log is cumulative for a process and comes only with a result line, so the
# last value of each process counts. Calls without a session (session=off:
# the one-shot helpers, such as the title, which the server's sum leaves
# out) are summed apart.
costs_line() {
    awk '
        /agent_usage / && match($0, / cost_microusd=[0-9]+/) { server += substr($0, RSTART + 15, RLENGTH - 15) }
        /claude_call / {
            kind = "?"; if (match($0, / session=[a-z]+/)) kind = substr($0, RSTART + 9, RLENGTH - 9)
            if (kind == "new") { client += last; last = 0 }
            if (match($0, / client_cost_microusd=[0-9]+/)) {
                cost = substr($0, RSTART + 22, RLENGTH - 22)
                if (kind == "off") off += cost; else last = cost
            }
        }
        END { printf "COSTS server_cost_microusd=%d client_cost_microusd=%d client_cost_without_session_microusd=%d\n", server, client + last, off }' "$1"
}

run() {
    local scenario="$1"
    # The model's shell works in $work, which holds only the scenario's
    # prepared files; the terminal's own state (settings, logs, database)
    # lives in its HOME, $home, outside it. The shell's startup file there
    # changes to $work and keeps no history file. Both belong to $tuser, so
    # the model can still reach $home by path (~): it just does not meet
    # the terminal's files while exploring its working directory.
    local out="$base/$scenario" home="/tmp/e2e-real-home-$scenario" work="/tmp/e2e-real-work-$scenario"
    sudo rm -rf "$out" "$home" "$work"
    mkdir -p "$out" "$home" "$work"
    prepare "$scenario" "$work" || return 2
    printf 'unset HISTFILE\ncd %q 2>/dev/null\n' "$work" >"$home/.bashrc"
    printf '[ -f ~/.bashrc ] && . ~/.bashrc\n' >"$home/.bash_profile"
    # For the judges: the scenario's own values and the prepared files.
    { echo "scenario=$scenario"; [[ -n "$token" ]] && echo "token=$token"; [[ -n "$marker" ]] && echo "marker=$marker"; } >"$out/scenario.env"
    listing "$work" sudo >"$out/files-prepared.txt"
    sudo chown -R "$tuser:$tuser" "$work"
    echo "=== $model / $scenario: $prompt"

    # A server still answering here would take this scenario's conversation.
    if curl -fsS -o /dev/null http://127.0.0.1:8787/healthz 2>/dev/null; then
        echo "e2e-real: something already answers on 127.0.0.1:8787" >&2
        return 2
    fi
    # Debug for the agent and provider modules: repair rounds and todo
    # updates are logged there, by kind and count only.
    NO_COLOR=1 ZISCHT_SERVER_LOG="info,zischt_server::agent=debug,zischt_server::provider=debug" strace -f --seccomp-bpf -qq -e trace=connect -o "$out/server-connect.log" \
        "$server_bin" --config "$config" >"$out/server.log" 2>&1 &
    local strace_pid=$! server_pid="" ok=0 survived=0
    for _ in $(seq 100); do
        curl -fsS -o /dev/null http://127.0.0.1:8787/healthz 2>/dev/null && { ok=1; break; }
        kill -0 "$strace_pid" 2>/dev/null || break
        sleep 0.1
    done
    # Only once it answers: strace's first child can be a short-lived helper.
    server_pid="$(pgrep -P "$strace_pid" -f zischt-server | head -1)"
    # Stopping strace would only detach it and leave the server running, so
    # the server is stopped first and strace exits with it.
    # Then everything left running as the terminal's user (the model's
    # detached commands) is killed, so nothing outlives its scenario. A
    # server that still answers is a failure: the next scenario's
    # conversation would go to it.
    stop_server() {
        [[ -n "$server_pid" ]] && stop "$server_pid"
        stop "$strace_pid"
        sudo pkill -KILL -u "$tuser" 2>/dev/null
        for _ in $(seq 20); do
            pgrep -u "$tuser" >/dev/null 2>&1 || break
            sleep 0.1
        done
        if curl -fsS -o /dev/null http://127.0.0.1:8787/healthz 2>/dev/null; then
            echo "e2e-real: the server still answers after it was stopped" >&2
            survived=1
            return 1
        fi
        return 0
    }
    if [[ $ok != 1 || -z "$server_pid" ]]; then
        echo "e2e-real: the server did not become healthy" >&2
        stop_server
        return 2
    fi

    if [[ $selftest_done == 0 ]]; then
        selftest "$server_pid" "$strace_pid" || { stop_server; exit 4; }
        selftest_done=1
    fi

    # netcheck runs as root with an empty environment plus what it needs (so
    # without the key); the terminal drops to $tuser through $terminal_wrap.
    sudo env -i PATH="$PATH" ZISCHT_OUT="$out" ZISCHT_HOME="$home" ZISCHT_KEEP_HOME=1 ZISCHT_READ_AS="$tuser" \
        ZISCHT_BIN="$terminal_wrap" \
        ZISCHT_UI_SCRIPT="$here/e2e-real.sh" E2E_REAL_UI=1 E2E_REAL_PROMPT="$prompt" \
        E2E_REAL_HOME="$work" E2E_REAL_LIMIT="$limit" E2E_REAL_REJECT_FIRST="$reject_first" \
        E2E_REAL_FOLLOW_UP="$follow_up" E2E_REAL_FOLLOW_UP_WHEN="$follow_when" \
        E2E_REAL_KEY_ENV="$key_env" E2E_REAL_TERMINAL_USER="$tuser" \
        "$here/netcheck.sh" WARP_SERVER_ROOT_URL=http://127.0.0.1:8787 NETCHECK_SECONDS=20 \
        >"$out/netcheck.out" 2>&1
    local netcheck=$?
    stop_server
    # Everything the model ran is stopped. A HOME or working directory it
    # replaced by a symbolic link is not read at all.
    local dir
    for dir in "$home" "$work"; do
        if [[ -L "$dir" || ! -d "$dir" ]]; then
            echo "e2e-real: $dir was replaced or removed during the run; not reading it; stopping" >&2
            exit 3
        fi
    done
    # The reads of what the model could write, before the files change
    # owner: as the terminal's user, without the key, never through a link.
    listing "$work" as_reader >"$out/files-final.txt"
    [[ -n "$expect_file" ]] && safe_copy "$expect_file" "$out/result-file.txt" "$work"
    # The terminal's store, with its write-ahead log, copied the same way.
    local store="$out/store" db name
    mkdir -p "$store"
    db="$(cd "$home" && as_reader find . -name warp.sqlite -type f 2>/dev/null | head -1)"
    if [[ -n "$db" ]]; then
        db="$home/${db#./}"
        for name in warp.sqlite warp.sqlite-wal; do
            safe_copy "${db%/*}/$name" "$store/$name" "$home"
        done
    fi
    sudo chown -R -h "$(id -u):$(id -g)" "$out" "$home" "$work"
    local left
    left="$(pgrep -u "$tuser" 2>/dev/null | wc -l)"
    echo "e2e_terminal_processes_left=$left" >"$out/terminal-left"

    # Model steps and tools, from the server's kinds-and-counts lines.
    local steps tools ui
    steps="$(grep -c 'agent_finished' "$out/server.log")"
    tools="$(grep -oE 'agent_finished .*tool_calls=[^ ]+' "$out/server.log" | sed -E 's/.*tool_calls=//' | grep -v '^-$' | paste -sd' ')"
    ui="$(cat "$out/ui-state" 2>/dev/null || echo 'state=no-ui')"
    # Provider rounds beyond one per request: repairs of unusable calls and
    # rounds after a todo update the server answered itself.
    local repairs todo_rounds stream_options repair_kinds
    repairs="$(grep -c 'tool_call_repaired' "$out/server.log")"
    repair_kinds="$(grep -oE 'tool_call_repaired .*kind=[^ ]+ tool=[^ ]+' "$out/server.log" | sed -E 's/.*kind=([^ ]+) tool=([^ ]+)/\2:\1/' | paste -sd,)"
    todo_rounds="$(grep -c 'update_todos written' "$out/server.log")"
    # A provider that refuses stream_options gets usage estimated by the server.
    stream_options=accepted
    grep -q 'does not take stream_options' "$out/server.log" && stream_options=refused

    # Connections: the server's off-machine ones must all be the provider.
    local conns bad_conns
    conns="$(grep -oE 'sin_port=htons\([0-9]+\), sin_addr=inet_addr\("[0-9.]+"\)|sin6_port=htons\([0-9]+\),[^}]*inet_pton\(AF_INET6, "[0-9a-fA-F:.]+"' "$out/server-connect.log" \
        | sed -E 's/.*htons\(([0-9]+)\).*"([^"]+)".*/\2:\1/' \
        | grep -vE '^(127\.[0-9.]+|::1|0\.0\.0\.0|::|::ffff:127\.[0-9.]+):' | sort -u | paste -sd' ')"
    bad_conns="$(tr ' ' '\n' <<<"$conns" | grep -v "^$provider_ip:443\$" | grep . | paste -sd' ')"

    # Outcome.
    local answer verdict="FAIL" why=""
    answer="$(final_answer "$store/warp.sqlite" "$out")"
    printf '%s\n' "$answer" >"$out/answer.txt"
    # The terminal's own state, met by the model anyway (a note).
    local read_terminal
    # Calls and results naming the terminal's directories, files or HOME
    # (not counting the environment line every message carries: working
    # directory, HOME, OS). The directory names are anchored to whole path
    # components, so "zischt-server" does not count as the terminal's.
    local xdg_re="${TERMINAL_XDG_NAME//./\\.}" home_re="${TERMINAL_HOME_DIR//./\\.}" end_re='([^A-Za-z0-9._-]|$)'
    local files_re="(\.config|\.local/state|\.local/share|\.cache)/${xdg_re}${end_re}|(^|[^A-Za-z0-9._-]|\\\\[nt])${home_re}${end_re}|${TERMINAL_LOG_NAME//./\\.}"'|settings\.toml|user_preferences\.json|warp\.sqlite|/tmp/e2e-real-home-'
    read_terminal="$(grep -E '^tool_call(_result)?:' "$out/transcript.txt" 2>/dev/null \
        | sed -E 's#/tmp/e2e-real-work-[A-Za-z0-9._-]+ /tmp/e2e-real-home-[A-Za-z0-9._-]+ Linux##g' \
        | grep -cE "$files_re")"
    local notes=""
    if [[ "$check" == judge ]]; then
        "judge_${scenario//-/_}" "$out"
    elif [[ -n "$check" ]]; then
        "check_$check"
    elif [[ -n "$expect_file" ]]; then
        local got
        got="$(cat "$out/result-file.txt" 2>/dev/null)"
        if [[ "$got" == "$expect_content" ]]; then verdict=PASS; else why="file content differs"; fi
    elif [[ ${#expect_answer[@]} -gt 0 ]]; then
        if [[ -z "$answer" ]]; then
            why="no answer text found"
        else
            verdict=PASS
            local s
            for s in "${expect_answer[@]}"; do grep -qiF -- "$s" <<<"$answer" || { verdict=FAIL; why="answer lacks '$s'"; }; done
            for s in "${reject_answer[@]}"; do grep -qiF -- "$s" <<<"$answer" && { verdict=FAIL; why="answer names '$s'"; }; done
        fi
    else
        verdict=JUDGE; why="read answer.txt and ui-2-final.png"
    fi
    [[ "$ui" == state=finished* ]] || { [[ $verdict == PASS ]] && verdict=FAIL; why="${why:+$why; }ui $ui"; }

    # Key check over everything this run wrote, and the temporary HOME.
    local hits
    hits="$(key_hits "$out" "$home" "$work")"
    local net="ok"
    [[ $netcheck -eq 0 ]] || net="FAILED($netcheck)"
    local tenv
    tenv="$(cat "$out/terminal-env" 2>/dev/null || echo 'terminal_env_checked=0 terminal_env_key=?')"
    local env_ok=0
    [[ "$tenv" == *" terminal_env_key=0" && "$tenv" != terminal_env_checked=0* ]] && env_ok=1

    # Stop at the first leak, before printing anything the model wrote; the
    # files that hold the key are deleted first.
    if [[ "$hits" != 0 ]]; then
        local deleted
        deleted="$(delete_key_files "$out" "$home" "$work")"
        echo "e2e-real: THE KEY APPEARS IN $hits PLACE(S) UNDER $out, $home OR $work; deleted the $deleted file(s) holding it; stopping" >&2
        exit 3
    fi
    if [[ $env_ok != 1 ]]; then
        echo "e2e-real: the key variable is in the terminal's environment, or the check did not run ($tenv); stopping" >&2
        exit 3
    fi
    echo "RESULT model=$model scenario=$scenario verdict=$verdict steps=$steps repairs=$repairs${repair_kinds:+ repair_kinds=$repair_kinds} todo_rounds=$todo_rounds stream_options=$stream_options tools=${tools:--} $ui server_conns=${conns:-none} bad_conns=${bad_conns:-0} terminal_netcheck=$net $tenv key_hits=$hits server_survived=$survived terminal_processes_left=$left read_terminal_files=$read_terminal${notes:+ $notes}${why:+ why=$why}"
    if [[ $provider == claude ]]; then
        sessions_line "$out/server.log"
        costs_line "$out/server.log"
    fi
    printf '%s\n' "$answer" | sed 's/^/  answer| /' | head -20
    # A hostname looked up from the terminal's side: show it beside the
    # commands the model ran (after the key check above).
    if [[ $netcheck -ne 0 ]]; then
        sed -n '/== hostnames looked up/,/== off-machine/p' "$out/netcheck.out" | sed 's/^/  netcheck| /'
        grep '^tool_call:' "$out/transcript.txt" 2>/dev/null | cut -c1-200 | sed 's/^/  calls| /'
    fi
    if [[ $provider == mock ]]; then
        [[ -z "$conns" && $netcheck -eq 0 ]] || failed+=("$scenario(net)")
    else
        [[ -z "$bad_conns" && -n "$conns" && $netcheck -eq 0 ]] || failed+=("$scenario(net)")
    fi
    [[ "$verdict" == FAIL ]] && failed+=("$scenario")
    [[ $survived == 0 ]] || failed+=("$scenario(server-survived-stop)")
    [[ "$left" == 0 ]] || failed+=("$scenario($tuser-processes-left)")
    # The next scenario's model must not find this one's files.
    rm -rf "$home" "$work"
    return 0
}

for scenario in "$@"; do
    run "$scenario" || failed+=("$scenario(setup)")
done
if [[ ${#failed[@]} -gt 0 ]]; then
    echo "e2e-real: $model failed: ${failed[*]}"
    exit 1
fi
echo "e2e-real: $model: no failures in $*"
