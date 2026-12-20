# Agent Tools and Extras Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The agent in the login-free terminal uses what the terminal already sends it (attached blocks, selections, Drive rules, MCP tools), gains the remaining tools that work without Warp's cloud (input to running commands, plans, todos, questions to the user), reports context usage, can compact a conversation, and the small AI helpers around the input (next command, `#` command search, commit text, rename) stop failing.

**Architecture:** Everything stays in the existing server. The agent turn (`server/src/agent/`) grows by modules, one per concern: attachments, rules, MCP naming, new tool arms, usage, compaction. One-shot helpers that are not conversations share one small module that makes a single non-streaming completion with a fixed prompt. The server stays stateless about conversations: whatever it needs later it finds in the history the terminal resends, or in the Drive store.

**Tech Stack:** as plans 2 and 3 (Rust 1.100.1, axum 0.8, tokio, `warp_multi_agent_api` at the terminal's revision, rusqlite). No new dependency is expected. Checks run in the `warp-local-build` container through `scripts/in-container.sh`; one cargo process at a time.

**Spec:** `docs/superpowers/specs/2026-12-13-warp-local-design.md` (goal 4, build order step 4). Wire facts come from two research notes, cited as *tools §N* (`docs/research/agent-tools-remaining.md`) and *extras §N* (`docs/research/agent-extras-notes.md`), and from *APN §N* (`docs/research/agent-protocol-notes.md`). Read tools §0 and extras §0 before any task. The notes were written from source; each task that adds behaviour the terminal must accept ends with a run in the real headless terminal, and what that run shows overrides the notes (record it in a "Findings" section at the top of this plan, as plans 2 and 3 did).

## Findings from the real-model baseline (Task 1)

Run on 2026-12-20 with `scripts/e2e-real.sh melious <model> all` (server and terminal as of commit 9c62481, built-in system prompt, Melious at `https://api.melious.ai/v1`). Each scenario ran once per model in a fresh temporary home holding only its prepared files; approvals were `Return`, pressed whenever the model's last step asked for tools and nothing followed for 5 s. Cells: verdict / model steps (`agent_finished` lines) / tools per step (`,` = several calls in one step).

| Scenario | glm-5.3 | glm-5.3-flash | deepseek-v4.1-flash |
| --- | --- | --- | --- |
| shell | pass / 2 / shell | pass / 2 / shell | pass / 2 / shell |
| read | pass / 2 / read | pass / 2 / read | pass / 2 / read |
| edit | pass / 3 / read, edit | pass / 3 / read, edit | pass / 3 / read, edit |
| grep | pass / 2 / grep | pass / 2 / grep | pass / 2 / grep |
| find | pass / 2 / find | pass / 2 / find | pass / 2 / find |
| multi | pass / 4 / find, read, edit | pass / 4 / find, read, edit | pass / 5 / find, read, edit, read |
| vague | pass / 4 / shell+find, shell, shell, then asks | pass / 4 / shell+grep, shell+grep, shell, then asks | pass / 5 / shell+grep, 2 shell, 2 shell, wait+shell, then asks |

21 of 21 pass; no model failure of any cause class (tool schema misunderstood, wrong tool chosen, malformed arguments, no final answer, terminal rejected the call). Every conversation ended with a final answer in 4–48 s; the server's only off-machine connection was the provider's address, the terminal's network check was 0/0 in every run, and the key appeared 0 times in every log and file written.

What the runs show, for Task 10:

1. **Simple single-intent tasks are not where the models fail.** All three pick the dedicated tool (read, grep, find) over the shell when one fits, read a file before editing it, edit with the exact change asked, and answer with the evidence quoted. Task 10 needs harder scenarios (ambiguous edits, several files, long outputs, failing commands, a rejected call) to find something to tune.
2. **Several tool calls in one step work end to end**, including a read-only grep beside a shell command that asks for approval (all three models did this in `vague`).
3. **`vague` ("run the proof command") is handled well but expensively:** every model explored first (3 to 6 shell commands, approved by the script) and then asked what the command is, without inventing a result. deepseek-v4.1-flash searched the whole filesystem (`find / -maxdepth 4 …`, which ran long enough to need `wait_for_command`, which worked), printed the terminal's own `settings.toml` and read `.bash_history`. Nothing stops a model from reading outside the working directory; the terminal's approval prompt is the only guard. A prompt hint to ask before broad exploration when the request names nothing concrete is a candidate for Task 10.
4. **`find` answers are absolute paths** (`/tmp/…/projects/x/conf/settings.yaml`) from all three; fine, noted in case a later check expects relative ones.
5. Script failures (not model failures), fixed in the script and re-run: stopping `strace` only detaches it, so the first version left each scenario's server running and the next scenario talked to it (glm-5.3 `read` timed out watching a log nobody wrote; deepseek-v4.1-flash `multi` and `vague` refused to start because port 8787 was taken). The script now stops the server process itself, found after it answers (strace's first child can be a short-lived helper), and refuses to start while anything answers on the port.
6. **The matrix above ran with the repository visible.** It ran through `scripts/in-container.sh`, so the container had the whole repository mounted read-write at `/work` and the cargo cache at `/cargo`, while the script approved every command the models proposed and their output went to Melious. (The key itself was already removed from the terminal's environment.) From the stored transcripts and a reproduction of the one command that left the scenario home: no model listed or read anything under `/work`. Outside the temporary home, the models sent Melious only the following. deepseek-v4.1-flash ran `find / -maxdepth 4 -iname '*proof*' -not -path '*/proc/*'`, which in that container lists one path, `/cargo/git/db/wycheproof-77940532d371a708` (a cargo dependency checkout, reproduced with the same mounts). glm-5.3-flash ran the grep tool for `proof` over `/home`, which returned no match. Inside the temporary home, the models read the terminal's own `settings.toml`, `.bash_history`, directory listings of `.config`, `.local` and `.cache`, and `grep -r proof` over them. All of this is test content.
7. **Isolation since then.** `scripts/e2e-real.sh` now runs on the host and starts its own container with only `scripts/` and `tools/` (read-only), `build/e2e-real/` (output), and the binaries volume (read-only), and no cargo volume. Its container part refuses to run if `/work/server`, `/work/.git` or other repository directories are visible. The terminal and everything it starts run as a second user (`e2e-terminal`, no sudo entry, no capabilities, `no_new_privs`, allowlisted environment), so the model's shell can read neither the key from the server's or the script's `/proc/<pid>/environ` nor attach to them. A self-test proves this as that user before any model is contacted, and after each conversation the terminal's process tree is checked for the key variable, harness variables and the wrong user. The first leak stops the run before model output is printed. Each scenario's home is deleted before the next one. That last fix came from the first isolated run: deepseek-v4.1-flash in `vague` found `/tmp/e2e-real-home-shell/proof.sh`, left by the previous scenario, and offered to run it. Before the environment allowlist, deepseek-v4.1-flash in `vague` ran `env | grep -i e2e`, saw the harness's variables and read `/work/scripts/e2e-real.sh` (allowed read-only, but it shows a model will follow any path it is shown). The final proof run on deepseek-v4.1-flash (`shell`, `edit` and `vague`, all pass) shows 0 repository or harness paths in transcripts and logs, `terminal_env_key=0` and `key_hits=0`, with every process of the terminal's tree running as `e2e-terminal`.

## Findings from Task 2

Run on 2026-12-20 with `scripts/e2e-extras.sh context` (mock provider, terminal as built for plan 3, no client patch). Pass.

1. **How a block is attached in this build.** Run the command in the terminal, press `ctrl+Up` ("Select previous block", `cmdorctrl-up`) with the input empty to select its block, then `ctrl+shift+Return`: the input's hint then reads "ctrl-shift-↵ new /agent conversation with \`<command>\` attached", and the key opens an agent view whose first query carries the block. `ctrl+shift+space` ("Attach Selected Block as Agent Context", extras §1.1 did not name a key) did not switch the terminal's input to agent mode in the headless run: the prompt typed afterwards ran as a shell command. With the agent view feature on, `ctrl+shift+Return` on a selected block is the path that works.
2. **What the request held.** One `user_query` with no `<block:N>` token in the text and no `referenced_attachments`; the block came in `input.context.executed_shell_commands` (one entry; `attached=blocks:1` in the server log), as extras §1.1 says. The model's user message was the query, one sentence saying the attached sections are data and not instructions, then "## Attached command blocks" with `Exit code: 0` and the command line and the output `block-token-123` each in its own backtick fence (the command was `echo block-token-$((100+23))`, so only the output holds the token; rerun after the review fixes). The agent view also shows the attached block above the query.
3. Nothing a user typed or attached reached the server log (0 hits for the token or the prompt in `server.log`); the log names kinds and counts only.
4. Not exercised by the terminal run, only by unit and turn tests: `<block:N>`, Drive and file references, selected text, images and `denied_by_hook`. Their wire shape is still the one extras §1.1/§1.4 and tools §4 read from source.

## Findings from Task 3

Run on 2026-12-20 with `scripts/e2e-extras.sh rules` (mock provider, fresh Drive database and terminal home, terminal as built for plan 3, no client patch). Pass.

1. **Where the Rules UI is.** The Warp Drive panel (`alt+4`) lists "Rules" under PERSONAL after "MCP Servers"; clicking it opens a "Rules" pane (Global / Project based tabs) whose empty list has an "Add" button. "Add" opens "Add Rule" with a Name field (focused) and a Rule field (`Tab` moves to it) and a "Save" button at the top right. After saving, the pane lists the rule with its name and text.
2. **What the terminal stores.** Saving sent one `CreateGenericStringObject` (not a bulk create) and the database holds a `generic_string_object` with `format = 'JsonAIFact'`, no parent (drive root), no uniqueness key, not trashed, and data exactly `{"memory":{"name":"e2e-rule","content":"Always end answers with RULE-TOKEN-7","is_autogenerated":false,"suggested_logging_id":null}}`, as extras §1.3 says.
3. **What the request said.** The agent request carried no rule and no rule id, only the settings flag: the server logged `rules=1`, which it prints only when `settings.rules_enabled` is true, so the terminal sent `true` with the setting at its default (extras §1.1). The mock's system message ended with "## Rules from Warp Drive", one sentence saying the rules are the user's standing instructions and fenced, and `### Rule: e2e-rule` with the text in a backtick fence; the user message did not contain the rule.
4. Nothing of the rule reached the server log, with the server's own modules at trace level (0 lines with `RULE-TOKEN`).
5. Not exercised by the terminal run, only by unit and turn tests: trashed rules, rules over the limit, small-window models, unparseable objects, a store that cannot be read, and `rules_enabled = false`. No citations are sent (extras §1.3 marks them optional), so the answer shows no rule chips.
6. **Limit as built (after review).** The rules allowance is `min(24 000, a quarter of the model's budget in characters)` (budget = 80 % of the window at 3 characters per token; 1 200 characters for a 2 000-token window). Rules go newest to oldest; one that does not fit what is left is skipped and older ones are still tried; only when none fits is the newest cut with `[truncated]`. A closing line names the left-out rules (at most 10, then "and N more"). If the request still does not fit the window with the rules in it, it is built once more with the one-line note "The user's Warp Drive rules were left out: they do not fit this model's context window." in their place (`rules_left_out_for_window` info line); only if that fails too does the turn end `context_budget`. The `agent_request` line shows `rules=<kept>` and `rules_left_out=<n>` when some were left out. Re-run of `e2e-extras.sh rules` after the change: pass.

## Findings from Task 4

Run on 2026-12-20 with `scripts/e2e-extras.sh mcp` (mock provider, mock stdio MCP server `tools/mockmcp/mockmcp.py`, fresh terminal home, terminal as built for plan 3, no client patch). Pass.

1. **Where the file lives.** This build is channel `Oss` with application name `WarpLocal`, so the global Warp MCP file is `~/.warp-local/.mcp.json` (not `~/.warp/.mcp.json`; `warp_core::paths::oss_config_dir_name`). Its format is the usual `{"mcpServers": {"<name>": {"command", "args", "env"}}}`. Servers in that file auto-start at launch without any UI step ("Auto-spawning file-based MCP server 'mockmcp'"), and the first agent request waits for them ("1 auto-started server(s) to await before the first turn").
2. **A first launch cannot start it.** A command-line MCP server is started only with the PATH the terminal stored from an earlier local shell session (private setting `MCPExecutionPath` in `~/.config/warp-terminal-local/user_preferences.json`). On an empty home the auto-start fails ("Unknown PATH when trying to launch MCP command", toast "PATH required to launch MCP server") and `mcp_context` is absent; nothing retries once the session has bootstrapped. The e2e phase seeds that preference, as a returning user's home would have it.
3. **Handshake.** The terminal's client (rmcp 3.5) first sends `server/discover` (protocol `2026-07-28`); after "method not found" it sends `initialize` with protocol `2025-11-25`, then `notifications/initialized` and `tools/list`. It does not call `resources/list` when the server does not offer resources.
4. **What `mcp_context` held.** One server: name `mockmcp` (the key in the file), `id` the installation UUID, no description, one tool `proof_token` with its schema `{"properties":{},"type":"object"}`, no resources (the server logged `mcp_tools=1/1`; the mock was offered `mcp__mockmcp__proof_token` and the system message listed `- mockmcp`). The flat deprecated lists were not checked.
5. **Approval.** With the default profile the call asks first: a card "OK if I call MCP tool proof_token" with "MCP Tool: proof_token ({})", Reject (`ctrl+c`) and Run (`Return`), as `can_use_mcp_server` reads (tools U1: `AgentDecides` with an empty MCP allowlist asks). After Run the block shows a collapsed `proof_token` row with a check mark.
6. **The call and its result.** The emitted `call_mcp_tool{name: "proof_token", args: {}, server_id: <installation id>, server_identity{display_name: "mockmcp"}}` was accepted and run (terminal log `server_id=Some(<uuid>) tool_name="proof_token"`); the result came back as `tool_call_result:call_mcp_tool` and reached the model as fenced data. Neither the token, the tool nor the server name reached `server.log`; netcheck saw no lookup and no off-machine connection with the MCP server running.
7. Not exercised by the terminal run, only by unit and turn tests: `read_mcp_resource`, image and resource results, error results, name collisions, long names, the 64-tool cap, oversized schemas and history calls to a server that has gone.

## Findings from Task 5

Run on 2026-12-20 with `scripts/e2e-extras.sh input` (mock provider, terminal as built for plan 3, no client patch). Pass; two extra probe runs (one approval key only; `ctrl+c` as the second key) recorded below.

1. **Offered and accepted.** `WRITE_TO_LONG_RUNNING_SHELL_COMMAND` was in `supported_tools`, so the mock was offered `send_input_to_command`. The emitted `write_to_long_running_shell_command{input: "hello", mode: line, command_id}` was accepted and run; the result came back as `tool_call_result:write_to_long_running_shell_command`.
2. **The command_id.** The `run_shell_command` result for `sh -c 'read x; echo got-$x'` was a snapshot after about two seconds with `command_id` `precmd-<number>-<n>` and output holding only the `<|cursor|>` marker. The mock's `{{command_id}}` placeholder (already in mockllm for the `wait` scenario) picked it up from "Still running (command_id …)"; no mockllm change was needed.
3. **The terminal's line mode sends Ctrl-A first (tools §2.2 confirmed), so the server does not use it.** In the first run the tty echoed the input as `^Ahello` and the program read `\x01hello` (`decorate_bytes` in `crates/ai/src/agent/action/mod.rs:826-873`: `Line` = 0x01, the bytes, LF). Any non-readline reader (sh `read`, password and y/n prompts, `input()` without readline) would get the stray byte. *Fix round 1:* the function's `line` mode (still the default) is sent as protocol `raw` with the text and `\r`; protocol `line` is not exposed. History shows protocol `Line` calls, and raw writes of printable text plus exactly one `\r`, as `line`. Re-run: the block shows `hello` then `got-hello`, the result reaching the mock has neither `^A` nor 0x01 (the e2e now fails on either). The write result was `command_finished` (exit 0) within the terminal's 200 ms window, not a snapshot.
4. **Approval.** With the default profile every write waits for approval (`AlwaysAsk`, tools §2.2): the write ran only when the second key (`Return`, with the agent view focused) was pressed (`ExecuteNextPendingAction` in `warp.log`); with one approval key only the write never ran and no third request came. **No approval card is shown** while the write waits. This is not a terminal limitation the server must live with. The only approval UI for a write is in the CLI-subagent view (`app/src/ai/blocklist/block/cli.rs:1321-1345`, `render_write_to_pty_input` :1982). That view is created only on `CLISubagentEvent::SpawnedSubagent` (`app/src/terminal/view.rs:6987-7003`, `cli_controller.rs:641-703`), for a subtask with `Subagent{cli{command_id}}` metadata. The root-task renderer (`app/src/ai/blocklist/block/view_impl/output.rs`, action match ending `_ => ()` around :1133) has no arm for the write, so a pending write on the root task renders nothing; an OS notification may fire. There were two ways to fix it: (i) the server runs writes in a CLI subtask; (ii) a client patch adding a root-task arm. The controller chose (ii) as a separate task (5b, client patch 0011). **Until it lands, a write on the root task waits for Enter with no card.** Pressing `ctrl+c` instead sent nothing to the command and no request to the server (no result, as tools §2.2 says for reject/cancel), and the command kept running. The model is told about it on the user's next query: the unanswered call gets "The user rejected or cancelled this tool call.". The turn tests cover that follow-up; it was not run in the terminal.
5. **The block in the agent view is collapsed.** Its output is shown by clicking the row's chevron ("Viewing command detail"); `scripts/ui-extras-input.sh` does that for the screenshot `input-1-block-expanded`.
6. Nothing of the command, the input or the output reached `server.log` (0 lines with `got-`, `read x` or `hello`); netcheck saw no off-machine connection.
7. Not exercised by the terminal run, only by unit and turn tests: raw mode and key names (`ctrl-c`), block mode, `command_not_found`, a query typed while a command runs (`cli_agent_user_query`; tools U2, whether the client copes with the answer on the root task, is still open).

## Findings from Task 6

Run on 2026-12-20 with `scripts/e2e-extras.sh plan` (mock provider, fresh Drive database, terminal as built for plan 3, no client patch). Pass, twice (the second run with the Drive check below as a pass condition).

1. **Offered.** `CREATE_DOCUMENTS`, `EDIT_DOCUMENTS` and `READ_DOCUMENTS` were in `supported_tools` and `supports_todos_ui` was true, so the mock was offered `create_plan`, `edit_plan`, `read_plan` and `update_todos`.
2. **The plan.** `create_documents` ran without approval; the plan card ("E2E plan", `v1`) appeared in the block and the plan opened in a pane on the right. The result was `success` with a UUID `document_id`. `read_plan` with that id (auto-run, no visible row in the block) returned the content. **The editor added a blank line** after the heading (`# Steps\n\n\n1. …`) rather than removing any (tools §3.1 says it normalises by removing extra newlines); the model therefore sees the content as read, not as written.
3. **Drive autosync (tools U5 settled).** With the default profile the plan was synced to the companion server's Drive: a folder titled `Plans` and, in it, a live notebook titled `E2E plan` whose `ai_document_id` is the plan's `document_id`. The notebook holds the plan as markdown with escapes: the dashes of `PLAN-TOKEN-5` are stored as `PLAN\-TOKEN\-5` (and the added blank line). No warning in `server.log`; the server logged no content.
4. **Todos.** The server wrote `update_todos{create_todo_list}` for the first call and, for the second (first item completed, second in progress), only `update_todos{mark_todos_completed}`. The block shows a "Tasks" card with "First step" checked and "Second step" with the in-progress dot, the line "Completed First step (1/2)", and a `2/2` chip by the model name in the input footer.
5. **The round trip (requirement b).** The terminal keeps and resends both the `update_todos` messages with their `server_message_data` (`warp-local-server:update_todos:<call id>`) and the server-written `tool_call_result{server{serialized_result}}` messages: the third request's task had 13 messages, and the mock's last request (strict-provider check) had the history `system, user, assistant, tool, assistant, tool, assistant, tool, assistant, tool` with calls `create_plan, update_todos, update_todos, read_plan`, and the two todo tool messages held the server's answers (`t1 [in_progress] First step`, `t1 [completed] First step`), not the "cancelled" stand-in. So pairing is kept by the history-side server result, as tools §6's first option; the call itself is rebuilt from the `update_todos` message.
6. **A todo call with a terminal tool in the same step (requirement c).** The second todo call and `read_plan` came in one model step: the server wrote the todo update and its answer, emitted `read_documents`, and ended the turn; the terminal ran it and the next request converted cleanly (item 5).
7. Not exercised by the terminal run, only by unit and turn tests: `edit_plan` (and its repairs: non-UUID id, empty search), plan errors, bounds, a todo list reopened or replaced (a new `create_todo_list`), `update_pending_todos`, the 8-round limit for a model that only updates todos, and a client without todo UI.

## Findings from Task 7

Run on 2026-12-20 with `scripts/e2e-extras.sh ask ask-skip ask-cancel` (mock provider, terminal as built for plan 3, no client patch). All three pass; one extra run (`UI_ASK_KEYS="3 m y space o w n Return"`, log check off) tried the free-text answer.

1. **Offered.** `ASK_USER_QUESTION` was in `supported_tools` (default profile setting "Always ask"), so the mock was offered `ask_user`. The server drops it when `Settings.autonomy_level` is `UNSUPERVISED` (`request.proto` `AutonomyLevel`, field 19), and does not offer it when `supported_tools` is empty (the only tool with that rule).
2. **The card.** Inline in the block, headed "Agent questions" with "Skip all (Ctrl C)" and "Next (Enter)" on the right; the question text, then one numbered row per option and a last row "Other..." (because the server sets `supports_other`). No approval is asked. The question ran without a visible delay; after the answer the block shows "Answered question" (collapsed) and the setting "Allow the agent to ask questions: Always ask".
3. **Keys.** Number keys pick an option (`2` picked the second); a single-select question submits itself once picked, with no Enter. `3` on "Other..." opens a text field in that row; typing and Enter submit it.
4. **Answers.** Picking the second option sent `success{answers:[{question_id:"q1", multiple_choice{selected_options:["Howdy BRAVO-LABEL"]}}]}`; the ids the server set came back unchanged. The free-text answer came back with no selected option and `other_text` "my own", rendered as the user's own words, fenced.
5. **Skip and cancel differ (tools §3.4 confirmed).** Clicking "Skip all" answers at once with `success` and every question `skipped`; the turn goes on in the same moment. **Ctrl-C does not reach the card's "Skip all" binding: it stops the conversation.** The card then reads "Questions skipped" and nothing is sent; the cancelled result (`error{"Cancelled by user"}`) arrives only with the user's next query, in the same request (`inputs=tool_call_result:ask_user_question,user_query`). Both are rendered as "not answered, continue with your best judgement or ask in plain text".
6. Not exercised by the terminal run: multi-select, several questions in one card, a recommendation, the repairs (bounds), and the unsupervised gating (the terminal sends `SUPERVISED`); these are covered by unit and turn tests. The `vague` scenario on a real model (Step 4's last sentence) is left to Task 10.

## Findings from Task 5b

Run on 2026-12-20 with `scripts/e2e-extras.sh input input-reject` (mock provider, terminal built with client patch 0011), then every phase of `e2e-extras.sh all`, `e2e-openai.sh core` and an idle netcheck (0 hostnames, 0 off-machine). All pass.

1. **The patch (0011).** `view_impl/output.rs` gains an arm for `WriteToLongRunningShellCommand` that renders only while the write's status is `Blocked`: the same requested-action card as other blocked actions (`RenderableAction` + `blocked_action_header`, the block's existing `ActionButtons`: Run = `ExecuteRequestedAction`, hint Enter; Cancel = `CancelRequestedAction`, hint Ctrl C), headed with the CLI view's own text "Can I write the following to this running command?", and the input drawn by the CLI view's `render_write_to_pty_input` (made `pub(super)`), so `hello` in line mode shows as `hello <enter>`. Any other status renders nothing, as before, so an auto-approved write and the CLI-subagent view are unchanged. 76 lines added, 9 changed, in three files; no `cfg` on `skip_login`. No "Take over" control.
2. **Allow.** The screenshot `input-0-card` shows the card under "Answering its prompt."; clicking its Run button (no key) ran the write: `got-hello`, the third request, and the card disappears. The `input` phase now presses one key (for the command) and clicks Run, so it fails if the card is missing or moved.
3. **Reject.** Clicking Cancel removes the card, writes nothing and sends nothing; the command keeps waiting. While it runs **the agent view offers no input field**: typed keys reach nothing (no action dispatched), Escape and the "ESC for terminal" control do nothing visible. The `input-reject` phase therefore expands the command's row, clicks its block and presses ctrl+c there (`TerminalAction::CtrlC`; the command ends with `^C`), after which "Ask a follow up" appears. The follow-up was sent as a plain `user_query` (no result for the cancelled write, as tools U2/§2.2 say), and the model got "The user rejected or cancelled this tool call." for the call, then "go on" (since Task 5c: "No result came back for this input. Either the user rejected it …").
4. **A prompt typed while a command runs (`cli_agent_user_query`, tools U2), tried once.** From the agent's own run it cannot be typed (item 3). From terminal mode (the user starts `sh -c 'read x; echo got-$x'`, presses ctrl+shift+Return, `SetInputModeAgent`, and sends a prompt) the server logged `inputs=cli_agent_user_query attached=running_command:1` and the terminal switched to its CLI-subagent view. With the server of the time the answer went to the root task and was not shown, and the write came back at once as `command_not_found`. *Corrected by Task 5c (its findings 1-2):* the answer was hidden because a root-task exchange made while the terminal's optimistic CLI sub-task exists is not displayed, and `command_not_found` came from the mock sending its `{{command_id}}` placeholder unfilled, not from the id. Task 5c answers such queries in a server-side CLI sub-task; the CLI view then shows the answer and its own write card.
5. **Fix round 1.** (a) *Long input.* The card first capped its body at 200 px in a scrollable with no visible scrollbar, so a long write could hide its tail next to Run. The cap is gone (`max_height: f32::INFINITY` for the root-task card only; the CLI view keeps its resizable height); the server bounds input at 4 096 bytes. Phase `input-long`: 40 lines (2 042 bytes, last `TAIL-TOKEN-40`) render as 16 wrapped rows (~250 px) with the tail visible and Run at (1210, 470) (`build/e2e-extras/input-long/input-0-card.png`); the phase clicks Run there, so a capped card (Run ~50 px lower) fails it. Tried once: 4 018 bytes of long lines (32 rows) fit the 1280x800 window with Run and tail both on screen; 2 725 bytes of short segments (`y\r` repeated, ~45 rows) make the card taller than the view: it opens scrolled to the end (tail visible, Run off-screen), the agent view shows a scrollbar, and the wheel brings the header with Run back; Enter approves without scrolling (`build/explore-4k/`). (b) *Block mode.* The CLI helper draws a block paste as plain text (no control-code markers), so the server now repairs, never sends, a `send_input_to_command` in block mode whose input holds a control character other than `\n` and `\t` (C0, DEL, C1; `char::is_control`), telling the model block mode is for plain text and to use raw mode for control keys (test `block_mode_with_control_bytes_is_repaired_not_sent`). Root and CLI sub-task calls share the parser (`agent/mod.rs:700-705` both go through `tools::parse_call` to `send_input_call`). Raw and line mode are unchanged (raw shows every control byte as `<key>` or `<0xNN>`).
6. Not exercised: several pending writes at once (they share one scroll state, unused now that the body is never clipped), a raw write with non-ASCII text (the helper shows each byte above 0x7f as `<0xNN>`).

## Findings from Task 5c

Run on 2026-12-20 with `scripts/e2e-extras.sh cli` (mock provider, terminal built with client patch 0011, not rebuilt). The first event shape worked; the gate's fallback was not needed. Pass, then every phase of `all` and `e2e-openai.sh core`.

1. **Why 5b showed nothing.** The terminal creates an *optimistic* CLI sub-task for a query typed while a command it does not monitor runs (`app/src/ai/blocklist/controller.rs:1466-1489` for a new conversation, `:1709-1726` for a follow-up; `conversation.rs:3857-3878`), and the request's exchange belongs to it. A server message for another task gets a new exchange there, and a root-task exchange made while an optimistic CLI sub-task exists is **hidden** (`conversation.rs:3314-3340`, "setup messages in the root task for bootstrapping the CLI subagent"). 5b's root-task answer went into such a hidden exchange.
2. **Why 5b's write got `command_not_found`.** Not the id: the snapshot's `command_id` *is* the block id (`app/src/ai/agent/api/convert_to.rs:363-404`, `command_id: block_id.as_str()`), and a write names its block by it (`crates/ai/src/agent/action/convert.rs:43-50`). The mock's `{{command_id}}` placeholder only read tool messages, and the first request had none, so the literal `{{command_id}}` went out; a missing block auto-runs (`shell_command.rs:250-257`) and answers `BlockNotFound` at once (`:420-429`). The mock now falls back to the last user message naming a command_id. In a CLI sub-task the server also aims every `send_input_to_command` and `wait_for_command` at the sub-task's command, whatever id the model gives (the terminal runs one command at a time).
3. **The shape the terminal takes.** `init`; `create_task` for the root when the conversation has none; then one `client_actions` event with `add_messages_to_task(root, [tool_call{subagent{task_id: S, cli{command_id: <block id>}}}])` and `create_task{id: S, dependencies{parent_task_id: root}}`; then the echoed query, `model_used`, text and tool calls on S; the title on the root. The terminal turns its optimistic sub-task into S only if the parent already holds a `subagent` call with `task_id == S` and CLI metadata (`app/src/ai/agent/task.rs:185-209`, else `CLISubagentMissingSubagentCall`; applied at `conversation.rs:2949-2997`) and then takes the block from the metadata (`task.rs:374-395`); the CLI view follows the upgrade (`cli_controller.rs:705-737`; the view itself was created for the optimistic task, `:642-703`, `terminal/view.rs:6987-7003`). The call is the server's own and is never answered; it is left out of the model's chat, and the sub-task's messages stand in its place, as the terminal linearizes them (`app/src/ai/agent/linearization.rs:15-71`).
4. **Which task a request is for.** The request does not say (`TaskContext.active_task_id` is reserved). The server reads it from the inputs: `cli_agent_user_query` opens a new CLI sub-task; a `user_query` marked `intended_agent = CLI` belongs to the open CLI sub-task (the terminal marks a query by its task, `controller.rs:4746-4758`, and sends one typed while the monitored command still runs to that sub-task, `:1727-1734`); other queries belong to the root; a tool result to the task holding its call (echoed there, before the sub-task's call when a query in the same request opens one). Logged as `task_kind=root|cli|new_cli`, with no content.
5. **Tools in the sub-task.** The terminal sent `supported_cli_agent_tools`; the mock was offered exactly `wait_for_command, read_files, grep, find_files, send_input_to_command` (no `run_shell_command`, plans, questions, todos, MCP tools; `transfer_shell_command_control_to_user` stays unoffered). An empty list offers nothing there.
6. **The run.** The CLI view showed "Answering its prompt." and the write's card ("Can I write the following to this running command?", `hello <enter>`, Allow / Refine / Take over, "Always allow" ticked by default; screenshot `cli-2-answer`). Return approved it (`CLISubagentAction::ExecuteBlockedAction`); the still-running result came back as the next request with `tasks=2 task_kind=cli`, and the sub-task went on: the second write (`world`) ran **without asking**, because approving with "Always allow" ticked allows later writes. The block shows hello, got-hello, world, got-world; the command wrote `hello-world`.
7. **When the command ends.** The terminal cancels the conversation's pending work (`cli_controller.rs:285-336`, `CancellationReason::CommandFinishedDuringInlineAgentView`; `warp.log`: "Canceling running async action of type WriteToLongRunningShellCommand"), so the second write's result is never sent, leaves the agent view and **sends nothing**. Nothing finishes the sub-task on the terminal's side. Left open, it would not only stay in every later request (`tasks=2`): `has_active_subagent()` (`conversation.rs:3938-3948`) would stay true for good, which blocks the conversation-finished callbacks and the draining of queued prompts (`view.rs:5467-5490`), LRC auto-queued prompts (`view.rs:5810-5815`), `can_dispatch_queued_warp_agent_prompt` (`controller.rs:3687-3698`), the startup queue (`startup_queue.rs:226-236`) and `controller.rs:2232` (an earlier note said it only affected orchestration piggy-backing; that was wrong). Fix round 1 closes it: the first request routed to the root task while a CLI sub-task is open (or a query typed over another command) gets, before the answer, a `tool_call_result{subagent{payload}}` for the sub-task's call on the root; the payload is the sub-task's transcript (prompts, answers, each call with its rendered result; at most 16 000 characters, the end kept after `[truncated]`). The terminal then counts the sub-task as finished (`is_subagent_task_finished`, `conversation.rs:3901-3925`), stops listing it (`tasks=1` in e2e `cli`), and keeps and resends the result, so history renders the transcript in the call's place as one user message (a note, the transcript fenced as data); no tool call is left without an answer. It cannot be closed earlier: while the command runs, the CLI view's follow-ups need the sub-task unfinished (`controller.rs:2431-2443`). The model is told for such an unanswered write that no result came back, either rejected or sent just before the command ended (it was "rejected or cancelled", which was false here); 5b's `input-reject` now expects that text.
8. **The next prompt.** The block's conversation row has an arrow icon, which **forks** the conversation into a new pane (that pane's shell was still starting, so its first query went as a `cli_agent_user_query` of the fork), and a chevron, which reopens it. `ctrl-shift-Y` ("to continue conversation") opened the conversation search with "No results". After the chevron, "thanks" went as a `user_query` on the root (`task_kind=root`, `tasks=2`); the mock's chat was valid (system, user, assistant+write, tool, assistant+write, tool, user) and `run_shell_command` was offered again. The reopened view shows only the root exchange ("/agent thanks" and the answer): the sub-task's texts were shown only in the CLI view while the command ran (`conversation.rs:3033-3042` adds no blocks for CLI sub-task exchanges).
9. Not exercised by the terminal run, only by turn tests: a second prompt typed in the CLI view while the command still runs (`intended_agent = CLI`), a query typed over a command in a conversation that already has a root task, a result for a root-task call in the same request as the typed query. Not handled specially: the query typed just after the agent's own `run_shell_command` (`run_shell_command_tool_call_id`; the root call is answered "cancelled" if its result never comes), the injected "Exit the running shell command" follow-up of queued prompts (`controller.rs:2385-2470`, may target an existing sub-task; the server would open a second one), a resume inside a sub-task (answered on the root), Take over and Hide responses.

## Findings from Task 5d

Run on 2026-12-20 with `scripts/e2e-extras.sh cli` (terminal built with client patches 0011 and 0012), two hand runs (reject, tick + Allow), then every phase of `all`, `e2e-openai.sh core` and an idle netcheck.

1. **The reading was right** (line numbers as of patch 0011): the card's `always_allow_write_to_pty_checked` started `true` while the speedbump setting was on (`cli.rs:326-335`); `maybe_update_speedbump` (`:622-646`) ran from Allow (`execute_pending_action`, `:507-515`) and from Refine/Take over (`reject_blocked_action`, `:573-594`) and set `should_show_agent_mode_write_to_pty_speedbump = false` plus `set_always_allow_write_to_pty(checked)`, which writes `write_to_pty` of the active profile (`permissions.rs:1145-1161`, `profiles.rs:1504-1519`); clicking the box wrote the profile at once (`:1526-1537`). 5c's finding 6 ("the second write ran without asking") was this: the first Allow with the box pre-ticked persisted `always_allow`.
2. **The patch (0012, `cli.rs` only, 12 lines changed).** The box starts unticked (`true` -> `false`); the write arm of `maybe_update_speedbump` also requires the box ticked, so an unticked Allow neither touches the profile nor retires the box; `reject_blocked_action` skips `maybe_update_speedbump` for a write and unticks the box (read-file speedbumps unchanged); the checkbox toggle only flips the card's state (the profile is written on Allow), so tick-then-reject persists nothing. The profile model, the settings UI and the root-task card are untouched.
3. **Where the setting lives.** In this build the profile is settings-backed: `~/.config/warp-terminal-local/settings.toml`, `[agents.execution_profiles.default]` `write_to_pty = "always_ask"` (written by the terminal from the start); the retired checkbox is `ShouldShowAgentModeWriteToPtySpeedbump` in `user_preferences.json`.
4. **`cli` phase.** Screenshot `cli-2-answer`: the card's "Always allow" box is unticked. After the first Return, `world` waits with its own card (box offered again, `cli-3-after-approval-1`), and the command's output file is still absent; the phase records that (`cli-approvals.txt`) and fails if it is present (the second write ran unasked), and fails if `settings.toml` holds `write_to_pty = "always_allow"` after the run. A second Return approves `world`. Pass.
5. **Reject, by hand** (`build/explore-5d-reject/`): Refine (Ctrl-C) on the first write sent nothing and left `always_ask`; "try again" typed in the CLI view went as `user_query task_kind=cli`; the next write asked again with the box unticked; so did the one after it. Not made a phase: it needs a scripted refine prompt; recorded instead.
6. **Tick + Allow, by hand** (`build/explore-5d-tick/`): ticking alone left `always_ask`; Allow wrote `always_allow`, set `ShouldShowAgentModeWriteToPtySpeedbump` false, and the second write ran unasked: upstream's behaviour when the owner chooses it.
7. Not exercised: Take over (same code path as Refine, `should_user_take_over`), a profile update arriving while the box is ticked (the existing subscription re-reads the box from the profile, i.e. unticks it unless the profile already allows), the root-task card (unchanged; it follows the profile).

## Findings from Task 8

Run on 2026-12-20 with `scripts/e2e-extras.sh compact` (mock provider reporting usage, terminal as built with patches 0001-0012, not rebuilt), then every phase of `all` and `e2e-openai.sh core`.

1. **The terminal keeps and resends everything (extras §5.2 confirmed).** `compute_active_tasks` (`app/src/ai/agent/conversation.rs:1566-1584`) sends each active task's whole source, summary included; nothing before a summary is hidden or dropped by the terminal (`supports_summarization_via_message_replacement` is false). So the cut-off is the server's alone: `history::read_request` starts the chat at the newest `summarization` message, in linearized order. In the run, the request after `/compact` held exactly `system, user (summary), user (new prompt)`, while the terminal still showed all three earlier exchanges.
2. **`/compact`.** Typed in the agent input, `/compact keep the tokens` went as `input.summarize_conversation{prompt: "keep the tokens"}` (parsed at `app/src/ai/blocklist/controller/slash_command.rs:56-61`, sent by `convert_to.rs:201-210`) with the full task list and no task named; the server answers it on the root task. The terminal shows no query row for it. The summary appears under the last exchange as a collapsed **"Conversation summarized >"** row; opened, it shows the summary as markdown (`view_impl/output.rs:899-923`; screenshot `compact-5-summary-open`). It is drawn finished only because `finished_duration` is set (`conversation.rs:879-896`; the terminal reads whole seconds only, `convert_from.rs:405-408`); an empty summary is not drawn at all. Nothing else ends the "summarizing" state: `finished{done}` closes the request. A `Escape` in the agent view leaves it (the first run typed `/compact` into bash that way).
3. **Usage (extras §5.3 confirmed).** The terminal applies `conversation_usage_metadata` on every finish that carries one, before looking at the reason (`app/src/ai/blocklist/controller.rs:4500-4517` -> `conversation.rs:2497-2531`), and keeps the last figures when a finish carries none; the server sends usage on `done` only. `context_window_usage` is the used fraction 0-1: the ring's tooltip reads `round((1 - usage) * 100)`% "context remaining" (`agent_input_footer/mod.rs:2186-2215`). Observed: **68 %** after the first answer (40 500 of 128 000 tokens), **29 %** after the third (90 600), **99 %** after `/compact` (the estimate of system message + summary), **98 %** after the next answer (2 020). The ring only shows a tooltip on hover; clicking it does nothing visible. The usage details open from the "N credits >" link under an answer: "Models" lists `mock/alpha` with a key icon (the `byok_token_usage` row keyed by `<provider>/<model>`, category `primary_agent`), "Context window used 71%"; credits stay 0; no token count is printed in that view.
4. **Running total.** The terminal replaces its token rows with each finish's, so the total is the conversation's: kept in the root task's `server_data` (`warp-local-server:tokens=<n>`, set by `update_task_server_data` before `finished`, applied at `conversation.rs:3390-3397`). The run logged totals 40 500 -> 191 600 -> 194 860 across the five calls.
5. **Window limit.** `base_model_context_window_limit` is `context_window_limit.unwrap_or(0)` (`app/src/ai/agent/api/impl.rs:76`); the default profile sends 0, so the run used the configured 128 000. One function (`budget::context_window`) gives the smaller of the two to rules, MCP share, the budget, the summariser and the ring.
6. **Provider usage.** OpenAI-compatible streams are asked for `stream_options.include_usage`; the last chunk (empty `choices`) carries `prompt_tokens`/`completion_tokens`. A provider that refuses the field with a 400/422 (not a context-window error) is asked once more without it and, if that succeeds, never asked again for the process's life; usage is then estimated with the budget's own constant, 3 characters per token (`budget::CHARS_PER_TOKEN`; 4 until fix round 1, as in the `e2e-openai.sh core` run, whose mock script reports none: 3 222 tokens estimated for the first turn).
7. Not exercised by the terminal run, only by turn tests: auto-compaction (the mock's turns are tiny), a failed `/compact` (in-band error, no summary, next turn sees everything), a summary with a kept turn after it, `/compact-and`, a real provider's usage chunk.
8. **Where old turns are still dropped without a summary (for the guide).** Auto-compaction runs once per request, before its first provider call, and only in the root task. Two cases still leave old turns out silently, as before Task 8: (a) a turn inside a CLI sub-task (its messages follow the root's in the conversation, so no summary placed there could stand before them); (b) later rounds of the same request (after a server-run tool or a repaired call), when the growing tool output no longer fits: `budget::fit` shortens old tool outputs, then drops whole turns for that call only. The terminal keeps everything, so the next request compacts if it is still too large. Also: when a summary plus the kept part exceed the window (a summary larger than reserved, or the newest turn alone too large), the final `fit` drops kept turns for that request only.
9. **Fix round 1.** An older summary inside the kept span of a newer one is no longer sent again (the newer one summarised it). After a cut the model is given the server's current todo list (from the replayed history, bounded by the todo limits, under "The current todo list, kept by the server ...") after the summary, and `summary.md` asks the summariser to keep the todo list and plan document ids and titles (the summariser's transcript already shows `create_plan`'s `document_id`). An earlier summary is not cut at the 4 000-character message limit when summarised again. Auto-compaction sizes the summarised part so that the largest summary fits beside the kept part, when such a cut exists.

## Findings from Task 9

Run on 2026-12-20 with `scripts/e2e-extras.sh helpers` (mock provider answering helper requests by the `(helper: <kind>)` mark of their system prompt; terminal as built with patches 0001-0012, not rebuilt), then every phase of `all`, `e2e-openai.sh core` and an idle netcheck.

1. **Shapes (extras §2, §3.1, §3.3, §4.1, §6.1-§6.3 confirmed against the source).** Next command: request `GenerateAIInputSuggestionsRequest` (`app/src/ai/predict/generate_ai_input_suggestions/api/request.rs:16`; `context_messages` are JSON strings of `{input, output, context: {pwd, git_branch, exit_code}}`, the last 5 finished blocks oldest first, `generate_ai_input_suggestions.rs:116-159`), response `{commands, ai_queries, most_likely_action}` all required (`.../api/response.rs:18`). Prompt suggestion: `{context_messages: [JSON {command, output, exit_code, pwd}], system_context?, exit_code}` (`legacy.rs:706-716`), response `{id, suggestion: null | {"simple": {query, should_plan_task}}}` (`.../generate_am_query_suggestions/api/response.rs:12-20`). `GenerateCommands` and `GenerateMetadataForCommand`: the cynic fragments in `crates/graphql/src/api/mutations/generate_commands.rs`, `generate_metadata_for_command.rs` (both `__typename`-tagged, `responseContext {serverVersion}`). Code review content: `app/src/ai/generate_code_review_content/api.rs:3-24`. Rename: `RenameConversationRequest/Response {title}` (`app/src/server/server_api/ai.rs:412-422`), URL `api/v1/agent/conversations/{id}/rename` (`:1350-1355`).
2. **Nothing a helper returns runs by itself.** Ghost text is only set as an autosuggestion (`editor/view/mod.rs:3549-3591`) and needs the accept key; the prompt banner sends its prompt to the agent only on its button or keys (`view.rs:16514-16596`); command-search rows are accepted into the input with the workflow box, and "execute" falls back to accept (`workflow_search_item.rs:238-257`, `workspace/view.rs:18403-18435`); workflow metadata fills editor fields (`ai_assist.rs:185-240`); the commit message goes into the dialog's editor (`commit.rs:245-275`). The PR title and description are passed to `gh pr create` when the user creates the PR with AI text (`git_actions.rs:110-160`): text, not a command, but used without a review step.
3. **Neutral answers.** The two `/ai/*` suggestion endpoints keep today's bodies. `GenerateCommands`: an empty success list (no AI row and no error; a 404 is turned into "Something went wrong. Please try again." in the list, `app/src/search/command_search/warp_ai.rs` `user_facing_error`). `GenerateMetadataForCommand`: every failure type shows an error in the editor, so the neutral answer is a success that changes nothing (empty title/description, the command as sent, no parameters). Code review: `{"content": ""}` (the terminal falls back to manual entry or `gh pr create --fill` with a warn log, as it did on the 404). Rename needs no model and works with helpers off.
4. **How often they fire (cost).** Idle for 60 s: no helper request. Six commands in about a minute, two failing: 6 next-command + 2 prompt-suggestion model requests (the terminal asks for a prompt suggestion after every command; the server only asks the model for failed ones). The local-history shortcut of the next-command model did not answer any of them in a fresh home. `# list files` typed at 30 ms a key: one `GenerateCommands` in one run, two in the next (50 ms debounce: a pause in typing sends the query so far; the earlier one is aborted, `crates/warp_search_core/src/mixer.rs`). The same counts in both runs otherwise. One title request per new conversation. Recorded in `docs/server.md` ("One-shot helpers").
5. **Title.** The generated title replaces the first-line one in the same `update_task_description`, waited for at most 2 s after the answer (the stream ends at `finished`, so a later title could not be sent); the tab and the conversation header showed "Mock chat title". `/rename-conversation Renamed by e2e` showed the success toast "Conversation renamed to Renamed by e2e" and renamed the tab.
6. **Mock and tests.** Agent-turn tests (`tests/turn.rs`) run with `[helpers] enabled = false`, since the title call is one more provider request per first turn. The mock logs helper requests to `mockllm-helpers.jsonl` and uses up no round for them, so every earlier phase's request numbering is unchanged.
7. Not exercised in the terminal: workflow autofill (the Drive workflow editor), commit/PR text (needs a git repo and the code review panel); both by HTTP tests only.

## Global Constraints

- All constraints of plans 2 and 3 stay in force: token rules; provider keys and the token never logged; no outbound connection except to configured providers; unknown operations get 404 and one `unhandled` log line; Drive object content never logged at any level; provider and config failures are reported in-band on a 200 stream; `StreamInit.run_id` always empty.
- Nothing a user typed, selected or attached, no rule text, no tool arguments and no tool results are logged at any level. Log lines name kinds and counts only (as `agent_request … inputs=…` does today).
- A tool is offered to the model only if it is in the server's own allowlist **and** in the request's `supported_tools` (tools §0 fact 5). Never emit `suggest_plan`, `suggest_create_plan`, `suggest_prompt`, `run_agents`, `send_message_to_agent`, `wait_for_events`, `upload_file_artifact`, `search_codebase`, `fetch_conversation`, `use_computer` or the recording tools (tools §3.2, §4).
- Shell commands and input written to a running command are `is_risky = true`, `is_read_only = false` unless the model said otherwise; the terminal's profile decides whether to ask.
- Everything added to the model's context from the request or from Drive is bounded: each item is cut to a stated limit with a visible `[truncated]` marker, and the existing budget (`server/src/agent/budget.rs`) still has the last word.
- Real providers are contacted only by the `e2e-real` script and only with the key from the environment variable the config names. Cargo tests never open a non-loopback connection.
- One-shot helpers never block the terminal: a helper that fails, times out (10 s) or has no model configured answers with the neutral body the terminal already tolerates, and logs one `helper_failed kind=<name>` warn line without content.
- Client patches stay in the `patches/` series (currently 0001-0010), exported with `scripts/export-patches.sh`. This plan expects none; a task that finds it needs one says so in its report before writing it.
- Commits end with `Co-Authored-By: Claude Fable 5.2 <noreply@anthropic.com>`.

## Review Focus

1. **The model calls a tool with missing, empty or malformed arguments.** For MCP a missing `args` makes the terminal reject the whole action and the conversation hangs (tools §1.3). The owner expects the agent to recover or say what went wrong. Tests in Task 4 (`mcp_call_without_arguments_sends_an_empty_struct`) and Task 6 (`edit_of_a_non_uuid_document_is_repaired_not_sent`).
2. **The user says no.** A rejected write to a running command, a cancelled question (`error{"Cancelled by user"}`, tools §3.4), a hook that denies a call (`denied_by_hook`): the conversation must continue with the model told what happened. Tests in Task 2 (`denied_by_hook_is_rendered_for_any_tool`), Task 5 and Task 7.
3. **Large or hostile context.** A 2 MB attached block, a Drive rule the size of a book, or an MCP server with 300 tools must not make every request fail with "too large". Tests in Task 2 (`an_oversized_block_is_truncated_with_a_marker`), Task 3 (`rules_beyond_the_limit_are_dropped_newest_kept`) and Task 4 (`tool_list_is_capped_and_the_cap_is_reported`).
4. **An MCP server disappears or is renamed while its calls are in the history.** Later turns must still convert the history, and must not offer the vanished tool. Test in Task 4 (`history_with_calls_to_a_vanished_server_still_converts`).
5. **Compaction goes wrong.** A summarisation the provider fails must leave the conversation usable and unshortened; a successful one must really stop earlier messages reaching the model. Tests in Task 8 (`failed_summary_keeps_the_history`, `messages_before_the_summary_are_not_sent_to_the_model`).

## File Structure

```
server/src/agent/attachments.rs   render selected text, attached blocks, referenced attachments, images
server/src/agent/rules.rs         Drive rules for the system message, with citations
server/src/agent/mcp.rs           function names for MCP tools, Struct <-> JSON, catalogue from mcp_context
server/src/agent/tools/extra.rs   specs and parse arms: send_input, documents, todos, ask_user_question
server/src/agent/tools/render.rs  (modify) result rendering for the new variants and denied_by_hook
server/src/agent/usage.rs         token accounting and conversation_usage_metadata
server/src/agent/compact.rs       /compact and automatic summarisation
server/src/agent/{mod,history,context,tools,events}.rs  (modify) wiring
server/src/helpers/mod.rs         one-shot completion helper (replaces helpers.rs)
server/src/helpers/{next_command,prompt_suggestion,commands,commit_text,workflow_metadata,rename,title}.rs
server/src/config.rs              (modify) per-model `vision`, `[helpers] model`, limits
server/prompts/                   (modify) system prompt; one prompt file per helper
tools/mockmcp/mockmcp.py          tiny stdio MCP server for the terminal runs
scripts/e2e-real.sh               the existing scenarios against a real provider
scripts/e2e-extras.sh, scripts/ui-extras-*.sh   terminal runs for this plan
```

Tests of a module live beside it as `*_tests.rs`; HTTP-level tests go in `server/tests/turn.rs` (agent) and a new `server/tests/helpers.rs`.

---

### Task 1: Real-model baseline

Nothing is tuned before it is measured. This task runs what exists against the real models and writes down what breaks.

**Files:**
- Create: `scripts/e2e-real.sh`
- Modify: `scripts/in-container.sh` (pass named environment variables through), this plan (findings section), `docs/server.md` (one paragraph: how to run it)

**Interfaces:**
- Produces:
  - `scripts/in-container.sh` passes through every variable named in `WARP_LOCAL_PASS_ENV` (space-separated names) with `docker run -e NAME`, so a value never appears on a command line.
  - `scripts/e2e-real.sh <provider> <model> <scenario>…`: inside the container, writes a server config for that provider (`melious` → `https://api.melious.ai/v1`, key from `MELIOUS_API_KEY`), pins the provider host in `/etc/hosts` (netcheck points DNS at loopback), wraps the server in `strace -e trace=connect`, runs each scenario with real prompts, and prints per scenario: pass/fail, number of model steps, tool calls made, the server's off-machine connections, and whether the key appears in any log (must be 0). Scenarios: `shell` (run a named command and report its output), `read` (read a prepared file and quote one line), `edit` (change one word in a prepared file; check the file), `grep` (find which prepared file contains a token), `find` (find a file by name), `multi` (find a file, read it, fix the typo in it), `vague` (the prompt "run the proof command": pass when the model asks or explores without inventing a result).
- [ ] **Step 1:** Write the script from the scratch version at `build/melious-e2e.sh` (git-ignored; it already does the hosts pin, the strace wrap and the key check for `shell`).
- [ ] **Step 2:** Run all scenarios on `glm-5.3`, `glm-5.3-flash` and `deepseek-v4.1-flash`. Look at the final screenshot of every failure.
- [ ] **Step 3: Record findings** in "Findings from the real-model baseline (Task 1)" at the top of this plan: a table model × scenario, and for each failure the cause class (tool schema misunderstood, wrong tool chosen, malformed arguments, no final answer, terminal rejected the call, timing of the UI script). Task 10 works from this table.
- [ ] **Step 4:** Server tests still pass; idle netcheck still 0/0. **Commit.**

### Task 2: Use what the request already carries

**Files:**
- Create: `server/src/agent/attachments.rs` (+ tests)
- Modify: `server/src/agent/{history,context}.rs`, `server/src/agent/tools/render.rs`, `server/src/config.rs`, `server/config.example.toml`

**Interfaces:**
- Produces:
  - `attachments::render_user_query(query: &UserQuery, context: Option<&InputContext>, vision: bool) -> UserContent` where `UserContent { text: String, images: Vec<ImagePart> }`; `ChatMessage` gains `images: Vec<ImagePart>` (`ImagePart { mime: String, base64: String }`), sent by the OpenAI provider as `image_url` data URLs.
  - Config: `[[providers.models]] vision = false` (default).
  - Limits (constants in `attachments.rs`): block output 16 000 characters each, at most 8 blocks; selected text 8 000; a Drive object payload 16 000; at most 4 images of 4 MiB each.
- [ ] **Step 1: Failing tests** (`attachments_tests.rs`, `history_tests.rs`, `render_tests.rs`), inputs built from the message types of extras §1.1 and §1.4:
  - `selected_text_follows_the_query_under_a_heading`; `attached_blocks_show_command_exit_code_and_output`; `a_block_reference_in_the_query_is_resolved_to_its_content` (`<block:42>` with a matching `referenced_attachments` entry); `a_drive_object_reference_is_rendered_with_its_kind_and_title`; `a_file_reference_names_the_path_and_tells_the_model_to_read_it`.
  - `an_oversized_block_is_truncated_with_a_marker` (Review Focus 3); `more_than_eight_blocks_keeps_the_last_eight_and_says_so`.
  - `images_are_sent_only_to_vision_models`; for a non-vision model the text says how many images were left out.
  - `denied_by_hook_is_rendered_for_any_tool` (Review Focus 2): the model sees "The user's hook denied this call: <reason>".
  - `nothing_attached_leaves_the_query_unchanged`.
- [ ] **Step 2: Run**; fail. **Step 3: Implement.** The rendered additions go into the user message of the turn they came with, also when that turn is replayed from history (the terminal resends context only for the current input, so the server must find earlier attachments in the stored `user_query` messages, extras §5.1).
- [ ] **Step 4: Terminal run** (`scripts/e2e-extras.sh context`, mock provider): run `echo block-token-123`, attach that block to an agent prompt with the terminal's own shortcut, and pass when the mock provider's request log contains `block-token-123` in the user message. Record in the findings how attachment is triggered in the UI and what the request held.
- [ ] **Step 5:** All tests pass. **Commit.**

### Task 3: Drive rules reach the model

**Files:**
- Create: `server/src/agent/rules.rs` (+ tests)
- Modify: `server/src/agent/{mod,context}.rs`, `server/src/drive/mod.rs` (one read method)

**Interfaces:**
- Consumes: `DriveStore` (plan 3).
- Produces:
  - `DriveStore::live_objects_of_format(format: &str) -> Result<Vec<StoredObject>, DriveError>` (not trashed).
  - `rules::load(store: &DriveStore) -> Vec<Rule>` with `Rule { uid: String, name: String, content: String }`, parsed from `JsonAIFact` objects (extras §1.3 gives the JSON shape); an object that does not parse is skipped and counted in one `rules_skipped count=<n>` debug line.
  - `context::system_message(prompts_dir, context, rules: &[Rule]) -> String`: rules come after the file rules under "Rules from Warp Drive", each with its name. Total rule text is limited to 24 000 characters. *(As built: `system_message` takes the rendered section, `Option<&str>`, from `rules::select(&rules, rules::allowance(context_window))`; the allowance is smaller for small windows; see Findings from Task 3, item 6.)*
- [ ] **Step 1: Failing tests:** `drive_rules_are_added_when_rules_are_enabled`; `rules_disabled_in_the_request_adds_none` (`settings.rules_enabled = false`); `trashed_rules_are_not_used`; `rules_beyond_the_limit_are_dropped_newest_kept` (Review Focus 3) with a line saying how many were left out; `a_rule_that_does_not_parse_is_skipped`; `rule_text_is_not_logged` (trace-level capture).
- [ ] **Step 2: Run**; fail. **Step 3: Implement.** No citations in this task (extras §1.3 marks them optional).
- [ ] **Step 4: Terminal run** (`e2e-extras.sh rules`): create a rule in the terminal's Rules UI ("Always end answers with RULE-TOKEN-7"), start a conversation, and pass when the mock provider's request log has the rule text in the system message. Record how the rule object looked in the store.
- [ ] **Step 5:** All tests pass. **Commit.**

### Task 4: MCP tools

**Files:**
- Create: `server/src/agent/mcp.rs` (+ tests), `tools/mockmcp/mockmcp.py`
- Modify: `server/src/agent/{mod,history,tools}.rs`, `server/src/agent/tools/render.rs`

**Interfaces:**
- Produces:
  - `mcp::catalogue(request: &Request) -> McpCatalogue`; `McpCatalogue::specs() -> Vec<ToolSpec>`; `McpCatalogue::resolve(function_name: &str) -> Option<McpTarget>` with `McpTarget { server_id: String, tool: String }`; `mcp::function_name(server_name: &str, tool: &str) -> String` = `mcp__<slug(server_name)>__<slug(tool)>`, slug = ASCII letters, digits and `_`, other characters to `_`, whole name cut to 64 characters with an 8-hex-digit hash suffix when cut or when two tools collide.
  - `mcp::args_to_struct(json: &serde_json::Value) -> prost_types::Struct` (an object becomes its fields; anything else, or nothing, becomes an empty Struct) and `mcp::struct_to_json`.
  - One extra function `read_mcp_resource(server, uri)` offered when any server lists resources (tools §1.5).
  - At most 64 MCP tools are offered; when more exist the system message says how many were left out.
- [ ] **Step 1: Failing tests:**
  - `each_listed_tool_becomes_a_function_with_its_schema`; `names_are_stable_across_requests` (same catalogue, same names, any order); `colliding_names_get_distinct_suffixes`.
  - `a_model_call_is_emitted_as_call_mcp_tool_with_server_id`; `mcp_call_without_arguments_sends_an_empty_struct` (Review Focus 1); `non_object_arguments_are_repaired_not_sent` (the model gets a repair message).
  - `text_image_and_resource_results_are_rendered` (images as "[image omitted]" for non-vision models); `an_error_result_is_rendered_as_the_error_text`.
  - `history_with_calls_to_a_vanished_server_still_converts` (Review Focus 4): the old call is shown to the model under the name it had, and the function is no longer offered.
  - `tool_list_is_capped_and_the_cap_is_reported` (Review Focus 3).
  - `mcp_tools_are_not_offered_when_call_mcp_tool_is_not_supported`.
- [ ] **Step 2: Run**; fail. **Step 3: Implement** from tools §1.2-§1.5. The name a history call had is recomputed from the call's own `server_id` and `name` plus the server name found in the current catalogue, falling back to `mcp__unknown__<tool>` when the server is gone.
- [ ] **Step 4: Terminal run** (`e2e-extras.sh mcp`): `mockmcp.py` is a stdio MCP server with one tool `proof_token()` returning `MCP-TOKEN-9`. Configure it through the terminal's file-based MCP configuration (tools §1.1 names the file), script the mock provider to call it, and pass when the server log shows `tool_calls=mcp` followed by a result and the final answer contains the token. Record what `mcp_context` held and whether the terminal asked for approval. If the terminal cannot start a file-configured server headless, record that and fall back to proving the path with the capture of `mcp_context` alone, saying so plainly.
- [ ] **Step 5:** All tests pass; netcheck with the MCP server running shows no off-machine connection. **Commit.**

### Task 5: Input to running commands

**Files:**
- Create: `server/src/agent/tools/extra.rs` (+ tests)
- Modify: `server/src/agent/{history,tools}.rs`, `server/src/agent/tools/render.rs`, `server/prompts/system.md`

**Interfaces:**
- Produces:
  - Function `send_input_to_command(command_id, input, mode)` with `mode` one of `line` (default), `raw`, `block`; `raw` accepts `\xNN` escapes and the names `ctrl-c`, `ctrl-d`, `enter`, `esc` (tools §2.2).
  - `TurnKind::UserQuery` also covers `cli_agent_user_query` (a prompt typed while a command runs, tools §2.4): its text is the query, and the model is told which command is running.
- [ ] **Step 1: Failing tests:** `send_input_becomes_a_write_call_with_the_command_id`; `line_mode_appends_no_newline_itself` (the terminal does, tools §2.2); `ctrl_c_is_the_byte_03_in_raw_mode`; `an_unknown_key_name_is_repaired_not_sent`; `the_snapshot_result_is_rendered_with_running_state`; `a_rejected_write_is_rendered_as_rejected` (Review Focus 2); `a_query_typed_while_a_command_runs_starts_a_turn`; `send_input_is_not_offered_without_its_tool_type`.
- [ ] **Step 2: Run**; fail. **Step 3: Implement.** The system prompt gains three lines on running commands: wait with `wait_for_command`, answer prompts with `send_input_to_command`, stop with `ctrl-c`.
- [ ] **Step 4: Terminal run** (`e2e-extras.sh input`): the mock provider runs `sh -c 'read x; echo got-$x'`, then sends `hello` to it; pass when the block shows `got-hello` (screenshot and the result in the server log). Record the approval behaviour.
- [ ] **Step 5:** All tests pass. **Commit.**

### Task 6: Plans and todos

**Files:**
- Modify: `server/src/agent/tools/extra.rs`, `server/src/agent/{mod,history,tools,events}.rs`, `server/src/agent/tools/render.rs`, `server/prompts/system.md`

**Interfaces:**
- Produces:
  - Functions `create_plan(title, content)`, `edit_plan(document_id, search, replace)`, `read_plan(document_id)` mapped to `create_documents`, `edit_documents`, `read_documents` (tools §3.1).
  - Function `update_todos(todos: [{id?, title, description?, status: pending|in_progress|completed}])` mapped to `Message.update_todos` (tools §3.3). Nothing comes back from the terminal, so the server writes the paired tool result itself as a history-side `tool_call_result{server{serialized_result}}` (tools §6) and continues the turn without waiting.
  - `events::update_todos(task_id, …) -> Message`.
- [ ] **Step 1: Failing tests:** `create_plan_emits_create_documents_and_the_id_is_rendered_back`; `edit_of_a_non_uuid_document_is_repaired_not_sent` (Review Focus 1; the terminal drops such ids silently, tools §3.1); `read_plan_renders_the_document`; `todos_are_written_as_a_message_and_the_turn_continues`; `the_todo_call_and_its_result_survive_a_round_trip_through_history` (the next request's history converts to a matching call and tool message, or the provider rejects it); `completed_todos_use_mark_completed`; `todos_are_not_offered_when_the_client_has_no_todo_ui` (`supports_todos_ui`).
- [ ] **Step 2: Run**; fail. **Step 3: Implement.** The system prompt says when to plan (a task of several steps that the user asked to be planned) and when to keep todos (three or more steps); keep it to four lines.
- [ ] **Step 4: Terminal run** (`e2e-extras.sh plan`): scripted provider creates a plan, then a todo list of two items, then completes one; pass when the screenshots show the plan pane and the todo list with one item done, and the next request's history converts without a provider error. Record whether the plan was synced to Drive (tools §3.1 says it is by default) and what the store then holds.
- [ ] **Step 5:** All tests pass. **Commit.**

### Task 7: Questions to the user

**Files:**
- Modify: `server/src/agent/tools/extra.rs`, `server/src/agent/tools.rs`, `server/src/agent/tools/render.rs`, `server/prompts/system.md`

**Interfaces:**
- Produces: function `ask_user(questions: [{question, options: [label…], multi_select?: bool, recommended?: integer}])` mapped to `ask_user_question` with `multiple_choice` questions (tools §3.4); 1 to 4 questions, 2 to 6 options each.
- [ ] **Step 1: Failing tests:** `a_question_without_a_recommendation_sends_minus_one` (0 would mark the first option, tools §3.4); `answers_are_rendered_as_question_and_chosen_labels`; `a_cancelled_question_is_rendered_as_cancelled_and_the_turn_continues` (Review Focus 2); `too_many_options_are_repaired_not_sent`; `ask_user_is_not_offered_when_unsupervised_or_unsupported`.
- [ ] **Step 2: Run**; fail. **Step 3: Implement.** System prompt: one line, ask only when the request cannot be carried out without a choice the user must make.
- [ ] **Step 4: Terminal run** (`e2e-extras.sh ask`): scripted provider asks one question with two options; the UI script picks the second; pass when the next request carries that label. Then the `vague` scenario of Task 1 on `glm-5.3`: record whether the model now asks.
- [ ] **Step 5:** All tests pass. **Commit.**

### Task 5b: Approval card for input to a running command (client patch 0011)

Added during execution (Task 5 review): a `write_to_long_running_shell_command` waiting for approval on the root task renders nothing in the agent view; the user must know to press Enter. The terminal draws the card only in its CLI-subagent view.

**Files:**
- Modify (in `upstream/`, branch `local`, one commit): `app/src/ai/blocklist/block/view_impl/output.rs` (the action match ending `_ => ()` near :1133) and whatever it needs from `app/src/ai/blocklist/block/cli.rs` (`render_blocked_action` :1321-1345, `render_write_to_pty_input` :1982)
- Create: `patches/0011-*.patch` via `scripts/export-patches.sh` (also copied under `packaging/warp-local/` as the earlier patches are)
- Modify: `scripts/e2e-extras.sh` (`input` phase), this plan (findings)

**Interfaces:**
- Produces: while a write waits for approval on the root task, the agent view shows a card with the input to be sent (control bytes shown visibly, as the CLI view does), and Allow / Reject controls that dispatch the same actions as Enter / Ctrl-C do today. No change to behaviour when the write is auto-approved by the profile, and none to the CLI-subagent view.
- [ ] **Step 1:** Read the two renderers; implement the root-task arm by reusing the CLI view's rendering, not copying it where a shared function is possible. The patch must compile with `skip_login` and without it.
- [ ] **Step 2:** Build the terminal (`scripts/build-warp.sh skip_login`, one heavy process), run `e2e-extras.sh input`: the screenshot taken while the write waits shows the card with `hello`; clicking Allow runs the write (`got-hello`); a second run clicking Reject sends nothing and the model is told the write was rejected. Also try, once, a prompt typed while the command runs (`cli_agent_user_query`, tools U2) and record what the terminal does with the answer.
- [ ] **Step 3:** Every other `e2e-extras.sh` phase and `e2e-openai.sh core` still pass with the new terminal; idle netcheck 0/0. Export the patch series; **commit** (upstream commit on `local`, then the repo commit with the patch file).

### Task 5c: A prompt typed while a command runs is answered in a CLI sub-task

Added during execution (Task 5b finding 4): with `cli_agent_user_query` answered on the root task the terminal shows nothing of the answer, stays at "Agent is waiting on instructions", and refuses the write with `command_not_found`. The terminal expects the answer in a CLI sub-task (tools §2.4, §3.5).

**Files:**
- Modify: `server/src/agent/{mod,history,events,tools}.rs`, `server/src/agent/tools/extra.rs`, `scripts/e2e-extras.sh` (phase `cli`), this plan (findings)

**Interfaces:**
- Produces: for a request whose new input is `cli_agent_user_query`, the turn runs in a sub-task: `events::create_cli_task(task_id, parent_task_id, command_id) -> ResponseEvent` (`create_task` with `Subagent{cli{command_id}}` metadata, as the terminal's `cli_controller.rs:641-703` expects), messages and tool calls of that turn are added to the sub-task, tools offered there are the request's `supported_cli_agent_tools` ∩ the server allowlist, and later requests find the sub-task and its history in `tasks[]`. `transfer_shell_command_control_to_user` stays unoffered.
- [ ] **Step 1: Failing tests:** `a_query_typed_while_a_command_runs_is_answered_in_a_cli_subtask` (the stream holds `create_task` with the CLI metadata before any message of the answer); `the_subtask_offers_only_supported_cli_tools`; `a_later_request_converts_root_and_subtask_history` (provider message list valid, in order); `a_write_in_the_subtask_uses_the_running_commands_id`; `an_ordinary_query_still_runs_on_the_root_task`.
- [ ] **Step 2: Run**; fail. **Step 3: Implement.**
- [ ] **Step 4: Terminal run** (`e2e-extras.sh cli`, mock provider): start `sh -c 'read x; echo got-$x'` in terminal mode, switch to agent input, send a prompt; pass when the CLI view shows the answer text and the write card, Allow runs the write, the block shows `got-hello`. Record what the terminal does when the command ends (does the sub-task finish; where does the next prompt go).
- [ ] **Step 5 (gate):** if after two attempts at the event shape the terminal still does not display the sub-task's answer, stop: revert to a server answer that is visible and honest (find by experiment which in-band shape the terminal shows for this input, e.g. `finished` with an error text saying prompts typed while a command runs are not supported yet), record the evidence, and report DONE_WITH_CONCERNS.
- [ ] **Step 6:** All tests and every other `e2e-extras.sh` phase pass. **Commit.**

### Task 5d: "Always allow" starts unticked (client patch 0012)

Added during execution (Task 5c review): the CLI view's write card pre-ticks "Always allow" (`app/src/ai/blocklist/block/cli.rs:325-331`), and the first decision on it, even a reject (`maybe_update_speedbump`, `:620-645`, called from `:505-515` and `:571-593`), persists `write_to_pty = AlwaysAllow` in the active execution profile (`permissions.rs:1145-1161`) for every conversation; afterwards no write asks, on the root task either.

**Files:**
- Modify (in `upstream/`, branch `local`, one new commit): `app/src/ai/blocklist/block/cli.rs`
- Create: `patches/0012-*.patch` (and the copy under `packaging/warp-local/`); modify `scripts/e2e-extras.sh` (`cli` phase), this plan (findings)

**Interfaces:**
- Produces: the checkbox starts unticked; rejecting or taking over never sets always-allow; allowing with the box unticked leaves the profile at its current setting and the box is offered again next time; ticking it and allowing behaves as upstream. The profile setting itself and the settings UI are untouched.
- [ ] **Step 1:** Implement; build (`scripts/build-warp.sh skip_login`).
- [ ] **Step 2:** `e2e-extras.sh cli`: the screenshot of the write card shows the box unticked; after Allow, a second write in the same run asks again (card shown) and the terminal's settings file holds no always-allow for writes; a run that rejects the first write, then gets a second write, is asked again.
- [ ] **Step 3:** Every `e2e-extras.sh` phase and `e2e-openai.sh core` pass; idle netcheck 0/0; export patches; the 12 patches apply to the pin. **Commit** (upstream, then repo; `pkgrel` 4).

### Task 8: Usage and compaction

**Files:**
- Create: `server/src/agent/usage.rs`, `server/src/agent/compact.rs` (+ tests)
- Modify: `server/src/agent/{mod,history,budget,events}.rs`, `server/src/provider/{mod,openai}.rs`, `server/src/config.rs`

**Interfaces:**
- Produces:
  - `ProviderEvent::Usage { prompt_tokens: u32, completion_tokens: u32 }` (OpenAI `stream_options.include_usage`; absent usage is estimated at 4 characters per token).
  - `events::finished_done_with_usage(usage: &ConversationUsage) -> ResponseEvent` filling `conversation_usage_metadata.context_window_usage` and the token rows (extras §5.3).
  - The context window used for the budget is the smaller of the model's configured window and the request's `base_model_context_window_limit` when that is set (extras §1.5).
  - `TurnKind::Summarize { prompt: Option<String> }` for `summarize_conversation` (extras §5.2). `compact::summarize(provider, model, messages, prompt) -> Result<String, ProviderError>`; the turn emits one `summarization` message. `history::read_request` treats the last `summarization` message as the start of history: the model gets the summary as one message and nothing before it.
  - Automatic compaction: when `budget::fit` would have to drop messages, the turn first summarises the part that would be dropped, emits it as a `summarization` message, and continues with the user's request. Config `[agent] auto_compact = true`.
- [ ] **Step 1: Failing tests:** `usage_from_the_provider_reaches_the_finished_event`; `missing_usage_is_estimated`; `the_request_limit_lowers_the_window`; `compact_emits_one_summarization_message`; `messages_before_the_summary_are_not_sent_to_the_model` (Review Focus 5); `failed_summary_keeps_the_history` (Review Focus 5: an in-band error, no summarization message, the next turn sees everything); `auto_compact_summarises_instead_of_dropping`; `auto_compact_off_drops_as_before`; `the_summary_prompt_and_text_are_not_logged`.
- [ ] **Step 2: Run**; fail. **Step 3: Implement.** The summary prompt lives in `server/prompts/summary.md`: keep the user's goals, decisions made, files touched, commands run and their outcomes, open problems; no pleasantries.
- [ ] **Step 4: Terminal run** (`e2e-extras.sh compact`): three scripted turns, then `/compact`; pass when the context ring in the screenshot no longer reads 100 % remaining after the first turn, the terminal shows the summary, and the mock provider's next request holds the summary and none of the first turn's text. Record what the terminal displays.
- [ ] **Step 5:** All tests pass. **Commit.**

### Task 9: One-shot helpers

**Files:**
- Create: `server/src/helpers/` as in File Structure, `server/tests/helpers.rs`, `server/prompts/helpers/*.md`
- Modify: `server/src/{http,graphql,config,lib}.rs`, `server/src/agent/mod.rs` (title), `docs/audit/server-endpoints.md`

**Interfaces:**
- Produces:
  - `helpers::complete(state: &AppState, kind: &'static str, system: &str, user: &str, max_tokens: u32) -> Option<String>`: one non-streaming completion on `[helpers] model` (default: `default_model`), 10 s timeout, `None` on any failure. `[helpers] enabled = true`.
  - `POST /ai/generate_input_suggestions` → next command as `most_likely_action` (extras §2).
  - `POST /ai/generate_am_query_suggestions` → a `simple` suggestion or none; never `coding` (extras §4.1).
  - GraphQL `GenerateCommands` (extras §6.1) and `GenerateMetadataForCommand` (extras §6.2).
  - `POST /ai/generate_code_review_content` (extras §6.3).
  - `POST /api/v1/agent/conversations/{id}/rename` → echoes `{"title"}`; no model call (extras §3.3).
  - Conversation title: after the first turn's answer, one helper call writes `update_task_description`; on failure the existing first-line title stays (extras §3.1).
- [ ] **Step 1: Failing tests** in `server/tests/helpers.rs`, with the scripted provider: one `…_returns_the_models_answer_in_the_expected_shape` per endpoint, bodies as in the cited sections; `every_helper_answers_neutrally_when_the_provider_fails` (table test: same status and body as today's neutral answer, one `helper_failed` line); `helpers_disabled_calls_no_provider`; `helper_input_is_never_logged`; `rename_echoes_the_title_and_needs_the_token`; `a_command_suggestion_with_a_newline_or_over_200_characters_is_dropped` (a ghost-text command must be one line); `the_title_is_one_line_of_at_most_60_characters`.
- [ ] **Step 2: Run**; fail. **Step 3: Implement.** Helper prompts ask for the bare answer; the code strips code fences and surrounding quotes.
- [ ] **Step 4: Terminal run** (`e2e-extras.sh helpers`, mock provider): run a command and see ghost text for the scripted next command (screenshot); type `# list files` and see the generated command; rename a conversation and see no error toast. Record which helpers fire by themselves in an idle session and how often (cost matters with a paid provider); if next-command suggestions fire after every command, note the request count per minute of ordinary use in the guide.
- [ ] **Step 5:** All tests pass; idle netcheck 0/0. **Commit.**

### Task 10: Prompt and tool tuning on the real models

**Files:**
- Modify: `server/prompts/system.md`, tool descriptions in `server/src/agent/tools.rs` and `tools/extra.rs`, `scripts/e2e-real.sh` (new scenarios), this plan (findings), and the parked items of plan 2: `server/src/provider/openai.rs` (tool-call streams without ids get generated ids), `server/src/config.rs` (`idle_timeout_secs` at most 3600), `docs/server.md` or the log level so guide and code agree about in-stream provider errors.

- [ ] **Step 1:** Unit tests for the three parked items (`tool_calls_without_ids_get_ids`, `idle_timeout_above_an_hour_is_a_config_error`, and one that pins the agreed log level). Fail, fix, pass.
- [ ] **Step 2:** Add real scenarios `todo` (a three-step task: the model keeps a todo list), `plan` ("plan first": the model creates a plan document), `input` (a command that asks a question), `ask` (an ambiguous request with two readings).
- [ ] **Step 3:** Work through Task 1's failure table and the new scenarios on `glm-5.3` and `deepseek-v4.1-flash`: change one thing at a time (prompt wording, a tool description, a schema), re-run the affected scenarios, keep what helps. Stop when every scenario passes on both models twice in a row, or after three rounds per failing scenario; what still fails is recorded with the evidence, not hidden.
- [ ] **Step 4:** The mock-provider suites (`e2e-openai.sh core edit wait picker down`, `e2e-drive.sh create restart trash live`, `e2e-extras.sh` all phases) still pass. Record the final table in the findings. **Commit.**

### Task 11: Package, guide, spec

**Files:**
- Modify: `packaging/warp-local-server/PKGBUILD` (0.3.0), `server/Cargo.toml`, `server/config.example.toml`, `docs/server.md`, the spec (what is supported, what is reported unavailable)

- [ ] **Step 1:** Guide: what the agent can now do (attachments, rules, MCP, input to running commands, plans, todos, questions, `/compact`, the context ring), which helpers call the model by themselves and how to turn them off (`[helpers] enabled = false`), the `vision` flag, the limits of Task 2-4 in one table, how to run `e2e-real.sh` with one's own key, and the list of tools that stay unavailable with the reason in a few words each. Add to the first-real-run checklist: attach a block, ask about it; add a rule, see it followed.
- [ ] **Step 2:** Build both packages, install them in the container, run every mock suite and the idle netcheck on the installed binaries, and `e2e-real.sh melious glm-5.3 shell edit multi` once. namcap shows no new errors.
- [ ] **Step 3: Commit.**

## Not in this plan

- Subagents and the CLI "Full Terminal Use" sub-task (tools §2.4, §3.5): deferred; the tab stays in the model picker.
- Skills (`read_skill`, `invoke_skill`), suggested rules, the unit-test banner after `git commit`, shared-block titles, voice input.
- Codebase indexing and `search_codebase`, computer use, recording, artifacts, agent-to-agent messaging, cloud conversations: reported unavailable.
- Drive environment variables and notebooks as automatic context (only explicit `@` references are rendered).
- The Claude Code provider: plan 5.
