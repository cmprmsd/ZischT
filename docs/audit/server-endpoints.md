# What the patched terminal asks its server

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

## Expected but not seen, and why

| Missing | Reason |
|---|---|
| `GetUser` | `AuthManager::refresh_user` (`app/src/auth/auth_manager.rs`) returns early for the placeholder credentials: "Attempted to refresh a user with no login token, skipping". The log line appears once per start. |
| Drive object fetch (`fetch_changed_objects`), workspace/team metadata | Started by `TeamTesterStatus::initiate_data_pollers`, which is only called from `AuthManager::on_user_fetched`. No user fetch, so no pollers. |
| Synced settings (`CloudPreferencesSyncer`), `SettingsInitializer::handle_user_fetched` | Same cause. |
| Drive websocket (`get_warp_drive_updates` on the rtc address) | `app/src/server/cloud_objects/listener.rs` opens it only once the user has at least one non-welcome Drive object or a team. Nothing was loaded, so it never opens. |
| Model list (`get_feature_model_choices`), `/ai/multi-agent` | Need interaction (opening the model picker, sending a prompt). |

**Consequence for the Drive plan:** the terminal needs one more client
patch so that a login-free build runs the post-login start-up work
(`on_user_fetched` or its equivalent) when a server is configured. Two
ways, to be decided with a server to test against:

1. Let the placeholder credentials perform the user fetch against the
   companion server, which answers `GetUser` with the local user. Keeps
   the upstream flow intact; needs care that a failed fetch (server down)
   does not log the user out.
2. Skip the fetch and call the start-up work directly.

Also to check there: `Credentials::Test` maps to `AuthToken::NoAuth` in
`Credentials::auth_token` (`crates/warp_server_auth/src/credentials.rs`),
a second path beside the one patch 0002 fixed. Whichever code uses it (the
websocket is the likely one) would not send the shared token.

## Known from the source, not yet exercised

- GraphQL: about 48 queries, 81 mutations and the `get_warp_drive_updates`
  subscription (`crates/warp_graphql`, `app/src/server/server_api/`).
- Agent: `POST {server}/ai/multi-agent` and `/ai/passive-suggestions`,
  protobuf request, server-sent events back (`warp_multi_agent_api`).
- Further `/ai/*` helpers (block titles, suggestions, transcription).

These are enumerated per feature in the server plans; this file only
records what was actually seen on the wire.
