# What the patched terminal asks its server

> Note (2026-12-21): a record of a build made before the rename to ZischT. Names in it are the old ones: the binary `warp-oss` is now `zischt`, the token variable `WARP_LOCAL_TOKEN` is now `ZISCHT_TOKEN`, the server `warp-local-server` is now `zischt-server`. The observations themselves are unchanged.

Observed with `tools/logstub` (answers every request with 404 `{}`) on the
build with patches 0001-0004 at pin `4fe8cfc`, features
`release_bundle,gui,nld_classifier_v2,skip_login`, fresh home directory,
`WARP_SERVER_ROOT_URL=http://127.0.0.1:8787`, `WARP_LOCAL_TOKEN=t`, 120 s,
no user interaction. This is the startup surface only; anything that needs
a click or a successful earlier answer is not in here.

## Observed at idle startup

Every request carried `Authorization: Bearer t`.

| Count | Request | Belongs to | Plan for the companion server |
|---|---|---|---|
| 2 | `POST /graphql/v2` `GetConversationUsage` | AI usage display | Answer with zero usage. |
| 1 | `POST /graphql/v2` `GetRequestLimitInfo` | AI request quota | Answer "unlimited" so nothing is gated. |
| 1 | `POST /graphql/v2` `GetAvailableHarnesses` | Agent harness list (cloud agents) | Answer with an empty list. |
| 2 | `POST /graphql/v2` `GetChatGPTConnection` | Linking a ChatGPT subscription | Answer "not connected". |
| 2 | `POST /graphql/v2` `UserGithubInfo` | GitHub link for cloud agents | Answer "not connected". |
| 1 | `POST /graphql/v2` `GetReferralInfo` | Referrals | Answer empty. Gone from the interface after patch 0005; the request may remain. |

Before patch 0004 there was also `GET /client_version` (update check) and
a telemetry POST to an empty address. Both are gone.

## Observed after typing one shell command

Seen on the installed package (patches 0001-0006) when a command was typed
into the input and run:

| Count | Request | Belongs to |
|---|---|---|
| 1 | `POST /ai/generate_input_suggestions` | Next-command suggestions while typing |
| 1 | `POST /ai/generate_am_query_suggestions` | Suggested agent prompts after a command |

Both carried the token. They are the first two `/ai/*` endpoints the
companion server has to answer.

## Observed since patch 0007 (Drive start-up)

Patch 0007 starts the work that normally follows a login once a server is
configured. In a 120 s idle run the terminal then also sent, all with the
token:

| Count | Request | Belongs to |
|---|---|---|
| 4 | `POST /graphql/v2` `GetUpdatedCloudObjects` | Drive catch-up poll: one attempt and three retries (after about 2, 4 and 8 s) because each failed; then nothing for 10-12 minutes |
| 4 | `POST /graphql/v2` `GetWorkspacesMetadataForUser` | Workspace, team and model metadata poll (same retry pattern) |
| 2 | `POST /graphql/v2` `GetRequestLimitInfo` | now refreshed once more at start |

`GetChatGPTConnection` is gone (the feature is switched off). With every
answer a 404 the client logged 123 lines in two minutes; there is no retry
storm. The four poll requests are not a 30 s interval: they are one cycle of
the periodic poll, which retries a failure three times and then waits
600-720 s for the next cycle (`docs/research/drive-sync-notes.md` §2.7).

Since the Drive store (plan 3, Task 2) the server answers both polls:
`GetUpdatedCloudObjects` from the store, `GetWorkspacesMetadataForUser` with
the teamless body (no workspace, no team). A successful poll is followed by
`GetCloudEnvironmentsQuery` (answered with an empty list) and starts the
terminal's Drive upload queue; the poll then repeats every 10-12 minutes.

## Observed with patch 0008 against the companion server

Build with patches 0001-0008 (`skip_login`), companion server with a
two-model scripted configuration, `scripts/e2e-agent.sh` (headless terminal,
one agent prompt, about 60 s). Handled GraphQL operations are not logged by
the server, so the operations were counted from the requests the server
read, by running it under `strace -f -e trace=recvfrom,read` (the request
line `POST /graphql/v2?op=<Name>`).

| Count | Request | Belongs to |
|---|---|---|
| 1 | `POST /graphql/v2` `GetFeatureModelChoices` | Model list, once per start (`start_local_session`, patch 0008) |
| 4 | `GetRequestLimitInfo` | Request quota |
| 4 | `GetUpdatedCloudObjects` | Drive catch-up poll |
| 4 | `GetWorkspacesMetadataForUser` | Workspace metadata poll |
| 2 | `GetConversationUsage`, `UserGithubInfo` (each) | Usage display, GitHub link |
| 1 | `GetAvailableHarnesses`, `GetReferralInfo` (each) | Harness list, referrals |

The server log without strace shows no `unhandled ... GetFeatureModelChoices`
and the terminal log has no `Failed to fetch LLMs from server`; the
agent exchange of `e2e-agent.sh` still passes. The model request is sent
one event-loop turn after startup authentication, because the model list
is registered after that point.

## One-shot helpers (agent extras, Task 9)

Seen with `scripts/e2e-extras.sh helpers` (patches 0001-0012, mock
provider, helpers on). All carried the token; the server now answers each
(before, the first two got neutral answers and the rest a 404).

| Request | When the terminal sends it | Answer | Model requests |
|---|---|---|---|
| `POST /ai/generate_input_suggestions` | after every command run in the terminal (not in an agent conversation), input empty | next command as `most_likely_action` (ghost text) | one per command, only with `[helpers] automatic = true` (default off) |
| `POST /ai/generate_am_query_suggestions` | after every such command, success or failure | a `simple` prompt suggestion (banner) | one per failed command only, only with `[helpers] automatic = true` |
| `POST /graphql/v2` `GenerateCommands` | `# <description>` in the input, after a 50 ms pause in typing | up to three commands for command search | one per request |
| `POST /graphql/v2` `GenerateMetadataForCommand` | "autofill" in the Drive workflow editor | title, description, parameterised command | one per click |
| `POST /ai/generate_code_review_content` | commit dialog opened; PR created with AI text | commit message, PR title, PR description | one per output; PR title and description only with `[helpers] pr_text = true` (default off: `{"content":""}`, the terminal uses `gh pr create --fill`) |
| `POST /api/v1/agent/conversations/{id}/rename` | `/rename-conversation`, conversation list | the title echoed | none |
| (in the first agent turn's stream) | first answer of a conversation | `update_task_description` with a generated title | one per conversation |

Measured: nothing while the terminal sat idle for 60 s; six commands in
about a minute (two failing) gave 6 next-command and 2 prompt-suggestion
model requests; `# list files` typed at 30 ms a key gave one
`GenerateCommands` in one run and two in another (a pause in the typing longer
than the 50 ms debounce sends the query so far; the earlier one is aborted).

## Agent and Drive endpoints since then

The startup runs above used a stub. Against the companion server, later
runs (`scripts/e2e-agent.sh`, `e2e-drive.sh`, `e2e-openai.sh`,
`e2e-extras.sh`) also saw these, all answered:

| Request | Answer |
|---|---|
| `POST /ai/multi-agent` | The agent: protobuf request, server-sent events back (plans 2 and agent-extras). |
| `POST /ai/passive-suggestions` | `init` then `finished` with no suggestion (route present; the terminal's sending of it was not counted). |
| `GET /graphql/v2` websocket (`get_warp_drive_updates`) | Drive live updates (plan 3); opened once the user has a non-welcome Drive object. |
| Drive GraphQL operations | From the Drive store (plan 3). |
| The helper endpoints | See "One-shot helpers" above. |

Anything else gets a 404 and one `unhandled` log line.

## Still not seen, and why

| Missing | Reason |
|---|---|
| `GetUser` | By design: the login-free build has no user to fetch. |
| `/ai/generate_block_title`, `/ai/transcribe`, `/ai/relevant_files`, `/ai/predict_am_queries` | Not seen in the runs recorded here; the server would answer 404 and log an `unhandled` line. |

## Known from the source, not yet exercised

- GraphQL: about 48 queries, 81 mutations and the `get_warp_drive_updates`
  subscription (`crates/warp_graphql`, `app/src/server/server_api/`).
- Agent: `POST {server}/ai/multi-agent` and `/ai/passive-suggestions`,
  protobuf request, server-sent events back (`warp_multi_agent_api`).
- Further `/ai/*` helpers (block titles, transcription), not answered.

These are enumerated per feature in the server plans; this file only
records what was actually seen on the wire.
